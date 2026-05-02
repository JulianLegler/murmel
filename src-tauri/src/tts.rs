//! OpenAI Speech (text-to-speech) client and helpers.

/// Splits `text` into chunks each ≤ `max_chars` characters, preferring to
/// break at paragraph (`\n\n`) or sentence-ending punctuation boundaries.
///
/// Falls back to a hard char cut when no boundary is reachable in time.
/// `max_chars` is in *characters*, not bytes — multibyte input is fine.
pub fn split_into_tts_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.chars().count() <= max_chars {
        return vec![trimmed.to_string()];
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut start = 0usize;

    while start < chars.len() {
        let end_limit = (start + max_chars).min(chars.len());
        if end_limit == chars.len() {
            // Tail fits entirely.
            let s: String = chars[start..].iter().collect();
            push_non_empty(&mut out, s);
            break;
        }

        // Search backwards from end_limit for the latest acceptable boundary,
        // but never go below start+1 (avoid producing an empty/lookalike chunk).
        // Priority: paragraph break > sentence break > whitespace > hard cut.
        let split_at = best_split(&chars, start, end_limit);
        let piece: String = chars[start..split_at].iter().collect();
        push_non_empty(&mut out, piece);
        // Skip leading whitespace on the next chunk.
        let mut next = split_at;
        while next < chars.len() && chars[next].is_whitespace() {
            next += 1;
        }
        start = next.max(split_at);
    }

    out
}

fn push_non_empty(out: &mut Vec<String>, s: String) {
    let trimmed = s.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
}

fn best_split(chars: &[char], start: usize, end_limit: usize) -> usize {
    // 1. Paragraph break (\n\n) — search the [start, end_limit) range.
    if let Some(i) = find_pattern(chars, start + 1, end_limit, &['\n', '\n']) {
        return i + 2; // include both newlines in the previous chunk
    }
    // 2. Sentence end: '.', '!', or '?' followed by whitespace.
    let mut i = end_limit;
    while i > start + 1 {
        let c = chars[i - 1];
        if matches!(c, '.' | '!' | '?')
            && i < chars.len()
            && chars[i].is_whitespace()
        {
            return i;
        }
        i -= 1;
    }
    // 3. Whitespace — any whitespace within the window.
    let mut i = end_limit;
    while i > start + 1 {
        if chars[i - 1].is_whitespace() {
            return i - 1;
        }
        i -= 1;
    }
    // 4. Hard cut at the limit.
    end_limit
}

fn find_pattern(chars: &[char], from: usize, until: usize, pat: &[char]) -> Option<usize> {
    if pat.is_empty() || until <= from || pat.len() > until - from {
        return None;
    }
    let mut last_match = None;
    let upper = until - pat.len();
    let mut i = from;
    while i <= upper {
        if chars[i..i + pat.len()] == *pat {
            last_match = Some(i);
        }
        i += 1;
    }
    last_match
}

use crate::secrets::SecretStore;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum TtsError {
    #[error("auth")]
    Auth,
    #[error("rate limited")]
    RateLimited,
    #[error("server error: {0}")]
    Server(String),
    #[error("network: {0}")]
    Network(String),
    #[error("missing api key")]
    MissingKey,
}

#[derive(Clone)]
pub struct TtsConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub voice: String,
}

pub struct TtsResponse {
    pub mp3_bytes: Vec<u8>,
    pub bytes_received: u64,
    pub chars: u32,
    pub model: String,
    pub voice: String,
}

pub struct Tts {
    client: reqwest::Client,
    cfg: TtsConfig,
    secrets: Option<Arc<dyn SecretStore>>,
    key_name: Option<String>,
}

