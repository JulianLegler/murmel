//! TTS readback service. Owns the press-handling state machine and
//! coordinates between the hotkey/UI events and the Player + Tts client.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsServiceState {
    Idle,
    Synthing,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsAction {
    /// Begin synthesis on the captured context. The new state is Synthing.
    StartSynth,
    /// Pause an active playback. The new state is Paused.
    Pause,
    /// Resume a paused playback. The new state is Playing.
    Resume,
    /// No-op (debounce or no context available). State unchanged. The
    /// caller may surface a brief toast for `ToastNoContext`.
    Ignore { toast_no_context: bool },
}

/// Pure mapping from (state, has_context, press) → action. Doesn't read
/// or write any state itself; the caller applies the resulting action and
/// transitions accordingly.
pub fn handle_press(state: TtsServiceState, has_context: bool) -> TtsAction {
    match state {
        TtsServiceState::Idle => {
            if has_context {
                TtsAction::StartSynth
            } else {
                TtsAction::Ignore { toast_no_context: true }
            }
        }
        TtsServiceState::Synthing => TtsAction::Ignore { toast_no_context: false },
        TtsServiceState::Playing => TtsAction::Pause,
        TtsServiceState::Paused => TtsAction::Resume,
    }
}

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

use crate::context::ContextStore;
use crate::history::{HistoryStore, TtsMeta};
use crate::playback::Player;
use crate::pricing;
use crate::settings::Settings;
use crate::tts::{split_into_tts_chunks, Tts, TtsConfig, TtsError};
use tokio::sync::Mutex as AsyncMutex;

/// Maximum chars per chunk sent to OpenAI Speech (their hard limit is 4096).
const TTS_CHUNK_LIMIT: usize = 4000;

pub struct TtsService {
    pub player: Arc<Player>,
    pub state: Arc<AtomicU8>, // mirrors TtsServiceState as u8
    pub context: Arc<ContextStore>,
    pub settings: Arc<AsyncMutex<Settings>>,
    pub history: Arc<HistoryStore>,
    pub secrets: Arc<dyn crate::secrets::SecretStore>,
    pub app: AppHandle,
    pub cancel: Arc<AtomicBool>,
    /// Guards the synth-task spawn so a fast double-press cannot spawn twice.
    pub spawn_lock: Mutex<()>,
}

impl TtsService {
    pub fn current_state(&self) -> TtsServiceState {
        match self.state.load(Ordering::Acquire) {
            1 => TtsServiceState::Synthing,
            2 => TtsServiceState::Playing,
            3 => TtsServiceState::Paused,
            _ => TtsServiceState::Idle,
        }
    }

    fn set_state(&self, s: TtsServiceState) {
        let v: u8 = match s {
            TtsServiceState::Idle => 0,
            TtsServiceState::Synthing => 1,
            TtsServiceState::Playing => 2,
            TtsServiceState::Paused => 3,
        };
        self.state.store(v, Ordering::Release);
        let kind = match s {
            TtsServiceState::Idle => "idle",
            TtsServiceState::Synthing => "synthing",
            TtsServiceState::Playing => "playing",
            TtsServiceState::Paused => "paused",
        };
        let _ = self.app.emit("tts_state", serde_json::json!({"kind": kind}));
    }

    fn emit_error(&self, msg: &str) {
        let _ = self.app.emit(
            "tts_state",
            serde_json::json!({"kind": "error", "message": msg}),
        );
        self.set_state(TtsServiceState::Idle);
    }

    pub fn handle_press_now(self: &Arc<Self>) {
        let _g = match self.spawn_lock.try_lock() {
            Ok(g) => g,
            Err(_) => return, // another press is already being handled
        };
        let has_ctx = self.context.peek_text().is_some();
        let action = handle_press(self.current_state(), has_ctx);
        match action {
            TtsAction::Pause => {
                self.player.pause();
                self.set_state(TtsServiceState::Paused);
            }
            TtsAction::Resume => {
                self.player.resume();
                self.set_state(TtsServiceState::Playing);
            }
            TtsAction::Ignore { toast_no_context } => {
                if toast_no_context {
                    let _ = self.app.emit(
                        "tts_state",
                        serde_json::json!({"kind": "error", "message": "Kein Kontext erfasst"}),
                    );
                }
            }
            TtsAction::StartSynth => self.clone().spawn_synth_task(),
        }
    }

