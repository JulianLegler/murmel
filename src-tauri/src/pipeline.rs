use crate::{
    audio::{duration_ms, encode_wav, LevelEvent, Recorder},
    history::{CostInfo, HistoryStore},
    hotkey::HotkeyEvent,
    inject, pricing,
    presets::Preset,
    refine::{Refine, RefineError, StreamItem},
    settings::{PasteMode, Settings},
    stt::{Stt, SttError},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex};

const MAX_RECORDING_SECS: u64 = 300;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineEvent {
    Recording { level: f32 },
    Transcribing,
    Refining,
    Done,
    Cancelled,
    Error { message: String },
}

pub struct Pipeline<E: Fn(PipelineEvent) + Send + Sync + 'static> {
    stt: Arc<Stt>,
    refine: Arc<Refine>,
    settings: Arc<Mutex<Settings>>,
    history: Arc<HistoryStore>,
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        history: Arc<HistoryStore>,
        on_event: E,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            history,
            on_event: Arc::new(on_event),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// Drives the recording state machine in toggle mode: each non-debounced
    /// press toggles between not-recording and recording.
    ///
    /// (Hold-to-talk via Win32 `RegisterHotKey` doesn't work because the API
    /// gives no release notification, and auto-repeat is unreliable for
    /// modifier combinations. A real push-to-talk implementation would need a
    /// low-level keyboard hook — out of scope for v1.)
    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        const DEBOUNCE: Duration = Duration::from_millis(400);
        let mut current: Option<(Recorder, Instant)> = None;
        let mut last_toggle = Instant::now() - Duration::from_secs(60);
        loop {
            let timeout = tokio::time::sleep(Duration::from_secs(1));
            tokio::pin!(timeout);
            tokio::select! {
                maybe_ev = hk_rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    if !matches!(ev, HotkeyEvent::Pressed) { continue; }
                    if last_toggle.elapsed() < DEBOUNCE { continue; }
                    last_toggle = Instant::now();

                    if current.is_none() {
                        let (lvl_tx, mut lvl_rx) = mpsc::unbounded_channel();
                        let device = self.settings.lock().await.audio_device.clone();
                        match Recorder::start(device.as_deref(), lvl_tx) {
                            Ok(r) => {
                                tracing::info!("recording started");
                                (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                                // Drain the level channel and forward to the
                                // frontend at ~30 Hz, taking the peak RMS in
                                // each window so quiet samples don't squash
                                // bursts.
                                let on_event = self.on_event.clone();
                                tokio::task::spawn_local(async move {
                                    let mut peak: f32 = 0.0;
                                    let mut tick = tokio::time::interval(
                                        std::time::Duration::from_millis(33),
                                    );
                                    tick.set_missed_tick_behavior(
                                        tokio::time::MissedTickBehavior::Skip,
                                    );
                                    loop {
                                        tokio::select! {
                                            ev = lvl_rx.recv() => {
                                                match ev {
                                                    Some(LevelEvent::Rms(v)) => {
                                                        if v > peak { peak = v; }
                                                    }
                                                    None => break,
                                                }
                                            }
                                            _ = tick.tick() => {
                                                (on_event)(PipelineEvent::Recording { level: peak });
                                                peak = 0.0;
                                            }
                                        }
                                    }
                                });
                                current = Some((r, Instant::now()));
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "microphone start failed");
                                (self.on_event)(PipelineEvent::Error {
                                    message: format!("microphone: {e}"),
                                });
                            }
                        }
                    } else if let Some((rec, _started)) = current.take() {
                        let sample_rate = rec.sample_rate();
                        let channels = rec.channels();
                        let samples = rec.stop();
                        let ms = duration_ms(&samples, sample_rate, channels);
                        tracing::info!(ms, sample_rate, channels, "recording stopped");
                        if ms < 300 {
                            (self.on_event)(PipelineEvent::Done);
                            continue;
                        }
                        let me = self.clone();
                        tokio::task::spawn_local(async move {
                            me.process(samples, sample_rate, channels).await
                        });
                        tracing::info!("process task spawned");
                    }
                }
                _ = &mut timeout => {
                    // Esc-cancel during recording: drop the buffer without sending.
                    if current.is_some() && self.cancel.swap(false, Ordering::AcqRel) {
                        if let Some((rec, _)) = current.take() {
                            tracing::info!("recording cancelled by user");
                            let _ = rec.stop();
                            (self.on_event)(PipelineEvent::Cancelled);
                            continue;
                        }
                    }
                    if let Some((_, started)) = &current {
                        if started.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS) {
                            if let Some((rec, _)) = current.take() {
                                tracing::warn!("max recording duration reached, auto-stopping");
                                (self.on_event)(PipelineEvent::Error {
                                    message: "Max duration reached".into(),
                                });
                                let sample_rate = rec.sample_rate();
                                let channels = rec.channels();
                                let samples = rec.stop();
                                let me = self.clone();
                                tokio::task::spawn_local(async move {
                                    me.process(samples, sample_rate, channels).await
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    fn check_cancel(&self) -> bool {
        if self.cancel.swap(false, Ordering::AcqRel) {
            (self.on_event)(PipelineEvent::Cancelled);
            true
        } else {
            false
        }
    }

    async fn process(self: Arc<Self>, samples: Vec<i16>, sample_rate: u32, channels: u16) {
        tracing::info!(samples = samples.len(), "process: starting");
        (self.on_event)(PipelineEvent::Transcribing);
        let wav = match encode_wav(&samples, sample_rate, channels) {
            Ok(b) => b,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("encode: {e}"),
                });
                return;
            }
        };
        let wav_for_cache = wav.clone();
        tracing::info!(bytes = wav.len(), "process: posting to whisper");
        let raw = match self.stt.transcribe(wav).await {
            Ok(t) => {
                tracing::info!(text_len = t.len(), "process: whisper ok");
                t
            }
            Err(SttError::Auth) => {
                tracing::warn!("process: whisper rejected key (401)");
                (self.on_event)(PipelineEvent::Error {
                    message: "Invalid OpenAI API key".into(),
                });
                return;
            }
            Err(SttError::MissingKey) => {
                tracing::warn!("process: no openai key set");
                (self.on_event)(PipelineEvent::Error {
                    message: "Set your OpenAI API key in Settings".into(),
                });
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "process: whisper failed");
                let _logged = &e;
                if let Some(dir) = dirs::data_dir().map(|d| d.join("whisper").join("failed")) {
                    let _ = std::fs::create_dir_all(&dir);
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let path = dir.join(format!("{ts}.wav"));
                    if let Err(e) = std::fs::write(&path, &wav_for_cache) {
                        tracing::warn!(error = %e, "failed-audio cache write failed");
                    } else {
                        tracing::info!(?path, "failed-audio cached");
                    }
                }
                (self.on_event)(PipelineEvent::Error {
                    message: format!("transcription failed: {e}"),
                });
                return;
            }
        };
        if self.check_cancel() { return; }
        let preset_opt: Option<Preset> = {
            let s = self.settings.lock().await;
            s.presets.active().cloned()
        };
        let raw_for_history = raw.clone();
        let preset_name = preset_opt.as_ref().map(|p| p.name.clone());
        let mut cost = CostInfo {
            audio_seconds: samples.len() as f32 / (sample_rate.max(1) as f32 * channels.max(1) as f32),
            stt_cost_usd: 0.0,
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
        };
        cost.stt_cost_usd = pricing::whisper_cost_usd(cost.audio_seconds);

        let paste_mode = self.settings.lock().await.paste_mode;
        let should_stream = matches!(paste_mode, PasteMode::Streaming)
            && preset_opt
                .as_ref()
                .map(|p| !p.skip_refine && !p.system_prompt.is_empty())
                .unwrap_or(false);

        if should_stream {
            // Streaming path: pipe refine deltas straight to the keyboard.
            let preset = preset_opt.clone().unwrap();
            (self.on_event)(PipelineEvent::Refining);
            match self.refine.refine_stream(&preset, &raw).await {
                Ok((model, mut rx)) => {
                    cost.refine_model = Some(model.clone());
                    let mut ks = match inject::EnigoKeystroke::new() {
                        Ok(k) => k,
                        Err(e) => {
                            (self.on_event)(PipelineEvent::Error {
                                message: format!("keystroke: {e}"),
                            });
                            return;
                        }
                    };
                    use crate::inject::Keystroke;
                    let mut typed = String::new();
                    let mut had_first = false;
                    while let Some(item) = rx.recv().await {
                        if self.cancel.swap(false, Ordering::AcqRel) {
                            tracing::info!("streaming cancelled by user");
                            (self.on_event)(PipelineEvent::Cancelled);
                            return;
                        }
                        match item {
                            Ok(StreamItem::Delta(content)) => {
                                if !had_first {
                                    had_first = true;
                                    tracing::info!("process: streaming first chunk");
                                }
                                if let Err(e) = ks.type_text(&content) {
                                    tracing::warn!(error = %e, "type_text failed mid-stream");
                                    break;
                                }
                                typed.push_str(&content);
                            }
                            Ok(StreamItem::Usage(u)) => {
                                cost.refine_input_tokens = Some(u.prompt_tokens);
                                cost.refine_output_tokens = Some(u.completion_tokens);
                                cost.refine_cost_usd = pricing::refine_cost_usd(
                                    &model,
                                    u.prompt_tokens,
                                    u.completion_tokens,
                                );
                            }
                            Ok(StreamItem::Done) => break,
                            Err(e) => {
                                tracing::warn!(error = %e, "stream error");
                                (self.on_event)(PipelineEvent::Error {
                                    message: format!("refine stream: {e}"),
                                });
                                if !typed.is_empty() {
                                    self.history.append(
                                        raw_for_history,
                                        typed,
                                        preset_name,
                                        cost,
                                    );
                                }
                                return;
                            }
                        }
                    }
                    self.history
                        .append(raw_for_history, typed.clone(), preset_name, cost);
                    tracing::info!(typed_len = typed.len(), "process: stream done");
                    (self.on_event)(PipelineEvent::Done);
                    return;
                }
                Err(RefineError::Auth) | Err(RefineError::MissingKey) => {
                    tracing::warn!("streaming refine unavailable, falling back to clipboard mode");
                    (self.on_event)(PipelineEvent::Error {
                        message: "Refine key invalid/missing — pasting raw".into(),
                    });
                    self.clipboard_paste(raw_for_history, raw, preset_name, cost).await;
                    return;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "stream start failed, falling back to clipboard");
                    self.clipboard_paste(raw_for_history, raw, preset_name, cost).await;
                    return;
                }
            }
        }

        // Clipboard path (default).
        let final_text = match preset_opt {
            Some(p) if !p.skip_refine => {
                (self.on_event)(PipelineEvent::Refining);
                match self.refine.refine(&p, &raw).await {
                    Ok(r) => {
                        cost.refine_model = Some(r.model.clone());
                        if let Some(u) = r.usage {
                            cost.refine_input_tokens = Some(u.prompt_tokens);
                            cost.refine_output_tokens = Some(u.completion_tokens);
                            cost.refine_cost_usd = pricing::refine_cost_usd(
                                &r.model,
                                u.prompt_tokens,
                                u.completion_tokens,
                            );
                        }
                        r.text
                    }
                    Err(RefineError::Auth) => {
                        tracing::warn!("refine: openrouter rejected key (401), pasting raw");
                        (self.on_event)(PipelineEvent::Error {
                            message: "Invalid OpenRouter API key — pasting raw".into(),
                        });
                        raw
                    }
                    Err(RefineError::MissingKey) => {
                        tracing::info!("refine: no openrouter key, pasting raw");
                        raw
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "refine failed, pasting raw");
                        raw
                    }
                }
            }
            _ => raw,
        };
        if self.check_cancel() { return; }
        self.clipboard_paste(raw_for_history, final_text, preset_name, cost)
            .await;
    }

    async fn clipboard_paste(
        self: Arc<Self>,
        raw_for_history: String,
        final_text: String,
        preset_name: Option<String>,
        cost: CostInfo,
    ) {
        let mut cb = match inject::ArboardClipboard::new() {
            Ok(c) => c,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("clipboard: {e}"),
                });
                return;
            }
        };
        let mut ks = match inject::EnigoKeystroke::new() {
            Ok(k) => k,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("keystroke: {e}"),
                });
                return;
            }
        };
        tracing::info!(
            text_len = final_text.len(),
            stt_usd = cost.stt_cost_usd,
            refine_usd = ?cost.refine_cost_usd,
            "process: pasting"
        );
        self.history.append(
            raw_for_history,
            final_text.clone(),
            preset_name,
            cost.clone(),
        );
        if let Err(e) = inject::inject(&final_text, &mut cb, &mut ks).await {
            tracing::warn!(error = %e, "process: inject failed");
            (self.on_event)(PipelineEvent::Error {
                message: format!("inject: {e} (text saved to history)"),
            });
            return;
        }
        tracing::info!("process: done");
        (self.on_event)(PipelineEvent::Done);
    }
}
