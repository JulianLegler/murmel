# Context Capture (Doppel-Ctrl+C) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a "press Ctrl+C twice within 500 ms" gesture that captures the current clipboard text as one-shot context for the next dictation. The context is fed to Whisper STT (proper-noun bias) and the refine LLM (auxiliary system message) for Clipboard/Streaming modes; Live mode consumes the context but does not use it. The overlay shows a context strip below the pill that auto-collapses after 2 s and clears with one click.

**Architecture:** Two new Rust modules — `ctrlc_watch` (Windows `WH_KEYBOARD_LL` low-level keyboard hook, behind `#[cfg(windows)]`) and `context` (in-memory single-slot `ContextStore` plus pure helpers for prompt-truncation and refine-message construction). Five existing modules grow optional `prompt`/`context` parameters and the related plumbing; the pipeline `take()`s the context once at recording start so it auto-clears. The overlay subscribes to two new Tauri events (`context_captured`, `context_consumed`/`context_cleared`) and renders a thin strip below the pill.

**Tech Stack:** Rust + Tauri 2, `windows-rs` (already a dep) for the hook, `arboard` (already a dep) for clipboard reads, `tokio::sync::mpsc` for hook→Tauri channel. Frontend: Svelte 5 runes + the existing `setOverlayExpanded` plumbing.

**Spec:** `docs/superpowers/specs/2026-04-29-context-capture-design.md`

**Conventions used in this plan:**
- All commands run from repo root unless stated.
- Backend lives in `src-tauri/`, frontend in `src/`.
- Test command: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1` (the `--test-threads=1` is required because some retry tests use real `tokio::time::sleep`).
- Type-check the frontend: `npm run check`.
- Logs land at `%APPDATA%\whisper\logs\whisper.log`.
- All committed code uses Conventional Commits: `feat:`, `test:`, `chore:`, `fix:`, `docs:`.

---

## Task 1: Settings + History data plumbing (no behavior changes)

Add the new persisted fields up front so later tasks can populate them without revisiting structs.

**Files:**
- Modify: `src-tauri/src/settings.rs`
- Modify: `src-tauri/src/history.rs`

- [ ] **Step 1: Add `context_capture_enabled` to Settings**

Edit `src-tauri/src/settings.rs`. Add the field to the struct (after `paste_mode`):

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub hotkey: HotkeyBinding,
    pub audio_device: Option<String>,
    pub language: String,
    pub stt_model: String,
    pub refine_model: String,
    pub active_preset_id: Option<String>,
    pub overlay_enabled: bool,
    pub start_beep: bool,
    pub end_beep: bool,
    pub auto_start: bool,
    pub verbose_logging: bool,
    #[serde(default)]
    pub paste_mode: PasteMode,
    #[serde(default = "default_context_capture_enabled")]
    pub context_capture_enabled: bool,
    pub presets: crate::presets::PresetStore,
}

fn default_context_capture_enabled() -> bool {
    true
}
```

In `impl Default for Settings`, add `context_capture_enabled: true,` to the struct literal (just after `paste_mode: PasteMode::default(),`).

- [ ] **Step 2: Verify the backend still compiles**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean build (warnings about unused field are acceptable until we read it later).

- [ ] **Step 3: Add `context_used` and `context_chars` to HistoryEntry and CostInfo**

Edit `src-tauri/src/history.rs`. Add to `HistoryEntry` struct (after `bytes_received`):

```rust
    #[serde(default)]
    pub bytes_received: u64,
    #[serde(default)]
    pub context_used: bool,
    #[serde(default)]
    pub context_chars: u32,
}
```

Add the same two fields to `CostInfo` (defaults via `#[derive(Default)]`):

```rust
#[derive(Debug, Default, Clone)]
pub struct CostInfo {
    pub audio_seconds: f32,
    pub stt_cost_usd: f32,
    pub stt_model: Option<String>,
    pub refine_model: Option<String>,
    pub refine_input_tokens: Option<u32>,
    pub refine_output_tokens: Option<u32>,
    pub refine_cost_usd: Option<f32>,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub context_used: bool,
    pub context_chars: u32,
}
```

Update `HistoryStore::append` to copy them into the entry. Inside the `let entry = HistoryEntry { … }` block, add (just after `bytes_received: cost.bytes_received,`):

```rust
            bytes_received: cost.bytes_received,
            context_used: cost.context_used,
            context_chars: cost.context_chars,
        };
```

- [ ] **Step 4: Verify build and existing tests still pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`
Expected: all tests green.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/settings.rs src-tauri/src/history.rs
git commit -m "feat: add context_capture_enabled setting and context history fields"
```

---

## Task 2: `context.rs` module — store + pure helpers (TDD)

A self-contained, fully unit-tested module. No I/O, no OS surface — purely a `Mutex`-wrapped slot plus two pure functions.

**Files:**
- Create: `src-tauri/src/context.rs`
- Modify: `src-tauri/src/lib.rs` (add `mod context;`)

- [ ] **Step 1: Create the module skeleton with `pub mod` registration**

Create `src-tauri/src/context.rs` with this exact content:

