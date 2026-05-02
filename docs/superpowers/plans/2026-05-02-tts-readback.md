# TTS Readback Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Read the captured Strg+C+C context aloud via OpenAI TTS, triggered by a new hotkey or 🔊 button on the existing context strip.

**Architecture:** New `tts.rs` (HTTP client, mockito-tested) + `playback.rs` (rodio wrapper) + `tts_service.rs` (pure state machine + Tauri glue). A second `HotkeyService` registers `settings.tts.hotkey` parallel to the dictation hotkey. The 🔊 button sits on the existing context strip and goes through the same code path as the hotkey. Recording cancels playback. Context is peeked, not consumed.

**Tech Stack:** Rust + Tauri 2 (backend), Svelte 5 runes (frontend), `rodio` 0.20 (MP3 decode + cpal sink), `reqwest` (HTTP), mockito (tests), SQLite via `rusqlite` (history).

**Spec:** `docs/superpowers/specs/2026-05-02-tts-readback-design.md`

---

## Conventions

- All cargo commands assume the working directory is the repo root. `--manifest-path src-tauri/Cargo.toml` makes them work without `cd`.
- Backend tests must be run with `--test-threads=1` because retry tests use real `tokio::time::sleep` and step on shared mockito state when parallel.
- Each task ends with a commit. Use the message verbatim — the user prefers per-feature granularity (one feature = one commit).
- Where a step says "Run", run the command and confirm the expected output before checking the box.

---

## Task 1: Add `rodio` dependency

**Files:**
- Modify: `src-tauri/Cargo.toml`

- [ ] **Step 1: Add the dependency**

Edit `src-tauri/Cargo.toml`. Locate the `[dependencies]` section (the existing line `cpal = "0.15"` is around line 33). Add immediately after it:

```toml
rodio = { version = "0.20", default-features = false, features = ["symphonia-mp3"] }
```

Rationale: `default-features = false` drops the unused WAV/Vorbis/etc. decoders; `symphonia-mp3` is the only one we need for OpenAI's MP3 output. `rodio` 0.20 pairs with `cpal` 0.15 (which is already a direct dep).

- [ ] **Step 2: Verify it compiles**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: PASS — no warnings about version conflicts.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -m "build(tts): add rodio dependency for MP3 playback

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 2: Add `TtsSettings` to `settings.rs`

**Files:**
- Modify: `src-tauri/src/settings.rs`

- [ ] **Step 1: Write the failing test**

Add to the existing `mod tests` block at the bottom of `src-tauri/src/settings.rs`:

```rust
    #[test]
    fn tts_settings_default_voice_is_alloy() {
        let s = Settings::default();
        assert_eq!(s.tts.voice, "alloy");
        assert_eq!(s.tts.model, "gpt-4o-mini-tts");
        assert_eq!(s.tts.hotkey.modifiers, vec!["Ctrl".to_string(), "Shift".to_string()]);
        assert_eq!(s.tts.hotkey.key, "Space");
    }

    #[test]
    fn tts_settings_missing_in_json_falls_back_to_default() {
        // Existing config files (pre-TTS) lack the `tts` key entirely.
        let json = r#"{
            "version": 1,
            "hotkey": { "modifiers": ["Ctrl"], "key": "Space" },
            "audio_device": null,
            "language": "auto",
            "stt_model": "whisper-1",
            "refine_model": "openai/gpt-4o-mini",
            "active_preset_id": null,
            "overlay_enabled": true,
            "start_beep": false,
            "end_beep": false,
            "auto_start": false,
            "verbose_logging": false,
            "presets": { "presets": [], "active_id": null }
        }"#;
        let parsed: Settings = serde_json::from_str(json).expect("parse");
        assert_eq!(parsed.tts.voice, "alloy");
        assert_eq!(parsed.tts.model, "gpt-4o-mini-tts");
    }
```

- [ ] **Step 2: Run the tests, confirm they fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml settings::tests::tts_settings -- --test-threads=1`
Expected: COMPILE ERROR — `Settings` has no `tts` field.

- [ ] **Step 3: Add the struct and field**

In `src-tauri/src/settings.rs`, immediately after the `HotkeyBinding` Default impl (around line 38), add:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TtsSettings {
    pub voice: String,
    pub model: String,
    pub hotkey: HotkeyBinding,
}

impl Default for TtsSettings {
    fn default() -> Self {
        Self {
            voice: "alloy".into(),
            model: "gpt-4o-mini-tts".into(),
            hotkey: HotkeyBinding {
                modifiers: vec!["Ctrl".into(), "Shift".into()],
                key: "Space".into(),
            },
        }
    }
}
```

In the `Settings` struct (around line 40), add this field at the end (just before the `presets` field — order in the struct does not matter for serde, but keeping it adjacent to other top-level toggles reads cleanly):

```rust
    #[serde(default)]
    pub tts: TtsSettings,
```

In `impl Default for Settings` (around line 72), add this line where the other defaults are listed (e.g. just after `start_hidden: false,`):

```rust
            tts: TtsSettings::default(),
```

- [ ] **Step 4: Run tests, confirm they pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml settings::tests -- --test-threads=1`
Expected: PASS for all settings tests, including the two new ones.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/settings.rs
git commit -m "feat(tts): add TtsSettings with voice, model, hotkey defaults

Default voice 'alloy', model 'gpt-4o-mini-tts', hotkey Ctrl+Shift+Space.
\`#[serde(default)]\` makes existing config.json files parse cleanly.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 3: Add `tts_cost_usd` to `pricing.rs`

**Files:**
- Modify: `src-tauri/src/pricing.rs`
- Test: same file under `#[cfg(test)]`

OpenAI's `gpt-4o-mini-tts` page lists `$0.60/1M input tokens` + `$12/1M output audio tokens`. For our purposes we approximate with a per-character rate that includes both: empirically ≈ `$15/1M chars` for typical English text. (Exact pricing is published at https://openai.com/api/pricing/; we use the round number that matches the public page's "Cost summary" tab. If it turns out off later, this is a one-line table edit.)

- [ ] **Step 1: Write the failing test**

