use crate::context::build_refine_context_message;
use crate::presets::Preset;
use crate::secrets::SecretStore;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum RefineError {
    #[error("auth")]
    Auth,
    #[error("server: {0}")]
    Server(String),
    #[error("network: {0}")]
    Network(String),
    #[error("empty response")]
    Empty,
    #[error("missing api key")]
    MissingKey,
}

#[derive(Clone)]
pub struct RefineConfig {
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
}

#[derive(Serialize)]
struct Msg<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Serialize)]
struct ChatReq<'a> {
    model: &'a str,
    messages: Vec<Msg<'a>>,
    temperature: f32,
    /// Hard ceiling on the reply. Clean-up output is roughly the size of its
    /// input, so this only ever bites when a model goes off the rails — which
    /// is exactly the runaway we want to cut short.
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    /// OpenRouter's unified switch for hybrid reasoning models. Sending it to
    /// a plain OpenAI endpoint would be rejected as an unknown argument, so
    /// it's only populated for OpenRouter.
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningOpt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
}

#[derive(Serialize)]
struct ReasoningOpt {
    enabled: bool,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

/// Ceiling for the refine reply, derived from the input length.
///
/// A transcript clean-up returns about as much text as it was given. Roughly
/// 3 chars per token, tripled for headroom (plus a floor for one-liners) means
/// legitimate output is never truncated, while a model that starts emitting
/// thousands of tokens of "thinking" is stopped instead of billing for it.
fn max_tokens_for(input_chars: usize) -> u32 {
    let est = (input_chars / 3 + 1) as u32;
    est.saturating_mul(3).clamp(256, 8192)
}

/// True when `base_url` is OpenRouter, which accepts the `reasoning` field.
fn is_openrouter(base_url: &str) -> bool {
    base_url.contains("openrouter.ai")
}

#[derive(Deserialize)]
struct StreamChunk {
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<TokenUsage>,
}
#[derive(Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: StreamDelta,
}
#[derive(Default, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct ChatResp {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<TokenUsage>,
}
#[derive(Deserialize)]
struct Choice {
    message: ChatMsg,
}
#[derive(Deserialize)]
struct ChatMsg {
    content: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
}

#[derive(Debug, Clone)]
pub struct RefineResult {
    pub text: String,
    pub model: String,
    pub usage: Option<TokenUsage>,
}

pub struct RefineFallback {
    pub base_url: String,
    pub key_name: String,
    pub default_model: String,
}

pub struct Refine {
    client: reqwest::Client,
    cfg: RefineConfig,
    secrets: Option<Arc<dyn SecretStore>>,
    key_name: Option<String>,
    fallback: Option<RefineFallback>,
}