    fn spawn_synth_task(self: Arc<Self>) {
        self.cancel.store(false, Ordering::Release);
        let text = match self.context.peek_text() {
            Some(t) => t,
            None => return,
        };
        self.set_state(TtsServiceState::Synthing);

        tokio::spawn(async move {
            let chunks = split_into_tts_chunks(&text, TTS_CHUNK_LIMIT);
            if chunks.is_empty() {
                self.set_state(TtsServiceState::Idle);
                return;
            }

            let (model, voice) = {
                let s = self.settings.lock().await;
                (s.tts.model.clone(), s.tts.voice.clone())
            };
            let cfg = TtsConfig {
                base_url: "https://api.openai.com".into(),
                api_key: String::new(),
                model: model.clone(),
                voice: voice.clone(),
            };
            let tts = Tts::new(cfg).with_secret_source(self.secrets.clone(), "openai_api_key");

            let mut total_chars: u32 = 0;
            let mut total_bytes: u64 = 0;
            let mut started_playback = false;
            // Tracks the failure (if any) so the post-loop code can emit a
            // frontend error AFTER it logs accrued cost. None = success or
            // user-initiated cancellation; Some = an error to surface.
            let mut error_msg: Option<String> = None;

            for chunk in chunks {
                if self.cancel.load(Ordering::Acquire) {
                    break;
                }
                match tts.synthesize(&chunk).await {
                    Ok(resp) => {
                        if self.cancel.load(Ordering::Acquire) {
                            break;
                        }
                        total_chars += resp.chars;
                        total_bytes += resp.bytes_received;
                        if let Err(e) = self.player.play(resp.mp3_bytes) {
                            tracing::warn!(error = %e, "playback failed");
                            error_msg = Some(format!("Playback: {e}"));
                            break;
                        }
                        if !started_playback {
                            started_playback = true;
                            self.set_state(TtsServiceState::Playing);
                        }
                    }
                    Err(TtsError::Auth) | Err(TtsError::MissingKey) => {
                        error_msg = Some("API-Key fehlt — in Settings setzen".into());
                        break;
                    }
                    Err(e) => {
                        error_msg = Some(format!("TTS: {e}"));
                        break;
                    }
                }
            }

            // Log accrued cost on every exit path — success, cancellation,
            // or error after at least one chunk synthesised. Discarding it
            // would hide real spend from the user.
            if total_chars > 0 {
                let cost = pricing::tts_cost_usd(&model, total_chars);
                self.history.append_tts(TtsMeta {
                    text,
                    chars: total_chars,
                    voice: voice.clone(),
                    model: model.clone(),
                    cost_usd: cost,
                    bytes_received: total_bytes,
                });
            }

            if let Some(msg) = error_msg {
                self.emit_error(&msg);
                return;
            }

            // Wait for sink to drain before flipping back to Idle.
            // Polling is acceptable — drains take seconds, we check at 10 Hz.
            while !self.player.is_drained() {
                if self.cancel.load(Ordering::Acquire) {
                    self.player.stop();
                    break;
                }
                if self.current_state() == TtsServiceState::Paused {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            self.set_state(TtsServiceState::Idle);
        });
    }

    /// Called by pipeline.rs at the start of recording.
    pub fn cancel_for_recording(&self) {
        self.cancel.store(true, Ordering::Release);
        self.player.stop();
        self.set_state(TtsServiceState::Idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TtsAction::*;
    use TtsServiceState::*;

    #[test]
    fn idle_with_context_starts_synth() {
        assert_eq!(handle_press(Idle, true), StartSynth);
    }

    #[test]
    fn idle_no_context_ignores_with_toast() {
        assert_eq!(
            handle_press(Idle, false),
            Ignore { toast_no_context: true }
        );
    }

    #[test]
    fn synthing_ignores_silently() {
        assert_eq!(
            handle_press(Synthing, true),
            Ignore { toast_no_context: false }
        );
        assert_eq!(
            handle_press(Synthing, false),
            Ignore { toast_no_context: false }
        );
    }

    #[test]
    fn playing_pauses() {
        assert_eq!(handle_press(Playing, true), Pause);
        assert_eq!(handle_press(Playing, false), Pause);
    }

    #[test]
    fn paused_resumes() {
        assert_eq!(handle_press(Paused, true), Resume);
        assert_eq!(handle_press(Paused, false), Resume);
    }
}
