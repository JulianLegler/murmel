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
