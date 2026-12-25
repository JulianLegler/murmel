//! Realtime (WebSocket) client for live audio transcription, for two
//! providers behind one interface. The live model id picks the provider
//! (`SttProvider::for_model`); both get PCM16 mono audio at 24 kHz and yield
//! the same `RealtimeEvent`s.
//!
//! ## OpenAI (GA interface)
//!
//! Opens a WebSocket to `wss://api.openai.com/v1/realtime?intent=transcription`
//! (no `model` query param, no `OpenAI-Beta` header), configures a
//! transcription session via `session.update`, streams PCM16 mono audio chunks
//! at 24 kHz, and yields transcript deltas back to the caller as they arrive.
//!
//! Turn detection is disabled (`turn_detection: null`): `gpt-live-transcribe`
//! has no server VAD. It emits deltas while audio is appended, and the client
//! commits the buffer once at the end to get the final `completed` transcript.
//!
//! https://developers.openai.com/api/docs/guides/realtime-transcription
//!
//! ## Mistral (Voxtral realtime)
//!
//! Opens `wss://api.mistral.ai/v1/audio/transcriptions/realtime?model=…`,
//! waits for `session.created`, then sends `session.update` with the audio
//! format (`pcm_s16le`, 24 kHz). Audio goes up as `input_audio.append`,
//! `input_audio.end` closes the input, and the server answers with the
//! remaining `transcription.text.delta`s and a final `transcription.done`
//! carrying the full text. Deltas are append-only.
//!
//! https://docs.mistral.ai/studio/audio/speech-to-text/transcribe-in-realtime

use crate::stt::{api_model_id, glossary_terms, SttProvider};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::Message;

#[derive(Debug, thiserror::Error)]
pub enum RealtimeError {
    #[error("connect: {0}")]
    Connect(String),
    #[error("send: {0}")]
    Send(String),
    #[error("auth")]
    Auth,
}

#[derive(Debug, Clone)]
pub enum RealtimeEvent {
    Delta(String),
    Completed(String),
    Error(String),
    Closed,
}

#[derive(Clone)]
pub struct RealtimeSession {
    audio_tx: mpsc::UnboundedSender<AudioCommand>,
}

#[derive(Debug)]
enum AudioCommand {
    Append(Vec<u8>),
    Commit,
    Close,
}

impl RealtimeSession {
    /// Open a transcription session. Returns a handle for sending audio and
    /// a receiver for transcript events. The session keeps running until
    /// `close()` is called or the connection drops.
    ///
    /// `prompt` is OpenAI's free-text hint; `glossary` is what Mistral gets,
    /// as `context_bias` terms, since it takes no free text.
    pub async fn start(
        api_key: String,
        model: String,
        language: Option<String>,
        prompt: Option<String>,
        glossary: String,
    ) -> Result<(Self, mpsc::UnboundedReceiver<RealtimeEvent>), RealtimeError> {
        let provider = SttProvider::for_model(&model);
        let url = match provider {
            SttProvider::OpenAi => {
                "wss://api.openai.com/v1/realtime?intent=transcription".to_string()
            }
            SttProvider::Mistral => format!(
                "wss://api.mistral.ai/v1/audio/transcriptions/realtime?model={}",
                api_model_id(&model)
            ),
        };
        let mut request = url
            .into_client_request()
            .map_err(|e| RealtimeError::Connect(e.to_string()))?;
        let headers = request.headers_mut();
        headers.insert(
            "Authorization",
            format!("Bearer {api_key}").parse().unwrap(),
        );

        let (ws, resp) = tokio_tungstenite::connect_async(request)
            .await
            .map_err(|e| match &e {
                tokio_tungstenite::tungstenite::Error::Http(r)
                    if r.status().as_u16() == 401 =>
                {
                    RealtimeError::Auth
                }
                other => RealtimeError::Connect(other.to_string()),
            })?;
        tracing::info!(status = %resp.status(), provider = provider.label(), "realtime: websocket connected");
        let (mut write, mut read) = ws.split();

        let language = language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "auto")
            .map(str::to_string);
        let config = match provider {
            SttProvider::OpenAi => openai_session_update(&model, language, prompt),
            SttProvider::Mistral => {
                // Mistral rejects anything sent before its `session.created`.
                wait_for_session_created(&mut read).await?;
                mistral_session_update(language, &glossary)
            }
        };
        write
            .send(Message::Text(config.to_string()))
            .await
            .map_err(|e| RealtimeError::Send(e.to_string()))?;
        tracing::info!(model = %model, "realtime: session.update sent");