impl Refine {
    pub fn new(cfg: RefineConfig) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap(),
            cfg,
            secrets: None,
            key_name: None,
            fallback: None,
        }
    }

    pub fn with_secret_source(mut self, secrets: Arc<dyn SecretStore>, key_name: &str) -> Self {
        self.secrets = Some(secrets);
        self.key_name = Some(key_name.to_string());
        self
    }

    pub fn with_fallback(mut self, fallback: RefineFallback) -> Self {
        self.fallback = Some(fallback);
        self
    }

    /// Returns (base_url, model, key) to use for this call.
    /// Prefers the primary provider; falls back to OpenAI if the primary key
    /// is missing but a fallback (typically OpenAI Chat Completions) is set.
    fn resolve_provider(&self, preset: &Preset) -> Result<(String, String, String), RefineError> {
        if let (Some(s), Some(name)) = (&self.secrets, &self.key_name) {
            if let Ok(Some(k)) = s.get(name) {
                if !k.is_empty() {
                    let model = preset
                        .model_override
                        .clone()
                        .unwrap_or_else(|| self.cfg.default_model.clone());
                    return Ok((self.cfg.base_url.clone(), model, k));
                }
            }
        } else if !self.cfg.api_key.is_empty() {
            let model = preset
                .model_override
                .clone()
                .unwrap_or_else(|| self.cfg.default_model.clone());
            return Ok((self.cfg.base_url.clone(), model, self.cfg.api_key.clone()));
        }
        if let (Some(fallback), Some(s)) = (&self.fallback, &self.secrets) {
            if let Ok(Some(k)) = s.get(&fallback.key_name) {
                if !k.is_empty() {
                    let model = preset
                        .model_override
                        .clone()
                        .unwrap_or_else(|| fallback.default_model.clone());
                    tracing::info!(model = %model, "refine: using fallback provider");
                    return Ok((fallback.base_url.clone(), model, k));
                }
            }
        }
        Err(RefineError::MissingKey)
    }

    pub async fn refine(
        &self,
        preset: &Preset,
        raw_text: &str,
    ) -> Result<RefineResult, RefineError> {
        self.refine_with_context(preset, raw_text, None).await
    }

    pub async fn refine_with_context(
        &self,
        preset: &Preset,
        raw_text: &str,
        context: Option<&str>,
    ) -> Result<RefineResult, RefineError> {
        let (base_url, model, key) = self.resolve_provider(preset)?;
        let model_owned = model.clone();
        let model_str = model.as_str();

        let ctx_message = context.and_then(|c| {
            let trimmed = c.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(build_refine_context_message(trimmed))
            }
        });

        let mut messages = Vec::with_capacity(3);
        messages.push(Msg { role: "system", content: &preset.system_prompt });
        if let Some(m) = &ctx_message {
            messages.push(Msg { role: "system", content: m.as_str() });
        }
        messages.push(Msg { role: "user", content: raw_text });

        let body = ChatReq {
            model: model_str,
            messages,
            temperature: 0.2,
            max_tokens: Some(max_tokens_for(raw_text.len())),
            reasoning: is_openrouter(&base_url).then(|| ReasoningOpt { enabled: false }),
            stream: None,
            stream_options: None,
        };
        let url = format!("{}/v1/chat/completions", base_url);
        let resp = self
            .client
            .post(url)
            .bearer_auth(&key)
            .json(&body)
            .send()
            .await
            .map_err(|e| RefineError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {
                let parsed: ChatResp = resp
                    .json()
                    .await
                    .map_err(|e| RefineError::Network(e.to_string()))?;
                let usage = parsed.usage;
                let txt = parsed
                    .choices
                    .into_iter()
                    .next()
                    .map(|c| c.message.content)
                    .ok_or(RefineError::Empty)?;
                Ok(RefineResult {
                    text: txt.trim().to_string(),
                    model: model_owned,
                    usage,
                })
            }
            401 => Err(RefineError::Auth),
            s => Err(RefineError::Server(format!("status {s}"))),
        }
    }
}

#[derive(Debug, Clone)]
pub enum StreamItem {
    Delta(String),
    Usage(TokenUsage),
    Done,
}

impl Refine {
    /// Streaming refine. Returns the resolved model name plus a receiver that
    /// yields content deltas as they arrive, then finally a `Done` (and
    /// optionally `Usage` if the provider sent it).
    pub async fn refine_stream(
        &self,
        preset: &Preset,
        raw_text: &str,
    ) -> Result<(String, tokio::sync::mpsc::UnboundedReceiver<Result<StreamItem, RefineError>>), RefineError>
    {
        self.refine_stream_with_context(preset, raw_text, None).await
    }

    pub async fn refine_stream_with_context(
        &self,
        preset: &Preset,
        raw_text: &str,
        context: Option<&str>,
    ) -> Result<(String, tokio::sync::mpsc::UnboundedReceiver<Result<StreamItem, RefineError>>), RefineError>
    {
        let (base_url, model, key) = self.resolve_provider(preset)?;
        let url = format!("{}/v1/chat/completions", base_url);

        let ctx_message = context.and_then(|c| {
            let trimmed = c.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(build_refine_context_message(trimmed))
            }
        });

        let mut messages = Vec::with_capacity(3);
        messages.push(Msg { role: "system", content: &preset.system_prompt });
        if let Some(m) = &ctx_message {
            messages.push(Msg { role: "system", content: m.as_str() });
        }
        messages.push(Msg { role: "user", content: raw_text });