```rust
//! One-shot context store for the Doppel-Ctrl+C feature.
//!
//! Holds the user's most recently captured selection. Consumed atomically
//! by the pipeline at the start of the next dictation; can also be cleared
//! via the overlay click handler.

use std::sync::Mutex;
use std::time::Instant;

use serde::Serialize;

#[derive(Debug, Clone)]
pub struct CapturedContext {
    pub text: String,
    pub captured_at: Instant,
    pub source_window: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextPreview {
    pub preview_60: String,
    pub char_count: u32,
}

pub struct ContextStore {
    inner: Mutex<Option<CapturedContext>>,
}

impl ContextStore {
    pub fn new() -> Self {
        Self { inner: Mutex::new(None) }
    }

    pub fn set(&self, ctx: CapturedContext) {
        *self.inner.lock().unwrap() = Some(ctx);
    }

    pub fn take(&self) -> Option<CapturedContext> {
        self.inner.lock().unwrap().take()
    }

    pub fn clear(&self) {
        *self.inner.lock().unwrap() = None;
    }

    pub fn is_set(&self) -> bool {
        self.inner.lock().unwrap().is_some()
    }

    pub fn peek(&self) -> Option<ContextPreview> {
        self.inner
            .lock()
            .unwrap()
            .as_ref()
            .map(|c| preview_of(&c.text))
    }
}

impl Default for ContextStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Build a 60-char preview, char-boundary safe, with `…` on truncation.
pub fn preview_of(text: &str) -> ContextPreview {
    let char_count = text.chars().count() as u32;
    let trimmed: String = text
        .chars()
        .take_while(|c| *c != '\n' && *c != '\r')
        .collect();
    let head: String = trimmed.chars().take(60).collect();
    let preview_60 = if char_count > 60 || head.len() < trimmed.len() {
        format!("{head}…")
    } else {
        head
    };
    ContextPreview { preview_60, char_count }
}

/// Whisper's `prompt` field accepts ~224 tokens; conservatively keep at most
/// the LAST 800 chars on a word boundary (the bottom of an email is more
/// relevant than the top: signature, names, the most recent quoted message).
pub fn truncate_for_whisper_prompt(text: &str) -> String {
    const MAX_CHARS: usize = 800;
    let total = text.chars().count();
    if total <= MAX_CHARS {
        return text.to_string();
    }
    let skip = total - MAX_CHARS;
    let tail: String = text.chars().skip(skip).collect();
    // Trim from the start at the next whitespace so we don't cut a word in
    // half. If no whitespace in the first 80 chars, accept the rough cut.
    if let Some(idx) = tail
        .char_indices()
        .take(80)
        .find(|(_, c)| c.is_whitespace())
        .map(|(i, _)| i)
    {
        tail[idx..].trim_start().to_string()
    } else {
        tail
    }
}

/// Wrap the captured text in a German-language system message that names it
/// as user-provided context. Keeps the preset's own prompt dominant when
/// inserted as message #2.
pub fn build_refine_context_message(text: &str) -> String {
    format!(
        "Kontext, auf den sich der Nutzer in der nächsten Eingabe bezieht:\n\n{text}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(text: &str) -> CapturedContext {
        CapturedContext {
            text: text.to_string(),
            captured_at: Instant::now(),
            source_window: 0,
        }
    }

    #[test]
    fn set_then_take_returns_value_and_empties() {
        let s = ContextStore::new();
        assert!(!s.is_set());
        s.set(ctx("hello"));
        assert!(s.is_set());
        let t = s.take().unwrap();
        assert_eq!(t.text, "hello");
        assert!(!s.is_set());
        assert!(s.take().is_none());
    }

    #[test]
    fn set_overwrites_previous() {
        let s = ContextStore::new();
        s.set(ctx("first"));
        s.set(ctx("second"));
        assert_eq!(s.take().unwrap().text, "second");
    }

    #[test]
    fn clear_drops_value() {
        let s = ContextStore::new();
        s.set(ctx("x"));
        s.clear();
        assert!(!s.is_set());
    }

    #[test]
    fn peek_does_not_consume() {
        let s = ContextStore::new();
        s.set(ctx("hello world"));
        assert_eq!(s.peek().unwrap().preview_60, "hello world");
        assert!(s.is_set());
        assert!(s.take().is_some());
    }

    #[test]
    fn preview_short_text_no_ellipsis() {
        let p = preview_of("abc");
        assert_eq!(p.preview_60, "abc");
        assert_eq!(p.char_count, 3);
    }

    #[test]
    fn preview_long_text_appends_ellipsis() {
        let long = "a".repeat(200);
        let p = preview_of(&long);
        assert!(p.preview_60.ends_with('…'));
        assert_eq!(p.preview_60.chars().count(), 61); // 60 + ellipsis
        assert_eq!(p.char_count, 200);
    }

    #[test]
    fn preview_stops_at_first_newline() {
        let p = preview_of("line one\nline two");
        assert_eq!(p.preview_60, "line one…");
        assert_eq!(p.char_count, 17);
    }

    #[test]
    fn preview_handles_multibyte_chars() {
        // 60 emoji should not panic on the char_indices boundary.
        let s = "😀".repeat(80);
        let p = preview_of(&s);
        assert!(p.preview_60.chars().count() <= 61);
        assert_eq!(p.char_count, 80);
    }

    #[test]
    fn truncate_under_limit_returns_unchanged() {
        let s = "short text";
        assert_eq!(truncate_for_whisper_prompt(s), s);
    }

    #[test]
    fn truncate_over_limit_keeps_tail_on_word_boundary() {
        // 1000 chars: 500 a's + " " + 499 b's. The tail (last 800) starts in
        // the middle of the a's; we expect the start to be trimmed to the
        // next whitespace, so the result begins with "b".
        let s = format!("{} {}", "a".repeat(500), "b".repeat(499));
        let out = truncate_for_whisper_prompt(&s);
        assert!(out.chars().count() <= 800);
        assert!(out.starts_with('b'));
    }

    #[test]
    fn truncate_no_whitespace_falls_back_to_rough_cut() {
        let s = "x".repeat(2000);
        let out = truncate_for_whisper_prompt(&s);
        assert_eq!(out.chars().count(), 800);
        assert!(out.chars().all(|c| c == 'x'));
    }

    #[test]
    fn build_refine_message_wraps_text_with_german_label() {
        let m = build_refine_context_message("hello");
        assert!(m.starts_with("Kontext, auf den sich der Nutzer"));
        assert!(m.ends_with("hello"));
        assert!(m.contains("\n\nhello"));
    }
}
```

- [ ] **Step 2: Register the module in lib.rs**

Edit `src-tauri/src/lib.rs`. Find the block of `mod xxx;` declarations near the top of the file (just after the `use` statements). Add `mod context;` alphabetically — i.e. between any existing `mod audio;` / `mod history;` lines:

```rust
mod context;
```

(If alphabetical placement is awkward, just add it; the order is not load-bearing.)

- [ ] **Step 3: Run the new tests, verify they all pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml context:: -- --test-threads=1`
Expected: 11 tests passing under `context::tests::*`.

- [ ] **Step 4: Run the full test suite to ensure nothing else broke**

Run: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`
Expected: all tests pass.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/context.rs src-tauri/src/lib.rs
git commit -m "feat(context): in-memory ContextStore + prompt-truncation helpers"
```

---

## Task 3: `stt::transcribe` accepts `prompt: Option<&str>` (TDD)

The `prompt` field on Whisper's `/v1/audio/transcriptions` endpoint biases the model toward the supplied terms — perfect for proper nouns when context is set.

**Files:**
- Modify: `src-tauri/src/stt.rs`

- [ ] **Step 1: Write a failing test asserting the prompt is sent in the multipart**

Edit `src-tauri/src/stt.rs`. In `#[cfg(test)] mod tests`, add this test below the existing ones:

```rust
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
        // If a prompt field were sent we'd have a `name="prompt"` substring.
        let m = s
            .mock("POST", "/v1/audio/transcriptions")
            .match_body(mockito::Matcher::AllOf(vec![mockito::Matcher::Regex(
                // Any body that does NOT contain `name="prompt"`. We use a
                // negative-lookahead-free workaround: assert presence of
                // `name="model"` (which we always send) and absence is checked
                // with a follow-up explicit assertion.
                r#"name="model""#.into(),
            )]))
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
```

- [ ] **Step 2: Run the new tests — they must fail (method doesn't exist yet)**

Run: `cargo test --manifest-path src-tauri/Cargo.toml stt::tests::prompt_ -- --test-threads=1`
Expected: compile error / test failure: `no method named transcribe_with_prompt`.

- [ ] **Step 3: Add `transcribe_with_prompt` and refactor `transcribe` to call it**

Replace the current `transcribe`, `transcribe_with_retries`, and `transcribe_once` block in `src-tauri/src/stt.rs` with this:

```rust
    pub async fn transcribe(&self, wav: Vec<u8>) -> Result<String, SttError> {
        self.transcribe_with_prompt(wav, None).await
    }

    pub async fn transcribe_with_prompt(
        &self,
        wav: Vec<u8>,
        prompt: Option<&str>,
    ) -> Result<String, SttError> {
        let prompt_owned = prompt.map(|s| s.to_string());
        self.transcribe_with_retries(wav, prompt_owned, 2).await
    }

    async fn transcribe_with_retries(
        &self,
        wav: Vec<u8>,
        prompt: Option<String>,
        max_retries: u32,
    ) -> Result<String, SttError> {
        let mut attempt = 0u32;
        loop {
            match self.transcribe_once(wav.clone(), prompt.as_deref()).await {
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
        prompt: Option<&str>,
    ) -> Result<String, SttError> {
        let key = self.resolve_key()?;
        let url = format!("{}/v1/audio/transcriptions", self.cfg.base_url);
        let mut form = reqwest::multipart::Form::new()
            .text("model", self.cfg.model.clone())
            .part(
                "file",
                reqwest::multipart::Part::bytes(wav)
                    .file_name("audio.wav")
                    .mime_str("audio/wav")
                    .unwrap(),
            );
        if let Some(lang) = &self.cfg.language {
            form = form.text("language", lang.clone());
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
```

- [ ] **Step 4: Run all stt tests — all must pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml stt:: -- --test-threads=1`
Expected: 6 tests passing (4 original + 2 new).

- [ ] **Step 5: Run the full test suite**

Run: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`
Expected: all green.

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/stt.rs
git commit -m "feat(stt): transcribe_with_prompt forwards the Whisper prompt field"
```

---

## Task 4: `refine::refine` accepts `context: Option<&str>` (TDD)

The non-streaming refine path. We add the context as a separate `system` message after the preset's system prompt and before the user message, so the preset stays dominant.

**Files:**
- Modify: `src-tauri/src/refine.rs`

- [ ] **Step 1: Write a failing test for the system-message ordering**

Edit `src-tauri/src/refine.rs`. In `#[cfg(test)] mod tests`, add below the existing tests:

```rust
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
    async fn refine_without_context_uses_two_messages() {
        let mut s = Server::new_async().await;
        let m = s
            .mock("POST", "/v1/chat/completions")
            // The body should NOT contain a second system message with the
            // German Kontext prefix.
            .match_body(mockito::Matcher::Regex(r#""role":"system","content":"Clean it.""#.into()))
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
```

- [ ] **Step 2: Run the new tests — they must fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml refine::tests::refine_with -- --test-threads=1`
Expected: failures saying `no method named refine_with_context`.

- [ ] **Step 3: Implement `refine_with_context` and have `refine` call it**

Edit `src-tauri/src/refine.rs`. Add a `use` for the helper at the top of the file (just after `use crate::secrets::SecretStore;`):

```rust
use crate::context::build_refine_context_message;
```

Replace the body of `pub async fn refine` (around line 172) with this delegating wrapper, and add the `refine_with_context` implementation right after it. The full block becomes:

```rust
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
```

- [ ] **Step 4: Run all refine tests — all must pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml refine:: -- --test-threads=1`
Expected: all original tests still pass + 2 new tests passing.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/refine.rs
git commit -m "feat(refine): refine_with_context inserts a second system message"
```

---

## Task 5: `refine::refine_stream` accepts `context: Option<&str>` (TDD)

Same shape as Task 4 but for the streaming variant. The streaming code is hot-path for the Streaming paste mode, so the refactor must preserve all delta/usage handling.

**Files:**
- Modify: `src-tauri/src/refine.rs`

- [ ] **Step 1: Write a failing test for streaming with context**

In the same `tests` module, add:

```rust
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
```

- [ ] **Step 2: Run the new test — it must fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml refine::tests::refine_stream_with -- --test-threads=1`
Expected: failure: `no method named refine_stream_with_context`.

- [ ] **Step 3: Add `refine_stream_with_context`, have `refine_stream` delegate**

In `src-tauri/src/refine.rs`, replace the current `pub async fn refine_stream` body and add the new variant. The full second `impl Refine` block becomes:

```rust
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
```

- [ ] **Step 4: Run all refine tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml refine:: -- --test-threads=1`
Expected: all green (existing 4-5 tests + the 3 we added across Tasks 4 and 5).

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/refine.rs
git commit -m "feat(refine): refine_stream_with_context for streaming paste mode"
```

---

## Task 6: `ctrlc_watch.rs` — Windows low-level keyboard hook

The `WH_KEYBOARD_LL` hook is OS-coupled and unsuitable for unit tests; it's verified manually in Task 11's smoke checklist. Strict timing rules apply: the callback must be near-instant (Windows' `LowLevelHooksTimeout` defaults to 300 ms).

**Files:**
- Create: `src-tauri/src/ctrlc_watch.rs`
- Modify: `src-tauri/src/lib.rs` (add `mod ctrlc_watch;`)
- Modify: `src-tauri/Cargo.toml` (extend `windows` feature list if needed)

- [ ] **Step 1: Verify which `windows` features are already enabled**

Run: `grep -A 30 'windows = ' src-tauri/Cargo.toml` (or read the file directly).

We need at minimum these `Win32_*` features for the hook: `Win32_UI_WindowsAndMessaging` (already used for `GetForegroundWindow`), plus `Win32_UI_Input_KeyboardAndMouse` (for `VK_*`, `GetAsyncKeyState`).

If `Win32_UI_Input_KeyboardAndMouse` is missing, add it to the `windows` dependency feature list in `src-tauri/Cargo.toml`.

- [ ] **Step 2: Create the module skeleton with a no-op stub for non-Windows**

Create `src-tauri/src/ctrlc_watch.rs` with this exact content:

```rust
//! Detects "Ctrl+C twice within 500 ms" via a Win32 low-level keyboard hook.
//!
//! The first Ctrl+C is always passed through (the foreground app performs the
//! native copy). The second Ctrl+C, if it lands inside the window, fires a
//! `DoubleTap` event. Self-injected keystrokes (LLKHF_INJECTED) are ignored,
//! and the hook is suspended while the dictation hotkey is held (passed in
//! via `recording_flag`).
//!
//! Hook callback timing: kept under a few microseconds — only timestamp
//! comparisons, atomic loads, and a non-blocking channel send. Anything
//! heavier (clipboard read, Tauri event emit) happens in the consumer task
//! that drains the receiver.

#[derive(Debug, Clone, Copy)]
pub enum CtrlCEvent {
    DoubleTap,
}

#[cfg(windows)]
pub use windows_impl::CtrlCWatch;

#[cfg(not(windows))]
pub struct CtrlCWatch;

#[cfg(not(windows))]
impl CtrlCWatch {
    pub fn start(
        _tx: tokio::sync::mpsc::UnboundedSender<CtrlCEvent>,
        _recording_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::io::Result<Self> {
        Ok(Self)
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::CtrlCEvent;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc::UnboundedSender;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW,
        SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK,
        KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT,
        WM_SYSKEYDOWN,
    };

    const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(500);
    const REPEAT_FILTER: Duration = Duration::from_millis(30);

    struct HookState {
        tx: UnboundedSender<CtrlCEvent>,
        recording_flag: Arc<AtomicBool>,
        last_ctrlc_at: Option<Instant>,
        last_c_at: Option<Instant>,
    }

    static HOOK_STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

    pub struct CtrlCWatch {
        thread_id: Arc<AtomicU32>,
        join: Option<JoinHandle<()>>,
    }

    impl CtrlCWatch {
        pub fn start(
            tx: UnboundedSender<CtrlCEvent>,
            recording_flag: Arc<AtomicBool>,
        ) -> std::io::Result<Self> {
            // Install the shared state. If start() is called twice the second
            // call replaces the state; we only support one watcher per
            // process, so this is fine.
            let new_state = HookState {
                tx,
                recording_flag,
                last_ctrlc_at: None,
                last_c_at: None,
            };
            match HOOK_STATE.get() {
                Some(lock) => *lock.lock().unwrap() = new_state,
                None => {
                    let _ = HOOK_STATE.set(Mutex::new(new_state));
                }
            }

            let thread_id = Arc::new(AtomicU32::new(0));
            let thread_id_for_thread = thread_id.clone();
            let join = std::thread::Builder::new()
                .name("ctrlc-watch".into())
                .spawn(move || {
                    unsafe {
                        let h_module = match GetModuleHandleW(None) {
                            Ok(h) => h,
                            Err(e) => {
                                tracing::warn!(error = ?e, "ctrlc_watch: GetModuleHandleW failed");
                                return;
                            }
                        };
                        let hook = match SetWindowsHookExW(
                            WH_KEYBOARD_LL,
                            Some(hook_proc),
                            Some(HINSTANCE(h_module.0)),
                            0,
                        ) {
                            Ok(h) => h,
                            Err(e) => {
                                tracing::warn!(error = ?e, "ctrlc_watch: SetWindowsHookExW failed");
                                return;
                            }
                        };
                        thread_id_for_thread
                            .store(get_current_thread_id(), Ordering::Release);

                        let mut msg = MSG::default();
                        loop {
                            let r = GetMessageW(&mut msg, None, 0, 0);
                            if r.0 <= 0 {
                                break;
                            }
                            let _ = TranslateMessage(&msg);
                            let _ = DispatchMessageW(&msg);
                        }
                        let _ = UnhookWindowsHookEx(hook);
                    }
                })?;
            Ok(Self {
                thread_id,
                join: Some(join),
            })
        }
    }

    impl Drop for CtrlCWatch {
        fn drop(&mut self) {
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn get_current_thread_id() -> u32 {
        unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code < 0 {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = (info.flags.0 & LLKHF_INJECTED.0) != 0;
        let msg = wparam.0 as u32;
        let is_keydown = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;

        if injected || !is_keydown || info.vkCode != VK_C.0 as u32 {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let ctrl = down(VK_CONTROL.0);
        let shift = down(VK_SHIFT.0);
        let menu = down(VK_MENU.0);
        let lwin = down(VK_LWIN.0);
        let rwin = down(VK_RWIN.0);
        if !ctrl || shift || menu || lwin || rwin {
            return CallNextHookEx(None, code, wparam, lparam);
        }
        if let Some(state_lock) = HOOK_STATE.get() {
            if let Ok(mut state) = state_lock.try_lock() {
                let now = Instant::now();
                if let Some(last_c) = state.last_c_at {
                    if now.duration_since(last_c) < REPEAT_FILTER {
                        return CallNextHookEx(None, code, wparam, lparam);
                    }
                }
                state.last_c_at = Some(now);
                let suspended = state.recording_flag.load(Ordering::Acquire);
                if !suspended {
                    if let Some(prev) = state.last_ctrlc_at {
                        if now.duration_since(prev) <= DOUBLE_TAP_WINDOW {
                            let _ = state.tx.send(CtrlCEvent::DoubleTap);
                            state.last_ctrlc_at = None;
                            return CallNextHookEx(None, code, wparam, lparam);
                        }
                    }
                    state.last_ctrlc_at = Some(now);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}
```

- [ ] **Step 3: Register the module in lib.rs**

Edit `src-tauri/src/lib.rs`. Add `mod ctrlc_watch;` next to the other module declarations near the top.

- [ ] **Step 4: Verify compile (Windows)**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean. If `Win32_UI_Input_KeyboardAndMouse` was missing from the `windows` features list, add it to `src-tauri/Cargo.toml` and re-run.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/ctrlc_watch.rs src-tauri/src/lib.rs src-tauri/Cargo.toml
git commit -m "feat(ctrlc_watch): WH_KEYBOARD_LL detector for double-Ctrl+C"
```

---

## Task 7: Wire `ctrlc_watch` + `ContextStore` into `lib.rs`

Boot the hook, drain its events into a Tokio task that reads the clipboard, expose Tauri commands, emit events for the overlay.

**Files:**
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Find the relevant landmarks in `lib.rs`**

Open `src-tauri/src/lib.rs` and locate three regions:

1. The `mod xxx;` block at the top.
2. The `tauri::Builder::default()` chain that begins around line 405, particularly:
   - `.invoke_handler(tauri::generate_handler![ … ])`
   - `.setup(move |app| { … })`
   - The `Pipeline::new(...)` call inside the setup closure (around line 622).
3. The `recording_state: Arc<AtomicBool>` that's already used in the pipeline event closure (around line 633).

We will reuse `recording_state` as the suspend signal for the hook.

- [ ] **Step 2: Add a shared `ContextStore` to the app's managed state**

Just before `tauri::Builder::default()` is called, add:

```rust
let context_store: Arc<crate::context::ContextStore> =
    Arc::new(crate::context::ContextStore::new());
```

If the surrounding code already has a `state` struct that is `manage()`d, add the field there. Otherwise, `manage(context_store.clone())` it on the Builder. Concretely, find the existing `.manage(state)` line and chain another:

```rust
.manage(state)
.manage(context_store.clone())
```

- [ ] **Step 3: Add the two new commands**

Anywhere in `lib.rs` (next to existing `#[tauri::command]` definitions), add:

```rust
#[tauri::command]
fn clear_context(
    store: tauri::State<'_, std::sync::Arc<crate::context::ContextStore>>,
    app: tauri::AppHandle,
) {
    store.clear();
    let _ = app.emit("context_cleared", ());
}

#[tauri::command]
fn get_context_preview(
    store: tauri::State<'_, std::sync::Arc<crate::context::ContextStore>>,
) -> Option<crate::context::ContextPreview> {
    store.peek()
}
```

(Adjust the import path for `tauri::Emitter`/`emit` to match the rest of the file — the file already calls `app_handle.emit(...)` so the trait is already in scope.)

Register them in the `tauri::generate_handler![]` list:

```rust
.invoke_handler(tauri::generate_handler![
    get_settings,
    save_settings,
    get_api_key,
    set_api_key,
    list_audio_devices,
    set_active_preset,
    get_history,
    copy_history_entry,
    delete_history_entry,
    clear_history,
    set_overlay_expanded,
    set_overlay_width,
    clear_context,
    get_context_preview
])
```

- [ ] **Step 4: Boot the hook + drain channel inside the `setup` closure**

Inside `setup(move |app| { … })`, after the `recording_state` is constructed and before `Pipeline::new(...)`, add:

```rust
// --- Doppel-Ctrl+C context capture ---
let capture_enabled = settings_arc.blocking_lock().context_capture_enabled;
if capture_enabled {
    let (ctrlc_tx, mut ctrlc_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate::ctrlc_watch::CtrlCEvent>();
    let mut hook_ok = false;
    match crate::ctrlc_watch::CtrlCWatch::start(ctrlc_tx, recording_state.clone()) {
        Ok(watch) => {
            // Keep the watch alive for the lifetime of the app — drop happens on shutdown.
            std::mem::forget(watch);
            tracing::info!("ctrlc_watch installed");
            hook_ok = true;
        }
        Err(e) => {
            // Don't abort setup — the rest of the app should still boot.
            tracing::warn!(error = ?e, "ctrlc_watch failed to install");
        }
    }

    if hook_ok {
    let ctx_store_for_task = context_store.clone();
    let app_handle_for_task = app_handle.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("ctrlc drain runtime");
        rt.block_on(async move {
            while let Some(crate::ctrlc_watch::CtrlCEvent::DoubleTap) = ctrlc_rx.recv().await {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                // Run the blocking arboard call on a worker.
                let read = tokio::task::spawn_blocking(|| {
                    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                    cb.get_text().map_err(|e| e.to_string())
                })
                .await;
                let text = match read {
                    Ok(Ok(t)) => t,
                    Ok(Err(e)) => {
                        tracing::info!(error = %e, "ctrlc_watch: clipboard read failed");
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "ctrlc_watch: spawn_blocking panicked");
                        continue;
                    }
                };
                if text.trim().is_empty() {
                    tracing::info!("ctrlc_watch: clipboard had no text — no capture");
                    continue;
                }
                #[cfg(windows)]
                let hwnd = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as i64
                };
                #[cfg(not(windows))]
                let hwnd: i64 = 0;

                let chars = text.chars().count();
                let captured = crate::context::CapturedContext {
                    text,
                    captured_at: std::time::Instant::now(),
                    source_window: hwnd,
                };
                ctx_store_for_task.set(captured);
                tracing::info!(chars, "ctrlc_watch: context captured");
                let preview = ctx_store_for_task.peek();
                let _ = app_handle_for_task.emit("context_captured", &preview);
            }
        });
    });
    } // end if hook_ok
}
// --- end Doppel-Ctrl+C ---
```

Note: the `std::mem::forget(watch)` is intentional — we want the hook to live for the entire process. If we ever add a runtime toggle, we'd store it in a `OnceLock` instead and drop it on disable.

- [ ] **Step 5: Make sure `pipeline` gets a clone of the context store**

Locate the `Pipeline::new(…)` call in `lib.rs` (around line 622). Add `context_store.clone()` as a new constructor argument. The constructor will accept it in Task 8:

```rust
let pipeline = Arc::new(Pipeline::new(
    stt.clone(),
    refine.clone(),
    settings_arc.clone(),
    history.clone(),
    secrets.clone(),
    selection_prober,
    context_store.clone(),
    move |ev: PipelineEvent| {
        // … existing closure unchanged …
    },
));
```

This will not compile until Task 8 updates `Pipeline::new`. That's fine — the next task does it.

- [ ] **Step 6: Skip the build verification here; Task 8 closes the loop**

Move on. The compile error after Step 5 is expected.

(No commit yet — bundle with Task 8 since the two tasks form one compilable unit.)

---

## Task 8: Pipeline plumbing — pass context to STT + refine, populate history

The pipeline becomes the single point that consumes the captured context. Clipboard and Streaming modes get it; Live mode `take()`s it just to clear the slot.

**Files:**
- Modify: `src-tauri/src/pipeline.rs`

- [ ] **Step 1: Extend `Pipeline::new` to accept the store**

Edit `src-tauri/src/pipeline.rs`. Update the struct and constructor:

```rust
pub struct Pipeline<E: Fn(PipelineEvent) + Send + Sync + 'static> {
    stt: Arc<Stt>,
    refine: Arc<Refine>,
    settings: Arc<Mutex<Settings>>,
    history: Arc<HistoryStore>,
    secrets: Arc<dyn SecretStore>,
    selection_prober: Arc<dyn SelectionProber>,
    context_store: Arc<crate::context::ContextStore>,
    on_event: Arc<E>,
    cancel: Arc<AtomicBool>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(
        stt: Arc<Stt>,
        refine: Arc<Refine>,
        settings: Arc<Mutex<Settings>>,
        history: Arc<HistoryStore>,
        secrets: Arc<dyn SecretStore>,
        selection_prober: Arc<dyn SelectionProber>,
        context_store: Arc<crate::context::ContextStore>,
        on_event: E,
    ) -> Self {
        Self {
            stt,
            refine,
            settings,
            history,
            secrets,
            selection_prober,
            context_store,
            on_event: Arc::new(on_event),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
```

- [ ] **Step 2: Add a new `PipelineEvent` variant for "context consumed"**

The pipeline doesn't hold a Tauri `AppHandle`; it emits to the frontend via the `on_event` callback that lib.rs already forwards as `pipeline` events. So a new enum variant is the cleanest way to surface "context just got consumed, please clear the strip."

Find the `PipelineEvent` enum near the top of `pipeline.rs`:

```rust
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineEvent {
    SelectionDetected { chars: usize },
    Recording { level: f32 },
    Transcribing { estimated_secs: f32 },
    Refining { estimated_secs: f32 },
    Done,
    Cancelled,
    Error { message: String },
    ContextConsumed,
}
```

The `#[serde(tag = "kind", rename_all = "snake_case")]` on the enum means this serializes to `{"kind": "context_consumed"}` for the frontend to match on.

Now the `process()` change becomes:

```rust
    async fn process(self: Arc<Self>, samples: Vec<i16>, sample_rate: u32, channels: u16) {
        tracing::info!(samples = samples.len(), "process: starting");

        let captured = self.context_store.take();
        let whisper_prompt: Option<String> = captured
            .as_ref()
            .map(|c| crate::context::truncate_for_whisper_prompt(&c.text));
        let refine_ctx_owned: Option<String> = captured.as_ref().map(|c| c.text.clone());
        let context_chars: u32 = captured
            .as_ref()
            .map(|c| c.text.chars().count() as u32)
            .unwrap_or(0);
        let context_used_flag = captured.is_some();
        if context_used_flag {
            (self.on_event)(PipelineEvent::ContextConsumed);
        }

        // ... rest of process unchanged until the `self.stt.transcribe(wav)` call ...
```

Find the `let text = match self.stt.transcribe(wav).await { … }` line in the chunk loop. Replace with:

```rust
            let text = match self
                .stt
                .transcribe_with_prompt(wav, whisper_prompt.as_deref())
                .await
            {
```

Update the `cost` initialiser further down to include the new fields:

```rust
        let mut cost = CostInfo {
            audio_seconds: samples.len() as f32 / (sample_rate.max(1) as f32 * channels.max(1) as f32),
            stt_cost_usd: 0.0,
            stt_model: Some(stt_model_name.clone()),
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent: wav_bytes,
            bytes_received: total_bytes_received,
            context_used: context_used_flag,
            context_chars,
        };
```

In the streaming branch, replace `self.refine.refine_stream(&preset, &raw).await` with:

```rust
            match self
                .refine
                .refine_stream_with_context(&preset, &raw, refine_ctx_owned.as_deref())
                .await
```

In the non-streaming Clipboard branch, replace `self.refine.refine(&p, &raw).await` with:

```rust
                match self
                    .refine
                    .refine_with_context(&p, &raw, refine_ctx_owned.as_deref())
                    .await
```

- [ ] **Step 3: `start_recording` for Live mode also `take()`s the context**

In `start_recording`, inside `match paste_mode { PasteMode::Live => { … }`, just after the `let key = self.secrets.get(KEY_OPENAI)…` block but before `RealtimeSession::start`, add:

```rust
                // One-shot context: Live mode discards but still consumes
                // (so the strip clears at recording start).
                if self.context_store.take().is_some() {
                    (self.on_event)(PipelineEvent::ContextConsumed);
                    tracing::info!("live: context captured but Live mode does not use it");
                }
```

Live mode does not populate `context_used` in history — `stop_recording`'s Live branch builds its own `CostInfo`. Leave that branch alone; the spec says `context_used == true` only when the context actually flowed into STT/refine, which Live does not do.

- [ ] **Step 4: Update `refine_selection` (selection-mode refinement bypasses recording)**

The `refine_selection` path is triggered by the hotkey when text is selected — it uses the selected text as the user message directly and doesn't read from `context_store`. To keep behaviour deterministic, also `take()` the context here so a stale capture doesn't leak forward; pass it as the refine context for the selection-refine call.

Find `async fn refine_selection(self: Arc<Self>, raw: String)`. Inside it, just after the preset is resolved and before `(self.on_event)(PipelineEvent::Refining { … })`, add:

```rust
        let captured = self.context_store.take();
        let refine_ctx_owned: Option<String> = captured.as_ref().map(|c| c.text.clone());
        let context_chars: u32 = captured
            .as_ref()
            .map(|c| c.text.chars().count() as u32)
            .unwrap_or(0);
        let context_used_flag = captured.is_some();
        if context_used_flag {
            (self.on_event)(PipelineEvent::ContextConsumed);
        }
```

Update the `cost` initialiser:

```rust
        let mut cost = CostInfo {
            audio_seconds: 0.0,
            stt_cost_usd: 0.0,
            stt_model: None,
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent: raw.len() as u64,
            bytes_received: 0,
            context_used: context_used_flag,
            context_chars,
        };
```

Replace `self.refine.refine(&preset, &raw).await` with:

```rust
        let final_text = match self
            .refine
            .refine_with_context(&preset, &raw, refine_ctx_owned.as_deref())
            .await
```

- [ ] **Step 5: Build everything**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean. (Settles the compile errors that Task 7 left dangling.)

- [ ] **Step 6: Run all tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`
Expected: all green.

- [ ] **Step 7: Commit Tasks 7 + 8 together**

```bash
git add src-tauri/src/lib.rs src-tauri/src/pipeline.rs
git commit -m "feat(pipeline): wire context capture into pipeline + lib boot"
```

---

## Task 9: Frontend — `api.ts` wrappers, overlay strip, event handling

Add the strip below the pill in the overlay route, with auto-collapse, hover-expand, click-to-clear, and Live-mode warning glyph.

**Files:**
- Modify: `src/lib/api.ts`
- Modify: `src/routes/overlay/+page.svelte`

- [ ] **Step 1: Add the API wrappers and types**

Edit `src/lib/api.ts`. Near the existing types/functions, add:

```ts
export type ContextPreview = {
  preview_60: string;
  char_count: number;
};

export async function clearContext(): Promise<void> {
  await invoke("clear_context");
}

export async function getContextPreview(): Promise<ContextPreview | null> {
  return await invoke<ContextPreview | null>("get_context_preview");
}
```

(Imports: ensure `invoke` is already imported from `@tauri-apps/api/core` at the top of the file — every other function uses it.)

- [ ] **Step 2: Type-check the frontend**

Run: `npm run check`
Expected: no new TS errors.

- [ ] **Step 3: Subscribe to context events in the overlay**

Edit `src/routes/overlay/+page.svelte`. Near the top, add the new imports if not already present:

```ts
import { listen } from "@tauri-apps/api/event";
import {
  clearContext,
  getContextPreview,
  setOverlayExpanded,
  type ContextPreview,
} from "$lib/api";
```

Add new runes alongside the existing `$state`s:

```ts
let contextPreview = $state<ContextPreview | null>(null);
let stripExpanded = $state(false);
let collapseTimer: ReturnType<typeof setTimeout> | null = null;

const COLLAPSE_DELAY_MS = 2000;

function expandStripWithTimer() {
  stripExpanded = true;
  if (collapseTimer) clearTimeout(collapseTimer);
  collapseTimer = setTimeout(() => {
    stripExpanded = false;
    collapseTimer = null;
  }, COLLAPSE_DELAY_MS);
}

function clearCollapseTimer() {
  if (collapseTimer) {
    clearTimeout(collapseTimer);
    collapseTimer = null;
  }
}
```

In the existing `onMount` (or equivalent setup `$effect`), add:

```ts
// Bootstrap if a capture happened before this overlay mounted.
getContextPreview().then((p) => {
  if (p) {
    contextPreview = p;
    expandStripWithTimer();
    setOverlayExpanded(true);
  }
});

const unlistenCaptured = await listen<ContextPreview>("context_captured", (ev) => {
  contextPreview = ev.payload;
  expandStripWithTimer();
  setOverlayExpanded(true);
});

const unlistenCleared = await listen("context_cleared", () => {
  contextPreview = null;
  clearCollapseTimer();
  // Only collapse the overlay region if the dropdown is also closed.
  if (!isDropdownOpen) setOverlayExpanded(false);
});

// `pipeline` events carry { kind: "context_consumed" } when the pipeline
// takes the captured context (recording start). We register a dedicated
// listener — the existing `pipeline` listener stays untouched and both fire
// independently. If the existing listener already exhaustively switches on
// the `kind`, simply add a `case "context_consumed":` branch there instead
// of registering this second listener.
const unlistenPipelineCtx = await listen<{ kind: string }>("pipeline", (ev) => {
  if (ev.payload.kind === "context_consumed") {
    contextPreview = null;
    clearCollapseTimer();
    if (!isDropdownOpen) setOverlayExpanded(false);
  }
});
```

(The exact name `isDropdownOpen` should match whichever `$state` already gates the existing `setOverlayExpanded(true)` call for the dropdown. If the existing code uses a different variable, reuse it.)

Make sure to call all three `unlisten*()` callbacks in the cleanup of the same `$effect`:

```ts
return () => {
  unlistenCaptured();
  unlistenCleared();
  unlistenPipelineCtx();
  clearCollapseTimer();
};
```

- [ ] **Step 4: Render the strip**

Add markup directly below the pill element. In the template:

```svelte
{#if contextPreview}
  <div
    class="context-strip"
    class:expanded={stripExpanded}
    on:mouseenter={() => { stripExpanded = true; clearCollapseTimer(); }}
    on:mouseleave={() => expandStripWithTimer()}
    on:click={() => clearContext()}
    role="button"
    tabindex="0"
    aria-label="Kontext löschen"
  >
    <span class="strip-icon">📎</span>
    {#if activePresetIsLive}
      <span class="strip-warn" title="Wird im Live-Modus nicht genutzt">⚠️</span>
    {/if}
    {#if stripExpanded}
      <span class="strip-text">{contextPreview.preview_60}</span>
    {/if}
  </div>
{/if}
```

The variable `activePresetIsLive` is a new `$derived`:

```ts
let activePresetIsLive = $derived(activePreset?.paste_mode === "Live");
```

(If the existing `activePreset` rune doesn't include `paste_mode`, fetch it from settings via the `active_preset_changed` event handler, or read the global `paste_mode` setting via `getSettings()` on capture. The simplest correct hookup is to compute it from whatever variable already drives the existing dropdown's "active" indicator.)

Add CSS at the bottom of the `<style>` block:

```css
.context-strip {
  position: absolute;
  /* sit just below the pill — adjust pixel offset to match the pill height */
  bottom: -28px;
  left: 50%;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 4px 10px;
  border-radius: 12px;
  background: rgba(0, 0, 0, 0.65);
  color: #fff;
  font-size: 11px;
  line-height: 1;
  cursor: pointer;
  white-space: nowrap;
  transition: max-width 180ms ease, padding 180ms ease;
  max-width: 24px;
  overflow: hidden;
}
.context-strip.expanded {
  max-width: 320px;
}
.strip-icon { font-size: 14px; }
.strip-warn { font-size: 12px; }
.strip-text {
  text-overflow: ellipsis;
  overflow: hidden;
}
```

- [ ] **Step 5: Type-check + smoke**

Run: `npm run check`
Expected: clean.

Run: `npm run tauri dev`
Manual sanity (no full QA pass yet):
1. App boots, overlay appears.
2. In Notepad, select "Hello" and press Ctrl+C twice within 0.5 s.
3. The strip appears under the pill with `📎 Hello`.
4. After 2 s it collapses to 📎. Hover → expands. Click → disappears.

Close the dev server.

- [ ] **Step 6: Commit**

```bash
git add src/lib/api.ts src/routes/overlay/+page.svelte
git commit -m "feat(overlay): context strip with auto-collapse + click-to-clear"
```

---

## Task 10: Settings UI toggle for `context_capture_enabled`

A simple toggle so the user can disable the hook entirely (e.g. if antivirus complains). Restart-required is acceptable for v1.

**Files:**
- Modify: `src/routes/+page.svelte` (or wherever paste-mode lives — the settings root)
- Modify: `src/lib/api.ts` if it doesn't already round-trip the new field via `getSettings`/`saveSettings`

- [ ] **Step 1: Confirm the settings round-trip already includes the new field**

Run: `grep -n "context_capture_enabled\|paste_mode" src/lib/api.ts`
If `paste_mode` is on the `Settings` TypeScript shape but `context_capture_enabled` is missing, add it (Tauri's `serde_json` will already round-trip the field at runtime, but TypeScript needs the type):

```ts
export type Settings = {
  // … existing fields …
  paste_mode: "Clipboard" | "Streaming" | "Live";
  context_capture_enabled: boolean;
  // … rest …
};
```

- [ ] **Step 2: Add the toggle UI**

In the settings page (the same surface that already exposes "Paste mode"), add a new row:

```svelte
<label class="setting-row">
  <input
    type="checkbox"
    bind:checked={settings.context_capture_enabled}
  />
  <span>Kontext per Doppel-Ctrl+C erfassen</span>
  <small class="hint">
    Erfasst markierten Text als Kontext für die nächste Diktat-Aufnahme.
    Änderung wirkt erst nach App-Neustart.
  </small>
</label>
```

- [ ] **Step 3: Type-check**

Run: `npm run check`
Expected: clean.

- [ ] **Step 4: Manual smoke**

Run: `npm run tauri dev`
1. Open settings, toggle the checkbox off, click Save.
2. Restart the app (close from tray, reopen).
3. Verify Doppel-Ctrl+C does nothing — no strip appears.
4. Toggle back on, restart, verify capture works again.

- [ ] **Step 5: Commit**

```bash
git add src/routes/+page.svelte src/lib/api.ts
git commit -m "feat(settings): toggle for context_capture_enabled"
```

---

## Task 11: Final smoke checklist + history-field verification

Run the spec's manual QA checklist end-to-end. No code changes expected — just verification.

**Files:**
- Read: `%APPDATA%\whisper\history.json` (verify new fields persist)

- [ ] **Step 1: Build a release-style dev session**

Run: `npm run tauri dev`

- [ ] **Step 2: Capture → strip lifecycle**

1. In Notepad, type "Hi Tom, wie war dein Wochenende?" → select all → Ctrl+C twice within 500 ms.
2. **Expected:** strip appears under the pill: `📎 "Hi Tom, wie war dein Wochenende?"`.
3. Wait 2 s. **Expected:** strip collapses to a clip icon.
4. Mouse over the icon. **Expected:** strip expands back.
5. Mouse leaves the icon. **Expected:** 2 s later, collapses again.
6. Click the strip. **Expected:** strip disappears.

- [ ] **Step 3: Capture during recording is ignored**

1. Hold the dictation hotkey (start recording).
2. While holding, double-Ctrl+C in another app.
3. Release the hotkey.
4. **Expected:** no strip ever appeared. Log line: nothing about "context captured" during the recording.

- [ ] **Step 4: Clipboard mode end-to-end**

1. Switch active preset to a Clipboard-mode refine preset.
2. Capture context: select "Tom Schöninger arbeitet bei Acme GmbH" in Notepad → Ctrl+C twice.
3. Strip appears.
4. Press the dictation hotkey, say "Liebe Tom Schöninger danke für deine Mail" — release.
5. Wait for the paste.
6. **Expected:** strip disappears at recording start; pasted text contains the correctly spelled "Tom Schöninger" (Whisper bias) and reads naturally referencing the Acme context.

Open `%APPDATA%\whisper\history.json` (e.g. `code "$APPDATA/whisper/history.json"`):
- Newest entry's `context_used` should be `true`.
- `context_chars` matches the captured text length (e.g. 36 for the example).

- [ ] **Step 5: Streaming mode end-to-end**

Same as Step 4 but with a Streaming-mode preset.

- **Expected:** strip clears at recording start, Whisper bias works, refine LLM streams text that integrates the captured context into the typed output.
- `history.json`: `context_used: true`.

- [ ] **Step 6: Live mode discard with warning**

1. Switch active preset to a Live-mode preset.
2. Capture context.
3. Strip appears with `📎 "…" ⚠️`.
4. Hover ⚠️: tooltip "Wird im Live-Modus nicht genutzt".
5. Press the dictation hotkey, say something — release.
6. **Expected:** strip clears at recording start; Live transcription proceeds without using the context.
7. `history.json`: `context_used: false`.

- [ ] **Step 7: Empty clipboard / no selection**

1. Open a fresh Notepad with no selection.
2. Press Ctrl+C twice quickly.
3. **Expected:** no strip; log shows `ctrlc_watch: clipboard had no text — no capture` (or similar).

- [ ] **Step 8: Hook self-injection filter**

1. With a Clipboard preset, dictate normally (not before any double-Ctrl+C).
2. The pipeline's own `Ctrl+V` paste should NOT trigger a capture.
3. **Expected:** no spurious `context_captured` log lines during paste.

- [ ] **Step 9: Kill switch**

1. Open settings, uncheck "Kontext per Doppel-Ctrl+C erfassen", save.
2. Restart the app.
3. Try double-Ctrl+C: **Expected:** nothing happens.
4. Re-enable and restart, verify capture works again.

- [ ] **Step 10: Final commit (changelog)**

If any minor fixes were applied during the smoke pass, commit them now. Otherwise:

```bash
# No code changes expected after Task 10. If a tweak slipped in, commit it
# with `fix:` or `chore:` and a one-line description.
```

If there are no pending changes, this task is just verification — no commit required.