        let (audio_tx, mut audio_rx) = mpsc::unbounded_channel::<AudioCommand>();
        let (event_tx, event_rx) = mpsc::unbounded_channel::<RealtimeEvent>();

        // Reader: forward server events to the consumer. Whatever ends the
        // loop (Close frame, stream end, read error), the consumer gets a final
        // `Closed` so a waiter never hangs.
        let event_tx_for_reader = event_tx.clone();
        tokio::task::spawn_local(async move {
            while let Some(msg) = read.next().await {
                match msg {
                    Ok(Message::Text(txt)) => {
                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&txt) {
                            let ev = match provider {
                                SttProvider::OpenAi => parse_openai_event(&json),
                                SttProvider::Mistral => parse_mistral_event(&json),
                            };
                            if let Some(ev) = ev {
                                let _ = event_tx_for_reader.send(ev);
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        tracing::info!("realtime: server closed the connection");
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "realtime read failed");
                        let _ = event_tx_for_reader.send(RealtimeEvent::Error(e.to_string()));
                        break;
                    }
                }
            }
            let _ = event_tx_for_reader.send(RealtimeEvent::Closed);
        });

        // Writer: pump audio chunks + commit/close from the channel.
        tokio::task::spawn_local(async move {
            while let Some(cmd) = audio_rx.recv().await {
                let payload = match cmd {
                    AudioCommand::Append(bytes) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        let kind = match provider {
                            SttProvider::OpenAi => "input_audio_buffer.append",
                            SttProvider::Mistral => "input_audio.append",
                        };
                        serde_json::json!({ "type": kind, "audio": b64 })
                    }
                    AudioCommand::Commit => {
                        let kind = match provider {
                            SttProvider::OpenAi => "input_audio_buffer.commit",
                            SttProvider::Mistral => "input_audio.end",
                        };
                        serde_json::json!({ "type": kind })
                    }
                    AudioCommand::Close => break,
                };
                if let Err(e) = write.send(Message::Text(payload.to_string())).await {
                    tracing::warn!(error = %e, "realtime send failed");
                    let _ = event_tx.send(RealtimeEvent::Error(e.to_string()));
                    break;
                }
            }
            let _ = write.close().await;
        });

        Ok((Self { audio_tx }, event_rx))
    }

    /// Send a chunk of PCM16 mono audio at 24 kHz to the server.
    pub fn send_audio(&self, pcm16_bytes: Vec<u8>) {
        let _ = self.audio_tx.send(AudioCommand::Append(pcm16_bytes));
    }

    /// Tell the server we're done with the current audio buffer.
    pub fn commit(&self) {
        let _ = self.audio_tx.send(AudioCommand::Commit);
    }

    /// Close the session.
    pub fn close(&self) {
        let _ = self.audio_tx.send(AudioCommand::Close);
    }
}

/// `session.update` for a GA OpenAI transcription session: pcm16 mono 24 kHz,
/// no turn detection (the client commits once at the end). The live model
/// takes `languages` (array), not the singular `language`.
fn openai_session_update(
    model: &str,
    language: Option<String>,
    prompt: Option<String>,
) -> serde_json::Value {
    let mut transcription = serde_json::json!({ "model": model });
    if let Some(lang) = language {
        transcription["languages"] = serde_json::json!([lang]);
    }
    if let Some(p) = prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        transcription["prompt"] = serde_json::Value::String(p.to_string());
    }
    serde_json::json!({
        "type": "session.update",
        "session": {
            "type": "transcription",
            "audio": {
                "input": {
                    "format": { "type": "audio/pcm", "rate": 24000 },
                    "transcription": transcription,
                    "turn_detection": null
                }
            }
        }
    })
}

/// `session.update` for a Mistral realtime session. The sample rate is sent
/// explicitly because Mistral's default is 16 kHz and the audio here is the
/// same 24 kHz stream the OpenAI session gets.
fn mistral_session_update(language: Option<String>, glossary: &str) -> serde_json::Value {
    let mut session = serde_json::json!({
        "audio_format": { "encoding": "pcm_s16le", "sample_rate": 24000 }
    });
    if let Some(lang) = language {
        session["language"] = serde_json::Value::String(lang);
    }
    let terms = glossary_terms(glossary);
    if !terms.is_empty() {
        session["context_bias"] = serde_json::json!(terms);
    }
    serde_json::json!({ "type": "session.update", "session": session })
}

