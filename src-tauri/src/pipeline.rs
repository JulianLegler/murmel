use crate::{
    audio::{duration_ms, encode_wav, LevelEvent, Recorder},
    history::{CostInfo, HistoryStore},
    hotkey::HotkeyEvent,
    inject, pricing,
    presets::Preset,
    realtime::{self, RealtimeEvent, RealtimeSession},
    refine::{Refine, RefineError, StreamItem},
    secrets::{SecretStore, KEY_OPENAI},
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
    secrets: Arc<dyn SecretStore>,
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

struct LiveCtx {
    session: RealtimeSession,
    transcript: Arc<std::sync::Mutex<String>>,
}

struct ActiveRecording {
    rec: Recorder,
    started: Instant,
    live: Option<LiveCtx>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        history: Arc<HistoryStore>,
        secrets: Arc<dyn SecretStore>,
        on_event: E,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            history,
            secrets,
            on_event: Arc::new(on_event),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        const DEBOUNCE: Duration = Duration::from_millis(400);
        let mut current: Option<ActiveRecording> = None;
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
                        let paste_mode = self.settings.lock().await.paste_mode;
                        let device = self.settings.lock().await.audio_device.clone();
                        match self.start_recording(paste_mode, device).await {
                            Ok(rec) => current = Some(rec),
                            Err(e) => {
                                tracing::warn!(error = %e, "start recording failed");
                                (self.on_event)(PipelineEvent::Error { message: e });
                            }
                        }
                    } else if let Some(active) = current.take() {
                        self.clone().stop_recording(active).await;
                    }
                }
                _ = &mut timeout => {
                    if current.is_some() && self.cancel.swap(false, Ordering::AcqRel) {
                        if let Some(active) = current.take() {
                            tracing::info!("recording cancelled by user");
                            if let Some(live) = &active.live {
                                live.session.close();
                            }
                            let _ = active.rec.stop();
                            (self.on_event)(PipelineEvent::Cancelled);
                            continue;
                        }
                    }
                    if let Some(active) = &current {
                        if active.started.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS) {
                            if let Some(active) = current.take() {
                                tracing::warn!("max recording duration reached, auto-stopping");
                                (self.on_event)(PipelineEvent::Error {
                                    message: "Max duration reached".into(),
                                });
                                self.clone().stop_recording(active).await;
                            }
                        }
                    }
                }
            }
        }
    }

    async fn start_recording(
        self: &Arc<Self>,
        paste_mode: PasteMode,
        device: Option<String>,
    ) -> Result<ActiveRecording, String> {
        let (lvl_tx, mut lvl_rx) = mpsc::unbounded_channel();
        let on_event_for_levels = self.on_event.clone();
        tokio::task::spawn_local(async move {
            let mut peak: f32 = 0.0;
            let mut tick = tokio::time::interval(Duration::from_millis(33));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    ev = lvl_rx.recv() => {
                        match ev {
                            Some(LevelEvent::Rms(v)) => { if v > peak { peak = v; } }
                            None => break,
                        }
                    }
                    _ = tick.tick() => {
                        (on_event_for_levels)(PipelineEvent::Recording { level: peak });
                        peak = 0.0;
                    }
                }
            }
        });

        match paste_mode {
            PasteMode::Live => {
                let key = self
                    .secrets
                    .get(KEY_OPENAI)
                    .map_err(|e| e.to_string())?
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| "Set your OpenAI API key in Settings".to_string())?;
                let model = "gpt-4o-mini-transcribe".to_string();
                let (session, mut events) = RealtimeSession::start(key, model)
                    .await
                    .map_err(|e| format!("realtime: {e}"))?;
                let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<Vec<i16>>();
                let rec = Recorder::start_with_chunk_sink(device.as_deref(), lvl_tx, Some(chunk_tx))
                    .map_err(|e| format!("microphone: {e}"))?;
                let sample_rate = rec.sample_rate();
                let channels = rec.channels();
                tracing::info!(sample_rate, channels, "live recording started");

                // Drain raw audio chunks → resample → send to session.
                let session_for_audio = session.clone();
                tokio::task::spawn_local(async move {
                    let mut bytes_sent: u64 = 0;
                    let mut last_log = Instant::now();
                    while let Some(chunk) = chunk_rx.recv().await {
                        let pcm = realtime::resample_to_24k_pcm16(&chunk, sample_rate, channels);
                        if !pcm.is_empty() {
                            bytes_sent += pcm.len() as u64;
                            session_for_audio.send_audio(pcm);
                            if last_log.elapsed() >= Duration::from_secs(2) {
                                tracing::info!(bytes_sent, "live: audio progress");
                                last_log = Instant::now();
                            }
                        }
                    }
                    tracing::info!(bytes_sent, "live: audio drain finished");
                });

                // Drain server events → type deltas + accumulate transcript.
                let transcript = Arc::new(std::sync::Mutex::new(String::new()));
                let transcript_for_events = transcript.clone();
                let on_event_for_events = self.on_event.clone();
                tokio::task::spawn_local(async move {
                    let mut ks = match inject::EnigoKeystroke::new() {
                        Ok(k) => k,
                        Err(e) => {
                            (on_event_for_events)(PipelineEvent::Error {
                                message: format!("keystroke: {e}"),
                            });
                            return;
                        }
                    };
                    use crate::inject::Keystroke;
                    while let Some(ev) = events.recv().await {
                        match ev {
                            RealtimeEvent::Delta(s) => {
                                if let Err(e) = ks.type_text(&s) {
                                    tracing::warn!(error = %e, "live type_text failed");
                                }
                                if let Ok(mut t) = transcript_for_events.lock() {
                                    t.push_str(&s);
                                }
                            }
                            RealtimeEvent::Completed(full) => {
                                tracing::info!(len = full.len(), "live: transcription completed");
                                if let Ok(mut t) = transcript_for_events.lock() {
                                    if t.is_empty() {
                                        *t = full;
                                    }
                                }
                            }
                            RealtimeEvent::Error(msg) => {
                                tracing::warn!(error = %msg, "live: server error");
                                (on_event_for_events)(PipelineEvent::Error {
                                    message: format!("realtime: {msg}"),
                                });
                            }
                            RealtimeEvent::Closed => break,
                        }
                    }
                });

                (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                Ok(ActiveRecording {
                    rec,
                    started: Instant::now(),
                    live: Some(LiveCtx {
                        session,
                        transcript,
                    }),
                })
            }
            _ => {
                let rec = Recorder::start(device.as_deref(), lvl_tx)
                    .map_err(|e| format!("microphone: {e}"))?;
                tracing::info!("recording started");
                (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                Ok(ActiveRecording {
                    rec,
                    started: Instant::now(),
                    live: None,
                })
            }
        }
    }

    async fn stop_recording(self: Arc<Self>, active: ActiveRecording) {
        let sample_rate = active.rec.sample_rate();
        let channels = active.rec.channels();
        let live = active.live;
        let samples = active.rec.stop();
        let ms = duration_ms(&samples, sample_rate, channels);
        tracing::info!(ms, sample_rate, channels, "recording stopped");

        if let Some(live) = live {
            live.session.commit();
            // Wait briefly for the server to flush remaining deltas + Completed.
            tokio::time::sleep(Duration::from_millis(800)).await;
            live.session.close();
            let typed = live.transcript.lock().map(|t| t.clone()).unwrap_or_default();
            let audio_seconds = samples.len() as f32
                / (sample_rate.max(1) as f32 * channels.max(1) as f32);
            let stt_model = "gpt-4o-mini-transcribe";
            let cost = CostInfo {
                audio_seconds,
                stt_cost_usd: pricing::transcription_cost_usd(
                    stt_model,
                    audio_seconds,
                    &typed,
                ),
                stt_model: Some(stt_model.into()),
                refine_model: None,
                refine_input_tokens: None,
                refine_output_tokens: None,
                refine_cost_usd: None,
            };
            self.history.append(typed.clone(), typed.clone(), None, cost);
            tracing::info!(text_len = typed.len(), "live: done");
            (self.on_event)(PipelineEvent::Done);
            return;
        }

        if ms < 300 {
            (self.on_event)(PipelineEvent::Done);
            return;
        }
        let me = self.clone();
        tokio::task::spawn_local(async move {
            me.process(samples, sample_rate, channels).await;
        });
        tracing::info!("process task spawned");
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
        if self.check_cancel() {
            return;
        }
        let preset_opt: Option<Preset> = {
            let s = self.settings.lock().await;
            s.presets.active().cloned()
        };
        let raw_for_history = raw.clone();
        let preset_name = preset_opt.as_ref().map(|p| p.name.clone());
        let stt_model_name = self.settings.lock().await.stt_model.clone();
        let mut cost = CostInfo {
            audio_seconds: samples.len() as f32 / (sample_rate.max(1) as f32 * channels.max(1) as f32),
            stt_cost_usd: 0.0,
            stt_model: Some(stt_model_name.clone()),
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
        };
        cost.stt_cost_usd =
            pricing::transcription_cost_usd(&stt_model_name, cost.audio_seconds, &raw);

        let paste_mode = self.settings.lock().await.paste_mode;
        let should_stream = matches!(paste_mode, PasteMode::Streaming)
            && preset_opt
                .as_ref()
                .map(|p| !p.skip_refine && !p.system_prompt.is_empty())
                .unwrap_or(false);

        if should_stream {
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
                    self.clipboard_paste(raw_for_history, raw, preset_name, cost)
                        .await;
                    return;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "stream start failed, falling back to clipboard");
                    self.clipboard_paste(raw_for_history, raw, preset_name, cost)
                        .await;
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
        if self.check_cancel() {
            return;
        }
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