        let body = ChatReq {
            model: &model,
            messages,
            temperature: 0.2,
            max_tokens: Some(max_tokens_for(raw_text.len())),
            reasoning: is_openrouter(&base_url).then(|| ReasoningOpt { enabled: false }),
            stream: Some(true),
            stream_options: Some(StreamOptions { include_usage: true }),
        };
        let resp = self
            .client
            .post(url)
            .bearer_auth(&key)
            .json(&body)
            .send()
            .await
            .map_err(|e| RefineError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {}
            401 => return Err(RefineError::Auth),
            s => return Err(RefineError::Server(format!("status {s}"))),
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let model_for_task = model.clone();
        tokio::task::spawn_local(async move {
            let mut buffer = String::new();
            let mut resp = resp;
            loop {
                match resp.chunk().await {
                    Ok(Some(bytes)) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                        // SSE events are separated by \n\n
                        while let Some(idx) = buffer.find("\n\n") {
                            let event: String = buffer.drain(..idx + 2).collect();
                            for line in event.lines() {
                                let Some(payload) = line.strip_prefix("data: ") else {
                                    continue;
                                };
                                if payload.trim() == "[DONE]" {
                                    let _ = tx.send(Ok(StreamItem::Done));
                                    return;
                                }
                                match serde_json::from_str::<StreamChunk>(payload) {
                                    Ok(chunk) => {
                                        if let Some(content) = chunk
                                            .choices
                                            .into_iter()
                                            .next()
                                            .and_then(|c| c.delta.content)
                                        {
                                            if !content.is_empty() {
                                                let _ = tx.send(Ok(StreamItem::Delta(content)));
                                            }
                                        }
                                        if let Some(usage) = chunk.usage {
                                            let _ = tx.send(Ok(StreamItem::Usage(usage)));
                                        }
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            error = %e,
                                            payload = %payload,
                                            model = %model_for_task,
                                            "stream chunk parse failed"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Ok(StreamItem::Done));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(RefineError::Network(e.to_string())));
                        return;
                    }
                }
            }
        });
        Ok((model, rx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::Preset;
    use mockito::Server;

    fn cfg(url: String) -> RefineConfig {
        RefineConfig {
            base_url: url,
            api_key: "x".into(),
            default_model: "openai/gpt-4o-mini".into(),
        }
    }
    fn preset() -> Preset {
        Preset {
            id: "id".into(),
            name: "Clean-up".into(),
            system_prompt: "Clean it.".into(),
            model_override: None,
            skip_refine: false,
        }
    }

    #[test]
    fn max_tokens_leaves_room_for_real_output() {
        // A 900-char transcript is ~300 tokens; the cap must sit well above
        // that so a legitimate clean-up is never truncated.
        assert!(max_tokens_for(900) >= 900);
        // Short inputs still get a usable floor.
        assert_eq!(max_tokens_for(1), 256);
        // And a runaway can't bill forever.
        assert_eq!(max_tokens_for(10_000_000), 8192);
    }

    #[test]
    fn reasoning_field_is_openrouter_only() {
        assert!(is_openrouter("https://openrouter.ai/api"));
        assert!(!is_openrouter("https://api.openai.com"));
    }

    #[tokio::test]
    async fn non_openrouter_gets_max_tokens_and_no_reasoning_field() {
        // The OpenAI endpoint rejects unknown arguments, so `reasoning` must
        // never appear on that path — while the token cap always does.
        let mut server = mockito::Server::new_async().await;
        let m = server
            .mock("POST", "/v1/chat/completions")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex(r#""max_tokens":\d+"#.into()),
            ]))
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"ok"}}]}"#)
            .create_async()
            .await;
        let r = Refine::new(RefineConfig {
            base_url: server.url(),
            api_key: "k".into(),
            default_model: "m".into(),
        });
        let preset = Preset {
            id: "1".into(),
            name: "p".into(),
            system_prompt: "Clean it.".into(),
            model_override: None,
            skip_refine: false,
        };
        let out = r.refine(&preset, "hello").await.unwrap();
        assert_eq!(out.text, "ok");
        m.assert_async().await;
        assert!(!is_openrouter(&server.url()));
    }

    #[tokio::test]
    async fn success_returns_trimmed_content() {
        let mut s = Server::new_async().await;
        let _m = s
            .mock("POST", "/v1/chat/completions")
            .with_status(200)
            .with_body(
                r#"{"choices":[{"message":{"content":"  refined  "}}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
            )
            .create_async()
            .await;
        let r = Refine::new(cfg(s.url()))
            .refine(&preset(), "hello")
            .await
            .unwrap();
        assert_eq!(r.text, "refined");
        assert_eq!(r.usage.unwrap().prompt_tokens, 3);
    }

    #[tokio::test]
    async fn auth_error_propagates() {
        let mut s = Server::new_async().await;
        let _m = s
            .mock("POST", "/v1/chat/completions")
            .with_status(401)
            .create_async()
            .await;
        let e = Refine::new(cfg(s.url()))
            .refine(&preset(), "hello")
            .await
            .unwrap_err();
        assert!(matches!(e, RefineError::Auth));
    }

    #[tokio::test]
    async fn empty_choices_errors() {
        let mut s = Server::new_async().await;
        let _m = s
            .mock("POST", "/v1/chat/completions")
            .with_status(200)
            .with_body(r#"{"choices":[]}"#)
            .create_async()
            .await;
        let e = Refine::new(cfg(s.url()))
            .refine(&preset(), "hello")
            .await
            .unwrap_err();
        assert!(matches!(e, RefineError::Empty));
    }

    #[tokio::test]
    async fn uses_preset_model_override_when_set() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/chat/completions")
            .match_body(mockito::Matcher::PartialJsonString(
                r#"{"model":"custom/model"}"#.into(),
            ))
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"ok"}}]}"#)
            .create_async()
            .await;
        let mut p = preset();
        p.model_override = Some("custom/model".into());
        let r = Refine::new(cfg(s.url())).refine(&p, "hi").await.unwrap();
        assert_eq!(r.model, "custom/model");
        m.assert_async().await;
    }

    #[tokio::test]
    async fn refine_with_context_inserts_second_system_message() {
        let mut s = Server::new_async().await;
        // The body must contain THREE messages: preset system, context system,
        // user. We assert by partial JSON match on the preset prompt and on
        // the context wrapping phrase.
        let m = s
            .mock("POST", "/v1/chat/completions")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex(r#""role":"system","content":"Clean it.""#.into()),
                mockito::Matcher::Regex(
                    r#""role":"system","content":"Kontext, auf den sich der Nutzer"#.into(),
                ),
                mockito::Matcher::Regex(r#""role":"user","content":"hello""#.into()),
            ]))
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"refined"}}]}"#)
            .expect(1)
            .create_async()
            .await;
        let r = Refine::new(cfg(s.url()))
            .refine_with_context(&preset(), "hello", Some("vorherige Mail an Tom"))
            .await
            .unwrap();
        assert_eq!(r.text, "refined");
        m.assert_async().await;
    }

    #[tokio::test]
    async fn refine_stream_with_context_inserts_second_system_message() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/chat/completions")
            .match_body(mockito::Matcher::AllOf(vec![
                mockito::Matcher::Regex(r#""role":"system","content":"Clean it.""#.into()),
                mockito::Matcher::Regex(
                    r#""role":"system","content":"Kontext, auf den sich der Nutzer"#.into(),
                ),
                mockito::Matcher::Regex(r#""stream":true"#.into()),
            ]))
            .with_status(200)
            .with_body("data: [DONE]\n\n")
            .expect(1)
            .create_async()
            .await;
        // Streaming requires a LocalSet because refine_stream uses spawn_local.
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let _ = Refine::new(cfg(s.url()))
                    .refine_stream_with_context(&preset(), "hello", Some("Tom"))
                    .await
                    .unwrap();
            })
            .await;
        m.assert_async().await;
    }

    #[tokio::test]
    async fn refine_without_context_uses_two_messages() {
        let mut s = Server::new_async().await;
        // match_request gives us the full body so we can assert BOTH presence
        // of the preset system message AND absence of the Kontext system
        // message — guards against a regression where None silently inserts it.
        let m = s
            .mock("POST", "/v1/chat/completions")
            .match_request(|req| {
                req.utf8_lossy_body()
                    .map(|b| {
                        b.contains(r#""role":"system","content":"Clean it.""#)
                            && !b.contains("Kontext, auf den sich der Nutzer")
                    })
                    .unwrap_or(false)
            })
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"refined"}}]}"#)
            .expect(1)
            .create_async()
            .await;
        let _ = Refine::new(cfg(s.url()))
            .refine_with_context(&preset(), "hello", None)
            .await
            .unwrap();
        m.assert_async().await;
    }

    #[tokio::test]
    async fn refine_stream_without_context_uses_two_messages() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/chat/completions")
            .match_request(|req| {
                req.utf8_lossy_body()
                    .map(|b| {
                        b.contains(r#""role":"system","content":"Clean it.""#)
                            && !b.contains("Kontext, auf den sich der Nutzer")
                    })
                    .unwrap_or(false)
            })
            .with_status(200)
            .with_body("data: [DONE]\n\n")
            .expect(1)
            .create_async()
            .await;
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let _ = Refine::new(cfg(s.url()))
                    .refine_stream_with_context(&preset(), "hello", None)
                    .await
                    .unwrap();
            })
            .await;
        m.assert_async().await;
    }
}