/// Read until Mistral's `session.created`. An `error` event, a closed socket
/// or no answer within 10 s fails the connect, so the pipeline falls back to
/// the batch upload instead of streaming into a dead session.
async fn wait_for_session_created<S>(read: &mut S) -> Result<(), RealtimeError>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let wait = async {
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(txt)) => {
                    let json: serde_json::Value = match serde_json::from_str(&txt) {
                        Ok(j) => j,
                        Err(_) => continue,
                    };
                    match json.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "session.created" => return Ok(()),
                        "error" => {
                            return Err(RealtimeError::Connect(server_error_message(&json)))
                        }
                        other => tracing::debug!(kind = %other, "realtime: pre-session event"),
                    }
                }
                Ok(Message::Close(_)) => {
                    return Err(RealtimeError::Connect("closed before session.created".into()))
                }
                Ok(_) => {}
                Err(e) => return Err(RealtimeError::Connect(e.to_string())),
            }
        }
        Err(RealtimeError::Connect("closed before session.created".into()))
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .map_err(|_| RealtimeError::Connect("no session.created within 10 s".into()))?
}

fn parse_openai_event(json: &serde_json::Value) -> Option<RealtimeEvent> {
    let kind = json.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "conversation.item.input_audio_transcription.delta" => {
            let delta = json.get("delta").and_then(|v| v.as_str())?;
            if delta.is_empty() {
                return None;
            }
            tracing::debug!(len = delta.len(), "realtime: delta");
            Some(RealtimeEvent::Delta(delta.to_string()))
        }
        "conversation.item.input_audio_transcription.completed" => {
            let transcript = json
                .get("transcript")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            tracing::info!(len = transcript.len(), "realtime: completed");
            Some(RealtimeEvent::Completed(transcript))
        }
        "conversation.item.input_audio_transcription.failed" => {
            let msg = server_error_message(json);
            tracing::warn!(err = %msg, "realtime transcription failed");
            Some(RealtimeEvent::Error(msg))
        }
        "error" => {
            let msg = server_error_message(json);
            tracing::warn!(err = %msg, "realtime server error");
            Some(RealtimeEvent::Error(msg))
        }
        other => {
            tracing::debug!(kind = %other, "realtime: event");
            None
        }
    }
}

fn parse_mistral_event(json: &serde_json::Value) -> Option<RealtimeEvent> {
    let kind = json.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "transcription.text.delta" => {
            let delta = json.get("text").and_then(|v| v.as_str())?;
            if delta.is_empty() {
                return None;
            }
            tracing::debug!(len = delta.len(), "realtime: delta");
            Some(RealtimeEvent::Delta(delta.to_string()))
        }
        "transcription.done" => {
            let text = json
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            tracing::info!(len = text.len(), "realtime: completed");
            Some(RealtimeEvent::Completed(text))
        }
        "error" => {
            let msg = server_error_message(json);
            tracing::warn!(err = %msg, "realtime server error");
            Some(RealtimeEvent::Error(msg))
        }
        other => {
            tracing::debug!(kind = %other, "realtime: event");
            None
        }
    }
}

/// Extract the human-readable message from an `error` or
/// `conversation.item.input_audio_transcription.failed` server event. Both
/// carry an `error` object with a `message` field.
fn server_error_message(event: &serde_json::Value) -> String {
    let err = event.get("error");
    err.and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .or_else(|| err.and_then(|e| e.as_str()))
        .or_else(|| err.and_then(|e| e.get("code")).and_then(|v| v.as_str()))
        .unwrap_or("unknown error")
        .to_string()
}

/// Resample interleaved float samples to 24 kHz mono PCM16 little-endian
/// bytes. Linear interpolation; "good enough for speech" quality.
pub fn resample_to_24k_pcm16(samples: &[i16], src_rate: u32, channels: u16) -> Vec<u8> {
    let target_rate: f32 = 24_000.0;
    let frames: Vec<f32> = if channels <= 1 {
        samples.iter().map(|&s| s as f32).collect()
    } else {
        let ch = channels as usize;
        samples
            .chunks_exact(ch)
            .map(|frame| frame.iter().map(|&s| s as f32).sum::<f32>() / ch as f32)
            .collect()
    };
    let ratio = src_rate as f32 / target_rate;
    let out_len = (frames.len() as f32 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len * 2);
    for i in 0..out_len {
        let src_pos = i as f32 * ratio;
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(frames.len().saturating_sub(1));
        let frac = src_pos - i0 as f32;
        let v = frames[i0] * (1.0 - frac) + frames[i1] * frac;
        let s = v.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_48k_stereo_to_24k_mono_halves_byte_count() {
        // 480 stereo samples at 48 kHz = 240 frames = 5 ms
        // → 120 frames at 24 kHz = 240 PCM16 bytes
        let samples = vec![1000i16; 480];
        let bytes = resample_to_24k_pcm16(&samples, 48_000, 2);
        assert_eq!(bytes.len(), 240);
    }
}