impl Tts {
    pub fn new(cfg: TtsConfig) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap(),
            cfg,
            secrets: None,
            key_name: None,
        }
    }

    pub fn with_secret_source(mut self, secrets: Arc<dyn SecretStore>, key_name: &str) -> Self {
        self.secrets = Some(secrets);
        self.key_name = Some(key_name.to_string());
        self
    }

    fn resolve_key(&self) -> Result<String, TtsError> {
        if let (Some(s), Some(name)) = (&self.secrets, &self.key_name) {
            match s.get(name) {
                Ok(Some(k)) if !k.is_empty() => Ok(k),
                _ => Err(TtsError::MissingKey),
            }
        } else if !self.cfg.api_key.is_empty() {
            Ok(self.cfg.api_key.clone())
        } else {
            Err(TtsError::MissingKey)
        }
    }

    pub async fn synthesize(&self, text: &str) -> Result<TtsResponse, TtsError> {
        self.synthesize_with_retries(text, 2).await
    }

    async fn synthesize_with_retries(
        &self,
        text: &str,
        max_retries: u32,
    ) -> Result<TtsResponse, TtsError> {
        let mut attempt = 0u32;
        loop {
            match self.synthesize_once(text).await {
                Ok(r) => return Ok(r),
                Err(TtsError::Auth) => return Err(TtsError::Auth),
                Err(TtsError::RateLimited) if attempt < 1 => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    attempt += 1;
                }
                Err(TtsError::RateLimited) => return Err(TtsError::RateLimited),
                Err(e @ TtsError::Server(_)) | Err(e @ TtsError::Network(_))
                    if attempt < max_retries =>
                {
                    let backoff = if attempt == 0 { 1 } else { 3 };
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    tracing::warn!(error = %e, attempt, "tts retrying");
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn synthesize_once(&self, text: &str) -> Result<TtsResponse, TtsError> {
        let key = self.resolve_key()?;
        let url = format!("{}/v1/audio/speech", self.cfg.base_url);
        let body = serde_json::json!({
            "model": self.cfg.model,
            "voice": self.cfg.voice,
            "input": text,
            "response_format": "mp3"
        });
        let resp = self
            .client
            .post(url)
            .bearer_auth(&key)
            .json(&body)
            .send()
            .await
            .map_err(|e| TtsError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| TtsError::Network(e.to_string()))?;
                let len = bytes.len() as u64;
                Ok(TtsResponse {
                    mp3_bytes: bytes.to_vec(),
                    bytes_received: len,
                    chars: text.chars().count() as u32,
                    model: self.cfg.model.clone(),
                    voice: self.cfg.voice.clone(),
                })
            }
            401 => Err(TtsError::Auth),
            429 => Err(TtsError::RateLimited),
            s if s >= 500 => Err(TtsError::Server(format!("status {s}"))),
            s => Err(TtsError::Server(format!("unexpected status {s}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::Server;

    fn cfg(url: String) -> TtsConfig {
        TtsConfig {
            base_url: url,
            api_key: "sk-test".into(),
            model: "gpt-4o-mini-tts".into(),
            voice: "alloy".into(),
        }
    }

    #[tokio::test]
    async fn synth_success_returns_mp3_bytes() {
        let mut s = Server::new_async().await;
        let mp3_fake = vec![0xFF, 0xFB, 0x90, 0x44, 0x00];
        let _m = s
            .mock("POST", "/v1/audio/speech")
            .with_status(200)
            .with_header("content-type", "audio/mpeg")
            .with_body(mp3_fake.clone())
            .create_async()
            .await;
        let tts = Tts::new(cfg(s.url()));
        let r = tts.synthesize("hello").await.unwrap();
        assert_eq!(r.mp3_bytes, mp3_fake);
        assert_eq!(r.bytes_received, mp3_fake.len() as u64);
        assert_eq!(r.chars, 5);
        assert_eq!(r.voice, "alloy");
    }

    #[tokio::test]
    async fn synth_auth_no_retry() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/speech")
            .with_status(401)
            .expect(1)
            .create_async()
            .await;
        let tts = Tts::new(cfg(s.url()));
        assert!(matches!(tts.synthesize("x").await, Err(TtsError::Auth)));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn synth_5xx_retries_then_fails() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/speech")
            .with_status(503)
            .expect(3)
            .create_async()
            .await;
        let tts = Tts::new(cfg(s.url()));
        assert!(matches!(tts.synthesize("x").await, Err(TtsError::Server(_))));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn synth_429_one_retry_then_fails() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/speech")
            .with_status(429)
            .expect(2)
            .create_async()
            .await;
        let tts = Tts::new(cfg(s.url()));
        assert!(matches!(tts.synthesize("x").await, Err(TtsError::RateLimited)));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn missing_key_returns_missing_key() {
        let mut empty_cfg = cfg("http://localhost:0".into());
        empty_cfg.api_key = String::new();
        let tts = Tts::new(empty_cfg);
        assert!(matches!(tts.synthesize("x").await, Err(TtsError::MissingKey)));
    }

    #[tokio::test]
    async fn body_includes_voice_and_model_and_input() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/speech")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex(r#""voice"\s*:\s*"alloy""#.into()),
                mockito::Matcher::Regex(r#""model"\s*:\s*"gpt-4o-mini-tts""#.into()),
                mockito::Matcher::Regex(r#""input"\s*:\s*"hello""#.into()),
            ]))
            .with_status(200)
            .with_body(vec![0u8])
            .create_async()
            .await;
        let tts = Tts::new(cfg(s.url()));
        let _ = tts.synthesize("hello").await.unwrap();
        m.assert_async().await;
    }

    #[test]
    fn short_text_returns_one_chunk() {
        let out = split_into_tts_chunks("hello world", 4096);
        assert_eq!(out, vec!["hello world".to_string()]);
    }

    #[test]
    fn empty_text_returns_empty_vec() {
        let out = split_into_tts_chunks("", 4096);
        assert!(out.is_empty());
    }

    #[test]
    fn whitespace_only_returns_empty_vec() {
        let out = split_into_tts_chunks("   \n  ", 4096);
        assert!(out.is_empty());
    }

    #[test]
    fn splits_at_paragraph_boundary_when_possible() {
        // 3 paragraphs, max 50 chars each — first two fit together, third in own chunk.
        let p1 = "a".repeat(20);
        let p2 = "b".repeat(20);
        let p3 = "c".repeat(40);
        let text = format!("{p1}\n\n{p2}\n\n{p3}");
        let out = split_into_tts_chunks(&text, 50);
        assert_eq!(out.len(), 2, "got {out:?}");
        assert!(out[0].contains(&p1) && out[0].contains(&p2));
        assert!(out[1].contains(&p3));
    }

    #[test]
    fn splits_at_sentence_boundary_when_no_paragraph_fits() {
        // Three short sentences, force them across two chunks.
        let s1 = "Hello world. ";
        let s2 = "How are you today? ";
        let s3 = "I am fine!";
        let text = format!("{s1}{s2}{s3}");
        let out = split_into_tts_chunks(&text, 25);
        assert!(out.len() >= 2, "got {out:?}");
        // No chunk exceeds the limit.
        for c in &out {
            assert!(c.chars().count() <= 25, "chunk too long: {c:?}");
        }
        // Concatenation preserves all content (whitespace may differ at boundaries).
        let rejoined: String = out.join("");
        assert!(rejoined.contains("Hello"));
        assert!(rejoined.contains("fine"));
    }

    #[test]
    fn falls_back_to_hard_cut_when_no_boundary_reachable() {
        let text = "x".repeat(100);
        let out = split_into_tts_chunks(&text, 30);
        assert!(out.len() >= 4, "expected ≥4 hard-cut chunks, got {}", out.len());
        for c in &out {
            assert!(c.chars().count() <= 30);
        }
    }

    #[test]
    fn handles_multibyte_chars_without_panic() {
        // 100 emojis at limit 30 chars - boundary search must use char indices.
        let text = "😀".repeat(100);
        let out = split_into_tts_chunks(&text, 30);
        for c in &out {
            assert!(c.chars().count() <= 30, "got chunk len {}", c.chars().count());
        }
    }
}
