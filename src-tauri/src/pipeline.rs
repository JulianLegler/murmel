use crate::{
    audio::{duration_ms, encode_wav, LevelEvent, Recorder},
    hotkey::HotkeyEvent,
    inject,
    presets::Preset,
    refine::{Refine, RefineError},
    settings::Settings,
    stt::{Stt, SttError},
};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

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
        }
    }

    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        let mut current: Option<(Recorder, mpsc::UnboundedReceiver<LevelEvent>)> = None;
        while let Some(ev) = hk_rx.recv().await {
            match ev {
                HotkeyEvent::Pressed => {
                    if current.is_some() {
                        continue;
                    }
                    let (lvl_tx, lvl_rx) = mpsc::unbounded_channel();
                    let device = self.settings.lock().await.audio_device.clone();
                    match Recorder::start(device.as_deref(), lvl_tx) {
                        Ok(r) => {
                            (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                            current = Some((r, lvl_rx));
                        }
                        Err(e) => (self.on_event)(PipelineEvent::Error {
                            message: format!("microphone: {e}"),
                        }),
                    }
                }
                HotkeyEvent::Released => {
                    if let Some((rec, _lvl_rx)) = current.take() {
                        let samples = rec.stop();
                        if duration_ms(&samples) < 300 {
                            (self.on_event)(PipelineEvent::Done);
                            continue;
                        }
                        let me = self.clone();
                        tokio::task::spawn_local(async move { me.process(samples).await });
                    }
                }
            }
        }
    }

    async fn process(self: Arc<Self>, samples: Vec<i16>) {
        (self.on_event)(PipelineEvent::Transcribing);
        let wav = match encode_wav(&samples) {
            Ok(b) => b,
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("encode: {e}"),
                });
                return;
            }
        };
        let raw = match self.stt.transcribe(wav).await {
            Ok(t) => t,
            Err(SttError::Auth) => {
                (self.on_event)(PipelineEvent::Error {
                    message: "Invalid OpenAI API key".into(),
                });
                return;
            }
            Err(e) => {
                (self.on_event)(PipelineEvent::Error {
                    message: format!("transcription failed: {e}"),
                });
                return;
            }
        };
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
                        (self.on_event)(PipelineEvent::Error {
                            message: "Invalid OpenRouter API key — pasting raw".into(),
                        });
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
        if let Err(e) = inject::inject(&final_text, &mut cb, &mut ks).await {
            (self.on_event)(PipelineEvent::Error {
                message: format!("inject: {e}"),
            });
            return;
        }
        (self.on_event)(PipelineEvent::Done);
    }
}
