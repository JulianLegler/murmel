use crate::{
    audio::{duration_ms, encode_wav, LevelEvent, Recorder},
    hotkey::HotkeyEvent,
    inject,
    presets::Preset,
    refine::{Refine, RefineError},
    selection::{is_meaningful, SelectionProber},
    settings::Settings,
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
    Error { message: String },
}

pub struct Pipeline<E: Fn(PipelineEvent) + Send + Sync + 'static> {
    stt: Arc<Stt>,
    refine: Arc<Refine>,
    settings: Arc<Mutex<Settings>>,
    selection_prober: Arc<dyn SelectionProber>,
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        selection_prober: Arc<dyn SelectionProber>,
        on_event: E,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            selection_prober,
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
        let mut current: Option<(Recorder, mpsc::UnboundedReceiver<LevelEvent>, Instant)> = None;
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
                        let prober = self.selection_prober.clone();
                        let probed = tokio::task::spawn_blocking(move || prober.probe()).await
                            .ok()
                            .flatten()
                            .filter(is_meaningful);
                        if let Some(sel) = probed {
                            tracing::info!(
                                chars = sel.text.chars().count(),
                                rect = ?sel.rect,
                                hwnd = sel.source_window,
                                "selection probe found text (icon flow not yet wired)"
                            );
                            // Phase 1: log only. Recording proceeds so dictation
                            // keeps working until the icon UI lands in Phase 2.
                        }

                        let (lvl_tx, lvl_rx) = mpsc::unbounded_channel();
                        let device = self.settings.lock().await.audio_device.clone();
                        match Recorder::start(device.as_deref(), lvl_tx) {
                            Ok(r) => {
                                tracing::info!("recording started");
                                (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                                current = Some((r, lvl_rx, Instant::now()));
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "microphone start failed");
                                (self.on_event)(PipelineEvent::Error {
                                    message: format!("microphone: {e}"),
                                });
                            }
                        }
                    } else if let Some((rec, _lvl_rx, _started)) = current.take() {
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
                    if let Some((_, _, started)) = &current {
                        if started.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS) {
                            if let Some((rec, _lvl_rx, _)) = current.take() {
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
            (self.on_event)(PipelineEvent::Done);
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
        let final_text = match preset_opt {
            Some(p) if !p.skip_refine => {
                (self.on_event)(PipelineEvent::Refining);
                match self.refine.refine(&p, &raw).await {
                    Ok(t) => t,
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
        tracing::info!(text_len = final_text.len(), "process: pasting");
        if let Err(e) = inject::inject(&final_text, &mut cb, &mut ks).await {
            tracing::warn!(error = %e, "process: inject failed");
            (self.on_event)(PipelineEvent::Error {
                message: format!("inject: {e}"),
            });
            return;
        }
        tracing::info!("process: done");
        (self.on_event)(PipelineEvent::Done);
    }
}