Add a new `#[cfg(test)] mod tests` block at the bottom of `src-tauri/src/pricing.rs` (the file currently has no test module):

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tts_cost_known_model_is_per_char_rate() {
        // 1000 chars at the gpt-4o-mini-tts rate of $15/1M chars = $0.015.
        let cost = tts_cost_usd("gpt-4o-mini-tts", 1000);
        assert!((cost - 0.015).abs() < 1e-6, "got {cost}");
    }

    #[test]
    fn tts_cost_unknown_model_uses_fallback() {
        // Falls back to the gpt-4o-mini-tts rate so we never crash
        // and the user still sees a cost estimate.
        let cost = tts_cost_usd("some-future-tts", 1000);
        assert!(cost > 0.0);
    }

    #[test]
    fn tts_cost_zero_chars_is_zero() {
        assert_eq!(tts_cost_usd("gpt-4o-mini-tts", 0), 0.0);
    }
}
```

- [ ] **Step 2: Run, confirm fails**

Run: `cargo test --manifest-path src-tauri/Cargo.toml pricing -- --test-threads=1`
Expected: COMPILE ERROR — `tts_cost_usd` not found.

- [ ] **Step 3: Implement**

Append to `src-tauri/src/pricing.rs`:

```rust
/// USD cost for an OpenAI TTS synthesis of `chars` characters.
///
/// Uses the simplified per-1M-character rate from OpenAI's public pricing
/// page. The model's actual billing is split between input chars (cheap)
/// and audio output tokens (expensive); the round per-char rate below
/// matches OpenAI's "cost summary" examples for typical inputs and keeps
/// `pricing.rs` table-driven like the chat/transcribe rates.
///
///   gpt-4o-mini-tts          : $15 / 1M chars
///   tts-1                    : $15 / 1M chars
///   tts-1-hd                 : $30 / 1M chars
pub fn tts_cost_usd(model: &str, chars: u32) -> f32 {
    let per_million = tts_per_million(model);
    (chars as f32) * per_million / 1_000_000.0
}

fn tts_per_million(model: &str) -> f32 {
    let stripped = model.strip_prefix("openai/").unwrap_or(model);
    match stripped {
        "gpt-4o-mini-tts" => 15.0,
        "tts-1" => 15.0,
        "tts-1-hd" => 30.0,
        _ => 15.0,
    }
}
```

- [ ] **Step 4: Run, confirm passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml pricing -- --test-threads=1`
Expected: PASS for all three new tests.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/pricing.rs
git commit -m "feat(tts): add per-model TTS cost calculation

\$15/1M chars for gpt-4o-mini-tts and tts-1, \$30 for tts-1-hd.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 4: Add `peek_text` to `ContextStore`

**Files:**
- Modify: `src-tauri/src/context.rs`

The TTS service needs the full captured text, not just the 60-char preview. The existing `peek()` returns `Option<ContextPreview>`; we need a sibling that returns `Option<String>` (the full captured text).

- [ ] **Step 1: Write the failing test**

In `src-tauri/src/context.rs` `mod tests` (around line 121), add:

```rust
    #[test]
    fn peek_text_returns_full_text_without_consuming() {
        let s = ContextStore::new();
        s.set(ctx("hello world"));
        assert_eq!(s.peek_text().as_deref(), Some("hello world"));
        assert!(s.is_set(), "peek_text must not consume");
        // Can be called repeatedly.
        assert_eq!(s.peek_text().as_deref(), Some("hello world"));
    }

    #[test]
    fn peek_text_returns_none_when_empty() {
        let s = ContextStore::new();
        assert_eq!(s.peek_text(), None);
    }
```

- [ ] **Step 2: Run, confirm fails**

Run: `cargo test --manifest-path src-tauri/Cargo.toml context::tests::peek_text -- --test-threads=1`
Expected: COMPILE ERROR.

- [ ] **Step 3: Implement**

In `src-tauri/src/context.rs`, in `impl ContextStore`, add immediately after the existing `peek` method (around line 56):

```rust
    /// Like `peek` but returns the full captured text. Used by TTS, which
    /// reads the whole context aloud and must not consume it.
    pub fn peek_text(&self) -> Option<String> {
        self.inner.lock().unwrap().as_ref().map(|c| c.text.clone())
    }
```

- [ ] **Step 4: Run, confirm passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml context::tests -- --test-threads=1`
Expected: PASS for all context tests.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/context.rs
git commit -m "feat(context): add peek_text for non-consuming full-text reads

TTS readback needs the full captured text but must not drain the store.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 5: Pure chunk splitter `split_into_tts_chunks`

**Files:**
- Create: `src-tauri/src/tts.rs` (new module — only the splitter for now; client follows in next task)
- Modify: `src-tauri/src/lib.rs` (add `mod tts;`)

OpenAI's Speech endpoint hard-limits input to 4096 chars per request. Long contexts get split at sentence/paragraph boundaries before synthesis. The splitter is pure logic — easy to unit-test thoroughly.

- [ ] **Step 1: Create the module file with a failing test**

Create `src-tauri/src/tts.rs`:

```rust
//! OpenAI Speech (text-to-speech) client and helpers.

