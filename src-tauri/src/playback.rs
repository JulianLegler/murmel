//! Audio playback for TTS readback. Wraps rodio over the default cpal
//! output device. One Player per app, kept alive for the app's lifetime.

use std::io::Cursor;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};

#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error("no audio output device")]
    NoDevice,
    #[error("decode: {0}")]
    Decode(String),
    #[error("rodio: {0}")]
    Rodio(String),
}

/// Atomic player state. `u8` so we can store it in `AtomicU8`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Idle = 0,
    Playing = 1,
    Paused = 2,
}

impl PlayerState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => PlayerState::Playing,
            2 => PlayerState::Paused,
            _ => PlayerState::Idle,
        }
    }
}

pub struct Player {
    // OutputStream must be kept alive for cpal's audio callback to remain
    // valid. We hold the handle in a separate field so we can reconstruct
    // sinks without re-opening the device.
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Mutex<Option<Sink>>,
    state: Arc<AtomicU8>,
}

// cpal marks OutputStream !Send via a PhantomData<*mut ()>, but the
// underlying WASAPI stream is safe to access across threads as long as
// all mutable state is behind a Mutex — which it is (sink: Mutex<Option<Sink>>).
// We promise by convention never to move the Player onto a thread while the
// WASAPI callback is live without the Mutex guards in place.
#[cfg(windows)]
unsafe impl Send for Player {}
#[cfg(windows)]
unsafe impl Sync for Player {}

impl Player {
    pub fn new() -> Result<Self, PlaybackError> {
        let (stream, handle) = OutputStream::try_default()
            .map_err(|_| PlaybackError::NoDevice)?;
        Ok(Self {
            _stream: stream,
            handle,
            sink: Mutex::new(None),
            state: Arc::new(AtomicU8::new(PlayerState::Idle as u8)),
        })
    }

    pub fn state(&self) -> PlayerState {
        PlayerState::from_u8(self.state.load(Ordering::Acquire))
    }

    pub fn state_handle(&self) -> Arc<AtomicU8> {
        self.state.clone()
    }

    /// Decode and queue a chunk of MP3 bytes. If no sink exists yet, one is
    /// created; otherwise the new chunk appends to the running sink. Sets
    /// state = Playing.
    pub fn play(&self, mp3_bytes: Vec<u8>) -> Result<(), PlaybackError> {
        let cursor = Cursor::new(mp3_bytes);
        let source = Decoder::new(cursor).map_err(|e| PlaybackError::Decode(e.to_string()))?;
        let mut guard = self.sink.lock().unwrap();
        let sink = match guard.take() {
            Some(s) => s,
            None => Sink::try_new(&self.handle).map_err(|e| PlaybackError::Rodio(e.to_string()))?,
        };
        sink.append(source);
        sink.play();
        *guard = Some(sink);
        self.state.store(PlayerState::Playing as u8, Ordering::Release);
        Ok(())
    }

    pub fn pause(&self) {
        if let Some(sink) = self.sink.lock().unwrap().as_ref() {
            sink.pause();
            self.state.store(PlayerState::Paused as u8, Ordering::Release);
        }
    }

    pub fn resume(&self) {
        if let Some(sink) = self.sink.lock().unwrap().as_ref() {
            sink.play();
            self.state.store(PlayerState::Playing as u8, Ordering::Release);
        }
    }

    pub fn stop(&self) {
        let mut guard = self.sink.lock().unwrap();
        if let Some(sink) = guard.take() {
            sink.stop();
        }
        self.state.store(PlayerState::Idle as u8, Ordering::Release);
    }

    /// Returns true if the underlying sink reports it has drained (i.e. all
    /// queued audio finished playing). Used by the orchestrator to decide
    /// when to flip state back to Idle and emit the end-of-playback event.
    pub fn is_drained(&self) -> bool {
        match self.sink.lock().unwrap().as_ref() {
            Some(s) => s.empty(),
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_roundtrip_through_u8() {
        assert_eq!(PlayerState::from_u8(0), PlayerState::Idle);
        assert_eq!(PlayerState::from_u8(1), PlayerState::Playing);
        assert_eq!(PlayerState::from_u8(2), PlayerState::Paused);
        // Unknown defaults to Idle (defensive against torn writes).
        assert_eq!(PlayerState::from_u8(99), PlayerState::Idle);
    }
}
