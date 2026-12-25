//! Batch speech-to-text client. One `Stt` serves every provider: the model id
//! picks the provider (`SttProvider::for_model`), which decides the endpoint,
//! the API key and how the vocabulary hint is sent. OpenAI and Mistral share
//! the OpenAI-shaped `POST /v1/audio/transcriptions` multipart endpoint and
//! both return the transcript in a top-level `text` field.

use crate::secrets::{SecretStore, KEY_MISTRAL, KEY_OPENAI};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum SttError {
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

/// Who serves a transcription model. Derived from the model id so the
/// settings keep a single model string per role and need no extra field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttProvider {
    OpenAi,
    Mistral,
}

impl SttProvider {
    /// Mistral's speech models are all named `voxtral-*`; everything else is
    /// treated as an OpenAI model.
    pub fn for_model(model: &str) -> Self {
        let m = model.trim().to_ascii_lowercase();
        if m.starts_with("voxtral") || m.starts_with("mistral/") {
            SttProvider::Mistral
        } else {
            SttProvider::OpenAi
        }
    }

    /// Secret-store entry holding this provider's API key.
    pub fn key_name(self) -> &'static str {
        match self {
            SttProvider::OpenAi => KEY_OPENAI,
            SttProvider::Mistral => KEY_MISTRAL,
        }
    }

    /// Human-readable name for error messages.
    pub fn label(self) -> &'static str {
        match self {
            SttProvider::OpenAi => "OpenAI",
            SttProvider::Mistral => "Mistral",
        }
    }
}

/// Model id as the provider expects it: an optional `mistral/` prefix (in
/// the style of OpenRouter ids) is accepted in the settings but not sent.
pub fn api_model_id(model: &str) -> &str {
    let m = model.trim();
    m.strip_prefix("mistral/").unwrap_or(m)
}

/// Turn a free-text glossary into the term list Mistral's `context_bias`
/// takes. Glossaries are written for Whisper's prompt, often as a sentence
/// ("Names: Tom Schöninger, Murmel, Tauri."), so this splits on commas,
/// semicolons and line breaks, drops a leading "Label:" and surrounding
/// punctuation, and keeps only short fragments: a long fragment is prose, not
/// a term. Deduplicated case-insensitively, capped at Mistral's 100 terms.
pub fn glossary_terms(glossary: &str) -> Vec<String> {
    const MAX_TERMS: usize = 100;
    const MAX_WORDS: usize = 5;
    const MAX_CHARS: usize = 60;
    let mut out: Vec<String> = Vec::new();
    for raw in glossary.split([',', ';', '\n', '\r']) {
        let fragment = raw.rsplit(':').next().unwrap_or(raw);
        let term = fragment.trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '.' | '!' | '?' | '"' | '\'' | '(' | ')' | '„' | '“' | '”')
        });
        if term.is_empty()
            || term.chars().count() > MAX_CHARS
            || term.split_whitespace().count() > MAX_WORDS
        {
            continue;
        }
        if out.iter().any(|t| t.eq_ignore_ascii_case(term)) {
            continue;
        }
        out.push(term.to_string());
        if out.len() == MAX_TERMS {
            break;
        }
    }
    out
}

#[derive(Deserialize)]
struct TranscriptionResponse {
    text: String,
}

#[derive(Clone)]
pub struct SttConfig {
    pub openai_base_url: String,
    pub mistral_base_url: String,
}

/// One transcription call. `prompt` is the free-text hint (glossary plus
/// captured screen context) OpenAI takes; `glossary` alone is what Mistral
/// gets, as `context_bias` terms, because it has no free-text prompt.
#[derive(Clone, Copy, Default)]
pub struct SttRequest<'a> {
    pub model: &'a str,
    pub prompt: Option<&'a str>,
    pub glossary: Option<&'a str>,
    pub language: Option<&'a str>,
}

pub struct Stt {
    client: reqwest::Client,
    cfg: SttConfig,
    secrets: Arc<dyn SecretStore>,
}

