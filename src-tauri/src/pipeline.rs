use crate::{
    audio::{duration_ms, encode_wav, LevelEvent, Recorder},
    hotkey::HotkeyEvent,
    inject,
    presets::Preset,
    refine::{Refine, RefineError},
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
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        on_event: E,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            on_event: Arc::new(on_event),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    /// Drives the recording state machine.
    ///
    /// On Windows, `global-hotkey` only fires `Pressed` events (Win32
    /// `RegisterHotKey` has no release notification) and Windows auto-repeats
    /// presses while a key is held (~30–50 ms apart). We use that to simulate
    /// push-to-talk: any press starts recording (or extends a running one);
    /// if we don't see another press within `RELEASE_GAP`, we infer the user
    /// let go and stop+process.
    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        const RELEASE_GAP: Duration = Duration::from_millis(180);
        const POLL: Duration = Duration::from_millis(60);
        let mut current: Option<(Recorder, mpsc::UnboundedReceiver<LevelEvent>, Instant, Instant)> =
            None; // (recorder, level_rx, started, last_press)
        loop {
            let timeout = tokio::time::sleep(POLL);
            tokio::pin!(timeout);
            tokio::select! {
                maybe_ev = hk_rx.recv() => {
                    let Some(ev) = maybe_ev else { break; };
                    if !matches!(ev, HotkeyEvent::Pressed) { continue; }

                    if let Some((_, _, _, last)) = current.as_mut() {
                        // already recording — refresh last-press timestamp
                        *last = Instant::now();
                    } else {
                        let (lvl_tx, lvl_rx) = mpsc::unbounded_channel();
                        let device = self.settings.lock().await.audio_device.clone();
                        match Recorder::start(device.as_deref(), lvl_tx) {
                            Ok(r) => {
                                tracing::info!("recording started");
                                (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                                let now = Instant::now();
                                current = Some((r, lvl_rx, now, now));
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "microphone start failed");
                                (self.on_event)(PipelineEvent::Error {
                                    message: format!("microphone: {e}"),
                                });
                            }
                        }
                    }
                }
                _ = &mut timeout => {
                    if let Some((_, _, started, last_press)) = &current {
                        let inferred_release = last_press.elapsed() >= RELEASE_GAP;
                        let max_reached = started.elapsed() >= Duration::from_secs(MAX_RECORDING_SECS);
                        if inferred_release || max_reached {
                            if let Some((rec, _lvl_rx, _, _)) = current.take() {
                                if max_reached {
                                    tracing::warn!("max recording duration reached, auto-stopping");
                                    (self.on_event)(PipelineEvent::Error {
                                        message: "Max duration reached".into(),
                                    });
                                }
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
