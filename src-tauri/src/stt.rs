use crate::secrets::SecretStore;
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

#[derive(Deserialize)]
struct WhisperResponse {
    text: String,
}

#[derive(Clone)]
pub struct SttConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub language: Option<String>,
}

pub struct Stt {
    client: reqwest::Client,
    cfg: SttConfig,
    secrets: Option<Arc<dyn SecretStore>>,
    key_name: Option<String>,
}

impl Stt {
    pub fn new(cfg: SttConfig) -> Self {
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

    fn resolve_key(&self) -> Result<String, SttError> {
        if let (Some(s), Some(name)) = (&self.secrets, &self.key_name) {
            match s.get(name) {
                Ok(Some(k)) if !k.is_empty() => Ok(k),
                _ => Err(SttError::MissingKey),
            }
        } else if !self.cfg.api_key.is_empty() {
            Ok(self.cfg.api_key.clone())
        } else {
            Err(SttError::MissingKey)
        }
    }

    pub async fn transcribe(&self, wav: Vec<u8>) -> Result<String, SttError> {
        self.transcribe_with_options(wav, &self.cfg.model, None, self.cfg.language.as_deref())
            .await
    }

    pub async fn transcribe_with_prompt(
        &self,
        wav: Vec<u8>,
        prompt: Option<&str>,
    ) -> Result<String, SttError> {
        self.transcribe_with_options(wav, &self.cfg.model, prompt, self.cfg.language.as_deref())
            .await
    }

    /// `model` is passed per call (instead of read from `SttConfig`) so a
    /// model change in the settings applies to the next dictation without a
    /// restart.
    pub async fn transcribe_with_options(
        &self,
        wav: Vec<u8>,
        model: &str,
        prompt: Option<&str>,
        language: Option<&str>,
    ) -> Result<String, SttError> {
        let prompt_owned = prompt.map(|s| s.to_string());
        let lang_owned = language.map(|s| s.to_string());
        self.transcribe_with_retries(wav, model, prompt_owned, lang_owned, 2)
            .await
    }

    async fn transcribe_with_retries(
        &self,
        wav: Vec<u8>,
        model: &str,
        prompt: Option<String>,
        language: Option<String>,
        max_retries: u32,
    ) -> Result<String, SttError> {
        let mut attempt = 0u32;
        loop {
            match self
                .transcribe_once(wav.clone(), model, prompt.as_deref(), language.as_deref())
                .await
            {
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
                    let backoff = if attempt == 0 { 1 } else { 3 };
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    tracing::warn!(error = %e, attempt, "stt retrying");
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn transcribe_once(
        &self,
        wav: Vec<u8>,
        model: &str,
        prompt: Option<&str>,
        language: Option<&str>,
    ) -> Result<String, SttError> {
        let key = self.resolve_key()?;
        let url = format!("{}/v1/audio/transcriptions", self.cfg.base_url);
        let mut form = reqwest::multipart::Form::new()
            .text("model", model.to_string())
            .part(
                "file",
                reqwest::multipart::Part::bytes(wav)
                    .file_name("audio.wav")
                    .mime_str("audio/wav")
                    .unwrap(),
            );
        if let Some(lang) = language {
            if !lang.is_empty() && lang != "auto" {
                form = form.text("language", lang.to_string());
            }
        }
        if let Some(p) = prompt {
            if !p.trim().is_empty() {
                form = form.text("prompt", p.to_string());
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
        match resp.status().as_u16() {
            200 => {
                let body: WhisperResponse = resp
                    .json()
                    .await
                    .map_err(|e| SttError::Network(e.to_string()))?;
                Ok(body.text)
            }
            401 => Err(SttError::Auth),
            429 => Err(SttError::RateLimited),
            s if s >= 500 => Err(SttError::Server(format!("status {s}"))),
            s => Err(SttError::Server(format!("unexpected status {s}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::Server;

    fn cfg(url: String) -> SttConfig {
        SttConfig {
            base_url: url,
            api_key: "sk-test".into(),
            model: "whisper-1".into(),
            language: Some("de".into()),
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
        let stt = Stt::new(cfg(s.url()));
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
        let stt = Stt::new(cfg(s.url()));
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
        let stt = Stt::new(cfg(s.url()));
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
        let stt = Stt::new(cfg(s.url()));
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
        let stt = Stt::new(cfg(s.url()));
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
        let stt = Stt::new(cfg(s.url()));
        let _ = stt
            .transcribe_with_prompt(vec![0u8; 16], None)
            .await
            .unwrap();
        m.assert_async().await;
    }
}