impl Stt {
    /// API keys are read from `secrets` on every call, so a key entered in
    /// the settings works without a restart.
    pub fn new(cfg: SttConfig, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap(),
            cfg,
            secrets,
        }
    }

    fn resolve_key(&self, provider: SttProvider) -> Result<String, SttError> {
        match self.secrets.get(provider.key_name()) {
            Ok(Some(k)) if !k.is_empty() => Ok(k),
            _ => Err(SttError::MissingKey),
        }
    }

    fn base_url(&self, provider: SttProvider) -> &str {
        match provider {
            SttProvider::OpenAi => &self.cfg.openai_base_url,
            SttProvider::Mistral => &self.cfg.mistral_base_url,
        }
    }

    /// The model is passed per call (instead of fixed at construction) so a
    /// model change in the settings applies to the next dictation without a
    /// restart.
    pub async fn transcribe_request(
        &self,
        wav: Vec<u8>,
        req: SttRequest<'_>,
    ) -> Result<String, SttError> {
        self.transcribe_with_retries(wav, req, 2).await
    }

    async fn transcribe_with_retries(
        &self,
        wav: Vec<u8>,
        req: SttRequest<'_>,
        max_retries: u32,
    ) -> Result<String, SttError> {
        let mut attempt = 0u32;
        let mut bias = true;
        loop {
            match self.transcribe_once(wav.clone(), req, bias).await {
                Ok(t) => return Ok(t),
                Err(SttError::Auth) => return Err(SttError::Auth),
                Err(SttError::RateLimited) if attempt < 1 => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    attempt += 1;
                }
                Err(SttError::RateLimited) => return Err(SttError::RateLimited),
                Err(e @ SttError::Server(_)) | Err(e @ SttError::Network(_))
                    if attempt < max_retries =>
                {
                    // A rejected request (4xx) is not fixed by waiting. The one
                    // 4xx worth a second try is Mistral refusing the vocabulary
                    // terms: dictating without them beats failing outright.
                    if is_client_error(&e) {
                        if bias && self.sends_context_bias(req) {
                            tracing::warn!(error = %e, "stt: retrying without context_bias");
                            bias = false;
                            continue;
                        }
                        return Err(e);
                    }
                    let backoff = if attempt == 0 { 1 } else { 3 };
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    tracing::warn!(error = %e, attempt, "stt retrying");
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn sends_context_bias(&self, req: SttRequest<'_>) -> bool {
        SttProvider::for_model(req.model) == SttProvider::Mistral
            && req.glossary.is_some_and(|g| !glossary_terms(g).is_empty())
    }

    async fn transcribe_once(
        &self,
        wav: Vec<u8>,
        req: SttRequest<'_>,
        bias: bool,
    ) -> Result<String, SttError> {
        let provider = SttProvider::for_model(req.model);
        let key = self.resolve_key(provider)?;
        let url = format!("{}/v1/audio/transcriptions", self.base_url(provider));
        let mut form = reqwest::multipart::Form::new()
            .text("model", api_model_id(req.model).to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(wav)
                    .file_name("audio.wav")
                    .mime_str("audio/wav")
                    .unwrap(),
            );
        if let Some(lang) = req.language {
            if !lang.is_empty() && lang != "auto" {
                form = form.text("language", lang.to_string());
            }
        }
        match provider {
            SttProvider::OpenAi => {
                if let Some(p) = req.prompt {
                    if !p.trim().is_empty() {
                        form = form.text("prompt", p.to_string());
                    }
                }
            }
            SttProvider::Mistral => {
                // One repeated form field per term, as the Mistral docs show.
                if bias {
                    for term in glossary_terms(req.glossary.unwrap_or("")) {
                        form = form.text("context_bias", term);
                    }
                }
            }
        }
        let resp = self
            .client
            .post(url)
            .bearer_auth(&key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| SttError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        match status {
            200 => {
                let body: TranscriptionResponse = resp
                    .json()
                    .await
                    .map_err(|e| SttError::Network(e.to_string()))?;
                Ok(body.text)
            }
            401 => Err(SttError::Auth),
            429 => Err(SttError::RateLimited),
            s => {
                // The body names what was wrong (unknown model, bad field);
                // without it a 400 is undiagnosable from the log.
                let body = resp.text().await.unwrap_or_default();
                let detail: String = body.chars().take(300).collect();
                tracing::warn!(status = s, provider = provider.label(), body = %detail, "stt: request failed");
                if s >= 500 {
                    Err(SttError::Server(format!("status {s}")))
                } else {
                    Err(SttError::Server(format!("unexpected status {s}: {detail}")))
                }
            }
        }
    }
}

fn is_client_error(e: &SttError) -> bool {
    matches!(e, SttError::Server(m) if m.starts_with("unexpected status 4"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::Server;

    fn stt(url: String) -> Stt {
        let secrets = Arc::new(crate::secrets::fake::InMemoryStore::default());
        secrets.set(KEY_OPENAI, "sk-test").unwrap();
        Stt::new(
            SttConfig {
                openai_base_url: url.clone(),
                mistral_base_url: url,
            },
            secrets,
        )
    }

    impl Stt {
        async fn transcribe(&self, wav: Vec<u8>) -> Result<String, SttError> {
            self.transcribe_with_prompt(wav, None).await
        }

        async fn transcribe_with_prompt(
            &self,
            wav: Vec<u8>,
            prompt: Option<&str>,
        ) -> Result<String, SttError> {
            let req = SttRequest {
                model: "whisper-1",
                prompt,
                glossary: None,
                language: Some("de"),
            };
            self.transcribe_request(wav, req).await
        }
    }

    #[tokio::test]
    async fn success_returns_text() {
        let mut s = Server::new_async().await;
        let _m = s
            .mock("POST", "/v1/audio/transcriptions")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"text":"hello world"}"#)
            .create_async()
            .await;
        let stt = stt(s.url());
        let r = stt.transcribe(vec![0u8; 16]).await.unwrap();
        assert_eq!(r, "hello world");
    }

    #[tokio::test]
    async fn auth_error_no_retry() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .with_status(401)
            .expect(1)
            .create_async()
            .await;
        let stt = stt(s.url());
        assert!(matches!(
            stt.transcribe(vec![0u8; 16]).await,
            Err(SttError::Auth)
        ));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn server_5xx_retries_then_fails() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .with_status(502)
            .expect(3)
            .create_async()
            .await;
        let stt = stt(s.url());
        assert!(matches!(
            stt.transcribe(vec![0u8; 16]).await,
            Err(SttError::Server(_))
        ));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn rate_limit_one_retry_then_fails() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .with_status(429)
            .expect(2)
            .create_async()
            .await;
        let stt = stt(s.url());
        assert!(matches!(
            stt.transcribe(vec![0u8; 16]).await,
            Err(SttError::RateLimited)
        ));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn prompt_is_sent_in_multipart_when_some() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .match_body(mockito::Matcher::Regex(
                r#"name="prompt"[\s\S]+Tom Schöninger"#.into(),
            ))
            .with_status(200)
            .with_body(r#"{"text":"hi"}"#)
            .expect(1)
            .create_async()
            .await;
        let stt = stt(s.url());
        let _ = stt
            .transcribe_with_prompt(vec![0u8; 16], Some("Tom Schöninger"))
            .await
            .unwrap();
        m.assert_async().await;
    }

    #[tokio::test]
    async fn prompt_omitted_when_none() {
        let mut s = Server::new_async().await;
        // match_request gives us the full Request so we can assert the body
        // does NOT contain a `name="prompt"` part — guards against a regression
        // where `None` silently forwards an empty or stale prompt.
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .match_request(|req| {
                req.utf8_lossy_body()
                    .map(|b| !b.contains(r#"name="prompt""#))
                    .unwrap_or(false)
            })
            .with_status(200)
            .with_body(r#"{"text":"hi"}"#)
            .expect(1)
            .create_async()
            .await;
        let stt = stt(s.url());
        let _ = stt
            .transcribe_with_prompt(vec![0u8; 16], None)
            .await
            .unwrap();
        m.assert_async().await;
    }
}