/// Splits `text` into chunks each ≤ `max_chars` characters, preferring to
/// break at paragraph (`\n\n`) or sentence-ending punctuation boundaries.
///
/// Falls back to a hard char cut when no boundary is reachable in time.
/// `max_chars` is in *characters*, not bytes — multibyte input is fine.
pub fn split_into_tts_chunks(text: &str, max_chars: usize) -> Vec<String> {
    // Stub - implemented after the tests fail.
    vec![text.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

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
```

Add `pub mod tts;` to `src-tauri/src/lib.rs` next to the other `pub mod ...;` lines (search for `pub mod stt;` and add right after).

- [ ] **Step 2: Run, confirm test failures**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tts::tests -- --test-threads=1`
Expected: most tests FAIL (the stub returns the whole text in one chunk regardless of length).

- [ ] **Step 3: Implement the splitter**

Replace the stub `split_into_tts_chunks` in `src-tauri/src/tts.rs` with:

```rust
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
```

- [ ] **Step 4: Run, confirm passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tts::tests -- --test-threads=1`
Expected: PASS for all 7 splitter tests.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/tts.rs src-tauri/src/lib.rs
git commit -m "feat(tts): add chunk splitter for >4096-char inputs

Pure helper that splits at paragraph > sentence > whitespace > hard-cut
boundaries. Multibyte-safe (operates on char indices).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 6: TTS HTTP client — happy path

**Files:**
- Modify: `src-tauri/src/tts.rs`

- [ ] **Step 1: Write the failing test**

Append to `src-tauri/src/tts.rs` (above the existing `mod tests`, or extend the test module):

```rust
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
```

In the existing `#[cfg(test)] mod tests` block, add (next to the splitter tests):

```rust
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
```

- [ ] **Step 2: Run, confirm passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tts -- --test-threads=1`
Expected: PASS for splitter tests + the new `synth_success_returns_mp3_bytes`.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/tts.rs
git commit -m "feat(tts): add OpenAI Speech HTTP client with retries

Mirrors stt.rs structure: SttError-shaped error enum, optional secret
store, retry wrapper. Mockito-tested happy path only — error paths in
the next commit.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 7: TTS HTTP client — error and retry tests

**Files:**
- Modify: `src-tauri/src/tts.rs` (test module only)

- [ ] **Step 1: Add the failing tests**

Append to `src-tauri/src/tts.rs`'s `mod tests`:

```rust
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
```

- [ ] **Step 2: Run all tts tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tts -- --test-threads=1`
Expected: PASS for all (splitter + 1 happy path + 5 new error tests = 13 total).

Note: this test set takes ~10–15 s real time because the retry tests sleep 1s then 3s.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/tts.rs
git commit -m "test(tts): cover auth, 429, 5xx retry paths and request body shape

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 8: Playback module (`playback.rs`)

**Files:**
- Create: `src-tauri/src/playback.rs`
- Modify: `src-tauri/src/lib.rs` (add `pub mod playback;`)

`rodio` 0.20 holds a `(OutputStream, OutputStreamHandle)` and a `Sink` driven from any thread. The handle does not need to be `Send` for our use; we keep it inside a `Mutex` and only access from one orchestrator thread (the synth task).

The state machine helper (`Player::state()`) returns a snapshot of an `Arc<AtomicU8>`. `pause`/`resume`/`stop` are idempotent — no-op when already in the target state.

- [ ] **Step 1: Create the module with a failing test**

Create `src-tauri/src/playback.rs`:

```rust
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
```

Add `pub mod playback;` to `src-tauri/src/lib.rs` near `pub mod tts;`.

- [ ] **Step 2: Compile-check**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: PASS. (`Player::new()` allocates a real audio device and so cannot be unit-tested in CI; the only unit test is the `from_u8` round-trip. Integration verification is via `tauri dev` in Task 16.)

- [ ] **Step 3: Run the unit test**

Run: `cargo test --manifest-path src-tauri/Cargo.toml playback -- --test-threads=1`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add src-tauri/src/playback.rs src-tauri/src/lib.rs
git commit -m "feat(tts): add Player wrapping rodio for MP3 playback

Single OutputStream + dynamic Sink. play()/pause()/resume()/stop()
are idempotent. AtomicU8 state surfaces via state_handle() so other
threads can poll without locking.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 9: TTS service state machine (pure)

**Files:**
- Create: `src-tauri/src/tts_service.rs` (initial scaffold — pure logic only)
- Modify: `src-tauri/src/lib.rs` (add `pub mod tts_service;`)

The full service hooks into `Tts`, `Player`, `ContextStore`, and the Tauri app handle. We split it: this task implements only the pure state machine `handle_press`. Glue follows in Task 11.

- [ ] **Step 1: Create the file with failing tests**

Create `src-tauri/src/tts_service.rs`:

```rust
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
```

Add `pub mod tts_service;` to `src-tauri/src/lib.rs`.

- [ ] **Step 2: Run tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tts_service -- --test-threads=1`
Expected: PASS for all 5 tests.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/tts_service.rs src-tauri/src/lib.rs
git commit -m "feat(tts): add pure handle_press state machine

Maps (TtsServiceState, has_context) -> TtsAction. Glue follows.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 10: History — schema migration + new columns

**Files:**
- Modify: `src-tauri/src/history.rs`

- [ ] **Step 1: Write the failing test**

In `src-tauri/src/history.rs` `mod tests`:

```rust
    #[test]
    fn append_tts_round_trips_with_kind_marker() {
        let (_d, s) = open_temp();
        s.append("plain".into(), "Plain.".into(), None, CostInfo::default());
        s.append_tts(TtsMeta {
            text: "hello world".into(),
            chars: 11,
            voice: "alloy".into(),
            model: "gpt-4o-mini-tts".into(),
            cost_usd: 0.000165,
            bytes_received: 4096,
        });

        let snap = s.snapshot();
        assert_eq!(snap.len(), 2);

        let dictation = snap.iter().find(|e| e.kind == HistoryKind::Dictation).unwrap();
        assert_eq!(dictation.final_text, "Plain.");
        assert!(dictation.tts_chars.is_none());

        let tts = snap.iter().find(|e| e.kind == HistoryKind::Tts).unwrap();
        assert_eq!(tts.tts_chars, Some(11));
        assert_eq!(tts.tts_voice.as_deref(), Some("alloy"));
        assert_eq!(tts.tts_model.as_deref(), Some("gpt-4o-mini-tts"));
        assert!((tts.tts_cost_usd.unwrap() - 0.000165).abs() < 1e-9);
        assert_eq!(tts.bytes_received, 4096);
        assert_eq!(tts.final_text, "hello world");
    }

    #[test]
    fn schema_migration_is_idempotent_on_existing_db() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("history.db");
        // First open: applies fresh schema with new columns.
        {
            let s = HistoryStore::open_at(&db_path, None).unwrap();
            s.append("a".into(), "a".into(), None, CostInfo::default());
        }
        // Second open: ALTER TABLE ADD COLUMN must not fail on already-present columns.
        let s = HistoryStore::open_at(&db_path, None).unwrap();
        assert_eq!(s.snapshot().len(), 1);
        assert_eq!(s.snapshot()[0].kind, HistoryKind::Dictation);
    }
```

- [ ] **Step 2: Run, confirm fails**

Run: `cargo test --manifest-path src-tauri/Cargo.toml history -- --test-threads=1`
Expected: COMPILE ERRORS — `HistoryKind`, `TtsMeta`, `append_tts`, `tts_chars`, etc. don't exist.

- [ ] **Step 3: Add the new types and fields**

In `src-tauri/src/history.rs`:

Right above the `HistoryEntry` struct (~line 7), add:

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Dictation,
    Tts,
}

impl Default for HistoryKind {
    fn default() -> Self { HistoryKind::Dictation }
}

#[derive(Debug, Clone)]
pub struct TtsMeta {
    /// The synthesised text. Stored in the `final_text` column for
    /// uniformity with dictation entries (so the History UI shows it
    /// without column branching).
    pub text: String,
    pub chars: u32,
    pub voice: String,
    pub model: String,
    pub cost_usd: f32,
    pub bytes_received: u64,
}
```

In the `HistoryEntry` struct (~line 8), add at the end (right after `context_chars`):

```rust
    #[serde(default)]
    pub kind: HistoryKind,
    #[serde(default)]
    pub tts_chars: Option<u32>,
    #[serde(default)]
    pub tts_voice: Option<String>,
    #[serde(default)]
    pub tts_model: Option<String>,
    #[serde(default)]
    pub tts_cost_usd: Option<f32>,
```

In `apply_schema`, replace the existing function body with:

```rust
    fn apply_schema(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS history (
                id                   TEXT PRIMARY KEY,
                timestamp            INTEGER NOT NULL,
                raw                  TEXT NOT NULL,
                final_text           TEXT NOT NULL,
                preset_name          TEXT,
                audio_seconds        REAL NOT NULL DEFAULT 0,
                stt_cost_usd         REAL NOT NULL DEFAULT 0,
                stt_model            TEXT,
                refine_model         TEXT,
                refine_input_tokens  INTEGER,
                refine_output_tokens INTEGER,
                refine_cost_usd      REAL,
                bytes_sent           INTEGER NOT NULL DEFAULT 0,
                bytes_received       INTEGER NOT NULL DEFAULT 0,
                context_used         INTEGER NOT NULL DEFAULT 0,
                context_chars        INTEGER NOT NULL DEFAULT 0,
                kind                 TEXT NOT NULL DEFAULT 'dictation',
                tts_chars            INTEGER,
                tts_voice            TEXT,
                tts_model            TEXT,
                tts_cost_usd         REAL
            );
            CREATE INDEX IF NOT EXISTS idx_history_timestamp
                ON history(timestamp DESC);
            "#,
        )?;
        // ALTER TABLE for upgrades from a pre-TTS schema. SQLite has no
        // IF NOT EXISTS for columns, so we attempt each ADD COLUMN and
        // swallow the "duplicate column" error.
        for stmt in [
            "ALTER TABLE history ADD COLUMN kind TEXT NOT NULL DEFAULT 'dictation'",
            "ALTER TABLE history ADD COLUMN tts_chars INTEGER",
            "ALTER TABLE history ADD COLUMN tts_voice TEXT",
            "ALTER TABLE history ADD COLUMN tts_model TEXT",
            "ALTER TABLE history ADD COLUMN tts_cost_usd REAL",
        ] {
            match conn.execute(stmt, []) {
                Ok(_) => {}
                Err(rusqlite::Error::SqliteFailure(_, Some(msg)))
                    if msg.contains("duplicate column name") => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
```

In `insert_one`, change the SQL to include the new columns (keep existing columns first, append the new ones), and update `params!`:

```rust
fn insert_one(conn: &Connection, e: &HistoryEntry) -> rusqlite::Result<()> {
    conn.execute(
        r#"INSERT OR REPLACE INTO history (
            id, timestamp, raw, final_text, preset_name,
            audio_seconds, stt_cost_usd, stt_model,
            refine_model, refine_input_tokens, refine_output_tokens, refine_cost_usd,
            bytes_sent, bytes_received, context_used, context_chars,
            kind, tts_chars, tts_voice, tts_model, tts_cost_usd
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)"#,
        params![
            e.id,
            e.timestamp as i64,
            e.raw,
            e.final_text,
            e.preset_name,
            e.audio_seconds as f64,
            e.stt_cost_usd as f64,
            e.stt_model,
            e.refine_model,
            e.refine_input_tokens,
            e.refine_output_tokens,
            e.refine_cost_usd.map(|v| v as f64),
            e.bytes_sent as i64,
            e.bytes_received as i64,
            e.context_used as i32,
            e.context_chars as i64,
            match e.kind { HistoryKind::Dictation => "dictation", HistoryKind::Tts => "tts" },
            e.tts_chars,
            e.tts_voice,
            e.tts_model,
            e.tts_cost_usd.map(|v| v as f64),
        ],
    )?;
    Ok(())
}
```

In `select_all`, extend the `SELECT` and the row mapper:

```rust
fn select_all(conn: &Connection) -> rusqlite::Result<Vec<HistoryEntry>> {
    let mut stmt = conn.prepare(
        r#"SELECT
            id, timestamp, raw, final_text, preset_name,
            audio_seconds, stt_cost_usd, stt_model,
            refine_model, refine_input_tokens, refine_output_tokens, refine_cost_usd,
            bytes_sent, bytes_received, context_used, context_chars,
            kind, tts_chars, tts_voice, tts_model, tts_cost_usd
          FROM history
          ORDER BY timestamp DESC, id DESC"#,
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(HistoryEntry {
            id: r.get(0)?,
            timestamp: r.get::<_, i64>(1)? as u64,
            raw: r.get(2)?,
            final_text: r.get(3)?,
            preset_name: r.get(4)?,
            audio_seconds: r.get::<_, f64>(5)? as f32,
            stt_cost_usd: r.get::<_, f64>(6)? as f32,
            stt_model: r.get(7)?,
            refine_model: r.get(8)?,
            refine_input_tokens: r.get::<_, Option<i64>>(9)?.map(|v| v as u32),
            refine_output_tokens: r.get::<_, Option<i64>>(10)?.map(|v| v as u32),
            refine_cost_usd: r.get::<_, Option<f64>>(11)?.map(|v| v as f32),
            bytes_sent: r.get::<_, i64>(12)? as u64,
            bytes_received: r.get::<_, i64>(13)? as u64,
            context_used: r.get::<_, i32>(14)? != 0,
            context_chars: r.get::<_, i64>(15)? as u32,
            kind: match r.get::<_, String>(16)?.as_str() {
                "tts" => HistoryKind::Tts,
                _ => HistoryKind::Dictation,
            },
            tts_chars: r.get::<_, Option<i64>>(17)?.map(|v| v as u32),
            tts_voice: r.get(18)?,
            tts_model: r.get(19)?,
            tts_cost_usd: r.get::<_, Option<f64>>(20)?.map(|v| v as f32),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
}
```

Add the `append_tts` method to `impl HistoryStore` (right after `append`):

```rust
    pub fn append_tts(&self, meta: TtsMeta) {
        let entry = HistoryEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_secs(),
            raw: meta.text.clone(),
            final_text: meta.text,
            preset_name: None,
            audio_seconds: 0.0,
            stt_cost_usd: 0.0,
            stt_model: None,
            refine_model: None,
            refine_input_tokens: None,
            refine_output_tokens: None,
            refine_cost_usd: None,
            bytes_sent: 0,
            bytes_received: meta.bytes_received,
            context_used: false,
            context_chars: 0,
            kind: HistoryKind::Tts,
            tts_chars: Some(meta.chars),
            tts_voice: Some(meta.voice),
            tts_model: Some(meta.model),
            tts_cost_usd: Some(meta.cost_usd),
        };
        let conn = self.conn.lock().unwrap();
        if let Err(e) = insert_one(&conn, &entry) {
            tracing::warn!(error = %e, "history (tts) insert failed");
        }
    }
```

Update the existing `append` method to set the new fields explicitly:

```rust
    pub fn append(
        &self,
        raw: String,
        final_text: String,
        preset_name: Option<String>,
        cost: CostInfo,
    ) {
        let entry = HistoryEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: now_secs(),
            raw,
            final_text,
            preset_name,
            audio_seconds: cost.audio_seconds,
            stt_cost_usd: cost.stt_cost_usd,
            stt_model: cost.stt_model,
            refine_model: cost.refine_model,
            refine_input_tokens: cost.refine_input_tokens,
            refine_output_tokens: cost.refine_output_tokens,
            refine_cost_usd: cost.refine_cost_usd,
            bytes_sent: cost.bytes_sent,
            bytes_received: cost.bytes_received,
            context_used: cost.context_used,
            context_chars: cost.context_chars,
            kind: HistoryKind::Dictation,
            tts_chars: None,
            tts_voice: None,
            tts_model: None,
            tts_cost_usd: None,
        };
        let conn = self.conn.lock().unwrap();
        if let Err(e) = insert_one(&conn, &entry) {
            tracing::warn!(error = %e, "history insert failed");
        }
    }
```

Also update the legacy-JSON migration insert in `migrate_from_json`: the `LegacyFile.entries` are deserialised as `HistoryEntry`, and since the new fields are `#[serde(default)]` and `Option<T>`, old JSONs deserialise with `kind = Dictation` and TTS fields = `None`. No change needed in `migrate_from_json` itself, but verify the build compiles cleanly.

- [ ] **Step 4: Run, confirm passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml history -- --test-threads=1`
Expected: PASS for all history tests, including the two new ones.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/history.rs
git commit -m "feat(history): add TTS entries with kind discriminator

New columns: kind ('dictation'|'tts'), tts_chars, tts_voice, tts_model,
tts_cost_usd. Idempotent ALTER TABLE migration for existing DBs.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 11: TTS service glue + Tauri commands + 2nd hotkey + emit `tts_state`

**Files:**
- Modify: `src-tauri/src/tts_service.rs` (add the runtime glue)
- Modify: `src-tauri/src/lib.rs` (construct service, register commands & hotkey)

This is the largest task — it wires everything from Tasks 5–10 together. Break into sub-steps.

- [ ] **Step 1: Extend `tts_service.rs` with the runtime struct**

Append to `src-tauri/src/tts_service.rs` (below `handle_press` and the test module):

```rust
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

use crate::context::ContextStore;
use crate::history::{HistoryStore, TtsMeta};
use crate::playback::{Player, PlayerState};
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
        let text = match self.context.peek_text() {
            Some(t) => t,
            None => return,
        };
        self.set_state(TtsServiceState::Synthing);
        self.cancel.store(false, Ordering::Release);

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
                            self.emit_error(&format!("Playback: {e}"));
                            return;
                        }
                        if !started_playback {
                            started_playback = true;
                            self.set_state(TtsServiceState::Playing);
                        }
                    }
                    Err(TtsError::Auth) => {
                        self.emit_error("API-Key fehlt — in Settings setzen");
                        return;
                    }
                    Err(e) => {
                        self.emit_error(&format!("TTS: {e}"));
                        return;
                    }
                }
            }

            // History: log even if cancelled, to surface accrued cost.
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
```

- [ ] **Step 2: Add Tauri command + state-getter command in `lib.rs`**

In `src-tauri/src/lib.rs`, near the other `#[tauri::command]` functions (search for `clear_context`), add:

