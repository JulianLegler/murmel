//! OpenAI Realtime API client for live audio transcription.
//!
//! Opens a WebSocket to `wss://api.openai.com/v1/realtime?intent=transcription`,
//! streams PCM16 mono audio chunks at 24 kHz, and yields transcript deltas back
//! to the caller as they arrive.
//!
//! https://platform.openai.com/docs/api-reference/realtime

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
    pub async fn start(
        api_key: String,
        model: String,
        language: Option<String>,
        prompt: Option<String>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<RealtimeEvent>), RealtimeError> {
        let url = "wss://api.openai.com/v1/realtime?intent=transcription";
        let mut request = url
            .into_client_request()
            .map_err(|e| RealtimeError::Connect(e.to_string()))?;
        let headers = request.headers_mut();
        headers.insert(
            "Authorization",
            format!("Bearer {api_key}").parse().unwrap(),
        );
        headers.insert("OpenAI-Beta", "realtime=v1".parse().unwrap());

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
        tracing::info!(status = %resp.status(), "realtime: websocket connected");
        let (mut write, mut read) = ws.split();

        // session.update with our preferred config: pcm16 mono 24 kHz, server VAD
        // so the server emits deltas live while the user is still speaking.
        let mut transcription = serde_json::json!({ "model": model });
        if let Some(lang) = language.as_deref().filter(|s| !s.is_empty() && *s != "auto") {
            transcription["language"] = serde_json::Value::String(lang.to_string());
        }
        if let Some(p) = prompt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            transcription["prompt"] = serde_json::Value::String(p.to_string());
        }
        let config = serde_json::json!({
            "type": "transcription_session.update",
            "session": {
                "input_audio_format": "pcm16",
                "input_audio_transcription": transcription,
                "turn_detection": {
                    "type": "server_vad",
                    "threshold": 0.5,
                    "prefix_padding_ms": 300,
                    "silence_duration_ms": 500
                }
            }
        });
        write
            .send(Message::Text(config.to_string()))
            .await
            .map_err(|e| RealtimeError::Send(e.to_string()))?;
        tracing::info!(model = %model, "realtime: session.update sent");

        let (audio_tx, mut audio_rx) = mpsc::unbounded_channel::<AudioCommand>();
        let (event_tx, event_rx) = mpsc::unbounded_channel::<RealtimeEvent>();

        // Reader: forward server events to the consumer.
        let event_tx_for_reader = event_tx.clone();
        tokio::task::spawn_local(async move {
            while let Some(msg) = read.next().await {
                match msg {
                    Ok(Message::Text(txt)) => {
                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&txt) {
                            let kind = json.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            match kind {
                                "conversation.item.input_audio_transcription.delta" => {
                                    if let Some(delta) =
                                        json.get("delta").and_then(|v| v.as_str())
                                    {
                                        if !delta.is_empty() {
                                            tracing::info!(len = delta.len(), "realtime: delta");
                                            let _ = event_tx_for_reader
                                                .send(RealtimeEvent::Delta(delta.to_string()));
                                        }
                                    }
                                }
                                "conversation.item.input_audio_transcription.completed" => {
                                    let transcript = json
                                        .get("transcript")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    tracing::info!(len = transcript.len(), "realtime: completed");
                                    let _ = event_tx_for_reader
                                        .send(RealtimeEvent::Completed(transcript));
                                }
                                "error" => {
                                    let msg = json
                                        .get("error")
                                        .and_then(|e| e.get("message"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown error")
                                        .to_string();
                                    tracing::warn!(err = %msg, "realtime server error");
                                    let _ = event_tx_for_reader.send(RealtimeEvent::Error(msg));
                                }
                                other => {
                                    tracing::info!(kind = %other, "realtime: event");
                                }
                            }
                        }
                    }
                    Ok(Message::Close(_)) => {
                        let _ = event_tx_for_reader.send(RealtimeEvent::Closed);
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        let _ = event_tx_for_reader.send(RealtimeEvent::Error(e.to_string()));
                        break;
                    }
                }
            }
        });

        // Writer: pump audio chunks + commit/close from the channel.
        tokio::task::spawn_local(async move {
            while let Some(cmd) = audio_rx.recv().await {
                let payload = match cmd {
                    AudioCommand::Append(bytes) => {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        serde_json::json!({
                            "type": "input_audio_buffer.append",
                            "audio": b64
                        })
                    }
                    AudioCommand::Commit => {
                        serde_json::json!({ "type": "input_audio_buffer.commit" })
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