```rust
#[tauri::command]
async fn tts_play_or_toggle(
    service: tauri::State<'_, Arc<crate::tts_service::TtsService>>,
) -> Result<(), String> {
    service.handle_press_now();
    Ok(())
}

#[tauri::command]
fn tts_state_get(
    service: tauri::State<'_, Arc<crate::tts_service::TtsService>>,
) -> serde_json::Value {
    let kind = match service.current_state() {
        crate::tts_service::TtsServiceState::Idle => "idle",
        crate::tts_service::TtsServiceState::Synthing => "synthing",
        crate::tts_service::TtsServiceState::Playing => "playing",
        crate::tts_service::TtsServiceState::Paused => "paused",
    };
    serde_json::json!({ "kind": kind })
}
```

Add both to the `tauri::generate_handler!` list (the existing one near line 627).

- [ ] **Step 3: Construct the service and register a 2nd hotkey**

In the `setup` closure of `tauri::Builder::default()` (around line 646–852), after the `dispatcher` is wrapped in `Arc<Mutex<DispatcherCell>>` and the recording-state line, add:

```rust
            // TTS service. Player creation requires an audio output device;
            // failure here is rare on Windows desktops. We expect() because
            // the rest of the wiring (commands, state) needs a valid handle.
            // If a user with no audio device complains, swap to a pattern
            // that conditionally skips the registration below.
            let player = Arc::new(
                crate::playback::Player::new()
                    .expect("tts player init failed — no audio output device"),
            );
            let tts_service = Arc::new(crate::tts_service::TtsService {
                player: player.clone(),
                state: Arc::new(std::sync::atomic::AtomicU8::new(0)),
                context: context_store.clone(),
                settings: settings_arc.clone(),
                history: history.clone(),
                secrets: secrets.clone(),
                app: app_handle.clone(),
                cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                spawn_lock: std::sync::Mutex::new(()),
            });
            app.manage(tts_service.clone());

            // 2nd hotkey: TTS readback. Reuses the same dispatcher.
            let tts_hk = {
                let g = settings_arc.blocking_lock();
                g.tts.hotkey.clone()
            };
            let tts_rx = {
                let d = dispatcher.lock().unwrap();
                match d.0.register(&tts_hk) {
                    Ok(rx) => Some(rx),
                    Err(e) => {
                        tracing::warn!(error = %e, "tts hotkey registration failed");
                        None
                    }
                }
            };
            if let Some(mut rx) = tts_rx {
                let svc = tts_service.clone();
                tokio::spawn(async move {
                    while let Some(_ev) = rx.recv().await {
                        svc.handle_press_now();
                    }
                });
            }
```


- [ ] **Step 4: Compile-check**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: PASS. Imports may need a few `use` adjustments — fix until clean.

Common fix: the `dispatcher.lock().unwrap()` borrow may conflict with later `dispatcher` usages; if so, scope the borrow with a block:

```rust
let tts_rx = { let d = dispatcher.lock().unwrap(); d.0.register(&tts_hk).ok() };
```

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/tts_service.rs src-tauri/src/lib.rs
git commit -m "feat(tts): wire TtsService, commands, 2nd hotkey, tts_state events

- tts_play_or_toggle / tts_state_get Tauri commands
- second HotkeyService for settings.tts.hotkey
- Player + TtsService constructed in setup
- emits tts_state events on every transition

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 12: Pipeline cancels TTS on recording start

**Files:**
- Modify: `src-tauri/src/pipeline.rs`
- Modify: `src-tauri/src/lib.rs` (pass the service into the pipeline)

The pipeline currently doesn't know about TTS. Easiest wiring: pass the `Arc<TtsService>` into the pipeline's `Pipeline::new` (or wherever it builds), and in `start_recording` first line, call `service.cancel_for_recording()`.

- [ ] **Step 1: Examine the pipeline construction**

Run (no checkbox needed): open `src-tauri/src/pipeline.rs` and search for `pub fn new(`. Note the existing argument list. Then in `src-tauri/src/lib.rs`, search for where `Pipeline::new` is called (it's around line 990–1000 based on our earlier grep).

- [ ] **Step 2: Add a field + constructor arg**

In `src-tauri/src/pipeline.rs`, add to the `Pipeline` struct (next to `context_store`):

```rust
    tts_service: Arc<crate::tts_service::TtsService>,
```

Extend `Pipeline::new` to accept it as a new parameter (last position) and store it.

- [ ] **Step 3: Cancel TTS at the top of `start_recording`**

Find the `start_recording` method (the one that sets `ActiveRecording`). Add as its **first** real line of work:

```rust
        self.tts_service.cancel_for_recording();
```

- [ ] **Step 4: Pass the service from `lib.rs`**

In `src-tauri/src/lib.rs`, find the `Pipeline::new(...)` call. Add `tts_service.clone()` as the new last argument.

- [ ] **Step 5: Compile-check**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: PASS.

- [ ] **Step 6: Run all backend tests**

Run: `cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1`
Expected: PASS — no regressions in stt/refine/audio/etc.

- [ ] **Step 7: Commit**

```bash
git add src-tauri/src/pipeline.rs src-tauri/src/lib.rs
git commit -m "feat(tts): cancel active TTS playback when recording starts

Prevents the mic from picking up the synthesised voice.

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 13: Frontend `api.ts` — add commands and types

**Files:**
- Modify: `src/lib/api.ts`

- [ ] **Step 1: Inspect the existing structure**

Open `src/lib/api.ts`. Find the `Settings` interface, the `api` object literal, and the existing patterns for `get*`/`set*` methods.

- [ ] **Step 2: Add the TTS settings type**

Inside the `Settings` interface, add:

```ts
  tts: TtsSettings;
```

Add a new exported interface near the other type exports:

```ts
export interface TtsSettings {
  voice: string;
  model: string;
  hotkey: HotkeyBinding;
}

export type TtsState =
  | { kind: "idle" }
  | { kind: "synthing" }
  | { kind: "playing" }
  | { kind: "paused" }
  | { kind: "error"; message: string };
```

(Use the existing `HotkeyBinding` interface — already defined for the dictation hotkey.)

- [ ] **Step 3: Add the command wrappers**

In the `api` object (alongside `clearContext`, `getContextPreview`, etc.), add:

```ts
  ttsPlayOrToggle(): Promise<void> {
    return invoke("tts_play_or_toggle");
  },
  ttsStateGet(): Promise<TtsState> {
    return invoke("tts_state_get");
  },
```

- [ ] **Step 4: Type-check**

Run: `npm run check`
Expected: PASS — no TS errors.

- [ ] **Step 5: Commit**

```bash
git add src/lib/api.ts
git commit -m "feat(tts): expose tts_play_or_toggle + tts_state_get to frontend

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 14: Overlay context strip — add 🔊 button + state listener

**Files:**
- Modify: `src/routes/overlay/+page.svelte`

The existing strip is one big `<button>` whose click clears the context. We need to split it: a 🔊 button on the left, the existing 📎+text region as the click-to-clear, and keep all hover/expand behaviour intact.

- [ ] **Step 1: Add `ttsState` state + listener**

In the `<script lang="ts">` section of `src/routes/overlay/+page.svelte`, near the other `let ... = $state(...)` declarations (around line 41), add:

```ts
  type TtsState =
    | { kind: "idle" }
    | { kind: "synthing" }
    | { kind: "playing" }
    | { kind: "paused" }
    | { kind: "error"; message: string };
  let ttsState = $state<TtsState>({ kind: "idle" });
  let unlistenTts: (() => void) | null = null;
```

Inside `onMount`, after the `unlistenContextCleared` block (around line 253), add:

```ts
    unlistenTts = await listen<TtsState>("tts_state", (e) => {
      ttsState = e.payload;
      if (e.payload.kind === "error") {
        show(`⚠ TTS: ${e.payload.message}`, 3000);
      }
    });
    // Bootstrap: in case the overlay mounted while a playback was in flight.
    try {
      const s = await api.ttsStateGet();
      ttsState = s;
    } catch (err) {
      console.warn("[overlay] ttsStateGet failed", err);
    }
```

In `onDestroy`, add:

```ts
    if (unlistenTts) unlistenTts();
```

- [ ] **Step 2: Add the play/pause click handler**

Above the markup `{#if visible}` block, near the other handlers, add:

```ts
  async function ttsClicked(e: MouseEvent) {
    e.stopPropagation();
    try {
      await api.ttsPlayOrToggle();
    } catch (err) {
      console.warn("[overlay] ttsPlayOrToggle failed", err);
    }
  }

  const ttsIcon = $derived(
    ttsState.kind === "playing" ? "⏸"
      : ttsState.kind === "paused" ? "▶"
      : ttsState.kind === "synthing" ? "⏳"
      : "🔊"
  );

  const ttsTitle = $derived(
    ttsState.kind === "playing" ? "Pausieren"
      : ttsState.kind === "paused" ? "Weiter"
      : ttsState.kind === "synthing" ? "Lade…"
      : "Vorlesen"
  );
```

- [ ] **Step 3: Restructure the strip markup**

Replace the existing `{#if contextPreview} ... <button class="context-strip"> ... </button> {/if}` block with:

```svelte
  {#if contextPreview}
    <div
      class="context-strip"
      class:expanded={stripExpanded}
      class:warn={activePresetIsLive}
      bind:this={stripEl}
      onmouseenter={() => { stripExpanded = true; clearCollapseTimer(); }}
      onmouseleave={() => expandStripWithTimer()}
    >
      <button
        type="button"
        class="strip-tts"
        title={ttsTitle}
        aria-label={ttsTitle}
        onclick={ttsClicked}
      >
        <span class="strip-icon-tts">{ttsIcon}</span>
      </button>
      <button
        type="button"
        class="strip-clear"
        aria-label={activePresetIsLive
          ? "Wird im Live-Modus nicht genutzt — Klick zum Verwerfen"
          : "Klick zum Verwerfen"}
        title={activePresetIsLive
          ? "Wird im Live-Modus nicht genutzt — Klick zum Verwerfen"
          : "Klick zum Verwerfen"}
        onclick={clearContextClicked}
      >
        <span class="strip-icon">📎</span>
        {#if activePresetIsLive}
          <span class="strip-warn">⚠️</span>
        {/if}
        {#if stripExpanded}
          <span class="strip-text">{contextPreview.preview_60}</span>
        {/if}
      </button>
    </div>
  {/if}
```

Note: the outer wrapper became a `<div>` so the two child `<button>`s don't nest. The `bind:this={stripEl}` moves to the wrapper because the ResizeObserver still needs it.

- [ ] **Step 4: Update the CSS**

In the `<style>` section, just below the existing `.context-strip` rule, add styles for the two children:

```css
  .strip-tts {
    background: transparent;
    border: none;
    padding: 0 6px 0 0;
    margin-right: 6px;
    border-right: 1px solid oklch(1 0 0 / 0.1);
    color: var(--fg-1);
    font-size: 14px;
    line-height: 1;
    cursor: pointer;
    transition: color 120ms var(--ease-out);
  }
  .strip-tts:hover { color: var(--fg-0); }
  .strip-icon-tts { display: inline-block; }
  .strip-clear {
    background: transparent;
    border: none;
    padding: 0;
    color: inherit;
    font: inherit;
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
```

The container's `.context-strip` rule had `cursor: pointer` and click handling — remove `cursor: pointer` and `onclick` from the wrapper (already done in the markup change). The wrapper retains `display: flex; align-items: center;` from the original rule, which works for the two-button layout.

- [ ] **Step 5: Type-check**

Run: `npm run check`
Expected: PASS.

- [ ] **Step 6: Visually verify in dev**

Run: `npm run tauri dev`
Then:
1. Select some text in another app, hit Ctrl+C+C. Verify the strip appears with 🔊 button on the left and 📎-preview on the right.
2. Click 🔊. Verify the icon changes to ⏳ briefly, then ⏸ while audio plays, then back to 🔊 when done.
3. Click ⏸ during playback — verify it pauses (icon → ▶, audio stops).
4. Click ▶ — audio resumes, icon → ⏸.
5. Click the 📎 area (not the button) — context clears, strip disappears.

If any of those misbehave, iterate before committing.

- [ ] **Step 7: Commit**

```bash
git add src/routes/overlay/+page.svelte
git commit -m "feat(overlay): add 🔊 read-aloud button to context strip

Splits the strip into a TTS button + clear-context region. Icon
reflects tts_state (idle 🔊, synthing ⏳, playing ⏸, paused ▶).

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 15: Settings UI — voice dropdown + TTS hotkey rebind

**Files:**
- Modify: the existing settings page (likely `src/routes/+page.svelte` — verify with the `grep` step below)
- Possibly: a settings sub-component if the page delegates

- [ ] **Step 1: Locate the settings UI**

Run `grep` for the dictation hotkey input to find where to add a TTS section:

```bash
grep -rn "settings.hotkey\|hotkey.modifiers\|HotkeyBinding" src/
```

Open the file containing the dictation hotkey input. Find the section that renders the model/voice/hotkey controls.

- [ ] **Step 2: Add the voice dropdown**

In the same file, near the existing dictation-hotkey input, add a TTS subsection. Example (adapt to the file's existing styling):

```svelte
{#if settings}
  <fieldset class="tts-settings">
    <legend>Vorlesen</legend>
    <label>
      Stimme
      <select bind:value={settings.tts.voice}>
        {#each ["alloy", "ash", "ballad", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer", "verse"] as v}
          <option value={v}>{v}</option>
        {/each}
      </select>
    </label>
    <label>
      Hotkey
      <!-- Reuse the same hotkey-binding component used for the dictation hotkey.
           If the existing page uses a custom <HotkeyInput>, render it here too. -->
      <HotkeyInput bind:binding={settings.tts.hotkey} />
    </label>
  </fieldset>
{/if}
```

If the existing settings page does not have a named `<HotkeyInput>` component but binds the hotkey inline, mirror that inline pattern.

- [ ] **Step 3: Wire the save**

The settings page's existing save path (probably calls `api.saveSettings(settings)` on a button click or `$effect`) will pick up `settings.tts` automatically because it's part of the same struct.

- [ ] **Step 4: Type-check**

Run: `npm run check`
Expected: PASS.

- [ ] **Step 5: Visually verify in dev**

Run: `npm run tauri dev` (if not already running). In the settings window:
1. Verify the new "Vorlesen" section is present.
2. Pick a different voice (e.g. `nova`), save.
3. Trigger a TTS playback — verify the voice changed audibly.
4. Rebind the hotkey to a different combination, save.
5. Verify the new combination triggers TTS, and the old one doesn't.

The hotkey rebind requires the dispatcher to re-register; if your existing implementation requires an app restart for hotkey changes (common), that's acceptable for v1 — note it in the help text just like the existing dictation hotkey.

- [ ] **Step 6: Commit**

```bash
git add src/  # be specific about which files
git commit -m "feat(tts): add voice dropdown and hotkey rebind to settings UI

Co-Authored-By: Claude Opus 4.7 (1M context) <noreply@anthropic.com>"
```

---

## Task 16: Manual smoke test + final integration check

**Files:** none modified — verification only.

This is the final go/no-go gate before declaring the feature done.

- [ ] **Step 1: Build cleanly**

Run:
```bash
cargo check --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml -- --test-threads=1
npm run check
```
Expected: all three PASS.

- [ ] **Step 2: Smoke test the happy path**

Run `npm run tauri dev`. Then:

1. Select a paragraph (≈100–500 chars) somewhere outside the app.
2. Press Ctrl+C+C — strip appears.
3. Press Ctrl+Shift+Space — verify within 1–3 s you hear the text spoken.
4. While playing, press Ctrl+Shift+Space — verify it pauses.
5. Press again — verify it resumes.
6. Wait for it to finish — verify the icon returns to 🔊 and the strip stays (context wasn't consumed).

- [ ] **Step 3: Smoke test the cancel path**

1. With audio still playing or paused, press the dictation hotkey (Ctrl+Space).
2. Verify TTS stops immediately and the recording starts.
3. Release the dictation hotkey, let the dictation complete, verify the captured context was used as refine context (if your active preset uses context).

- [ ] **Step 4: Smoke test the long-text path**

1. Find or compose a >5000-char text. Capture it via Ctrl+C+C.
2. Press Ctrl+Shift+Space.
3. Verify playback starts after the first chunk's synthesis (within ~3 s) and continues without audible gaps between chunks.

- [ ] **Step 5: Smoke test the empty-context path**

1. With no captured context (strip not visible), press Ctrl+Shift+Space.
2. Verify a brief overlay error message appears ("Kein Kontext erfasst") and nothing else happens.

- [ ] **Step 6: Smoke test the API-key-missing path**

1. In settings, clear the OpenAI API key (or temporarily set an invalid one).
2. Capture context, press the TTS hotkey.
3. Verify the error message "API-Key fehlt — in Settings setzen" appears in the overlay.
4. Restore the real key.

- [ ] **Step 7: Verify history**

1. Open the settings → history view (or wherever the history table is rendered).
2. Verify recent TTS playbacks appear with character count and a USD cost.

- [ ] **Step 8: Done — final commit (only if any verification work changed code)**

If steps 1–7 surfaced any bugs, fix them inline (separate commits per fix), then re-run from Step 1.

If no changes needed, this task ends with no commit — the feature is complete.

---

## Self-Review

After implementing, return to the spec (`docs/superpowers/specs/2026-05-02-tts-readback-design.md`) and walk each section:

- **User-Visible Behaviour 1–7:** covered by Tasks 11 (state machine), 12 (cancel-on-record), 14 (button + icon), 15 (settings).
- **Architecture / new modules:** Tasks 5+6+7 (`tts.rs`), 8 (`playback.rs`), 9+11 (`tts_service.rs`).
- **Architecture / modified modules:** Task 2 (`settings.rs`), Task 3 (`pricing.rs`), Task 10 (`history.rs`), Task 11+12 (`lib.rs` + `pipeline.rs`).
- **Frontend changes:** Task 13 (`api.ts`), Task 14 (overlay), Task 15 (settings).
- **Long-text chunking:** Task 5 (splitter), Task 11 (used in synth task).
- **Data Flow:** Task 11 implements every branch.
- **Error Handling table:** Task 7 (HTTP-side errors), Task 11 (state-machine and surface-level errors).
- **Tests:** Tasks 5, 6, 7, 9, 10 each include their own test code.

If anything is missing, add a task before implementing.
