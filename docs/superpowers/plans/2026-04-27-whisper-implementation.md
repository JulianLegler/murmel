# Whisper Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Windows-only push-to-talk dictation app: hold a global hotkey, speak, release; audio is transcribed via OpenAI Whisper, optionally refined by an LLM via OpenRouter, then pasted into the focused text field.

**Architecture:** Tauri 2 app with a Rust backend split into focused modules (`hotkey`, `audio`, `stt`, `refine`, `inject`, `overlay`, `settings`, `presets`, `tray`) orchestrated by an async pipeline. Frontend is a small Svelte UI for settings and the recording overlay. Pure-logic modules are unit-tested with mocked HTTP and clipboard; OS-bound modules (hotkey/mic/keystroke) are manually verified.

**Tech Stack:** Tauri 2, Rust (Tokio, reqwest, serde, tracing, mockito, cpal, hound, global-hotkey, enigo, arboard, keyring), Svelte + TypeScript, Vite.

**Spec:** `docs/superpowers/specs/2026-04-27-whisper-design.md`

**Conventions used in this plan:**
- All commands run from repo root unless stated.
- Backend lives in `src-tauri/`, frontend in `src/`.
- Test command: `cargo test --manifest-path src-tauri/Cargo.toml`.
- Commits use Conventional Commits (`feat:`, `test:`, `chore:`, `fix:`, `docs:`).

---

## Task 1: Bootstrap Tauri 2 project

**Files:**
- Create: `package.json`, `tsconfig.json`, `vite.config.ts`, `index.html`, `src/main.ts`, `src/App.svelte`
- Create: `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `src-tauri/build.rs`, `src-tauri/src/main.rs`, `src-tauri/src/lib.rs`
- Create: `.gitignore`

- [ ] **Step 1: Verify Node + Rust toolchains**

Run:
```bash
node --version   # expect >= 18
cargo --version  # expect >= 1.77
rustc --version
```

If missing, install Node 20 LTS and Rust stable.

- [ ] **Step 2: Scaffold Tauri 2 + Svelte + TS via the official CLI**

Run from the repo root (the directory is non-empty due to README.md, so we scaffold into a temp folder and merge):
```bash
npm create tauri-app@latest whisper-tmp -- --template svelte-ts --identifier dev.whisper.app --manager npm
```

Move the generated files into the repo root:
```bash
cp -r whisper-tmp/. .
rm -rf whisper-tmp
```

Resolve any conflict on `README.md` by keeping the existing one (`git checkout -- README.md`).

- [ ] **Step 3: Pin product name and identifier**

Edit `src-tauri/tauri.conf.json`:
```json
{
  "productName": "Whisper",
  "version": "0.1.0",
  "identifier": "dev.whisper.app",
  "app": {
    "windows": [],
    "security": { "csp": null }
  }
}
```
Note: `windows` is intentionally empty — we create windows programmatically (settings + overlay) in later tasks.

- [ ] **Step 4: Pin Cargo dependencies**

Replace `src-tauri/Cargo.toml` `[dependencies]` block with:
```toml
[dependencies]
tauri = { version = "2", features = ["tray-icon"] }
tauri-plugin-store = "2"
tauri-plugin-shell = "2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tokio = { version = "1", features = ["full"] }
reqwest = { version = "0.12", features = ["json", "multipart", "rustls-tls"], default-features = false }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
tracing-appender = "0.2"
thiserror = "1"
anyhow = "1"
keyring = "3"
global-hotkey = "0.6"
enigo = "0.2"
arboard = "3"
cpal = "0.15"
hound = "3.5"
dirs = "5"

[dev-dependencies]
mockito = "1.4"
tempfile = "3"
```

- [ ] **Step 5: Verify it builds and runs**

Run:
```bash
npm install
npm run tauri dev
```
Expected: Tauri builds, default Svelte starter window pops up. Close it.

- [ ] **Step 6: Commit**

```bash
git add .
git commit -m "chore: bootstrap Tauri 2 + Svelte + TS scaffold"
```

---

## Task 2: Logging setup

**Files:**
- Create: `src-tauri/src/logging.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Write `logging.rs`**

```rust
// src-tauri/src/logging.rs
use std::path::PathBuf;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

pub fn init(verbose: bool) -> anyhow::Result<()> {
    let log_dir = log_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    let file = RollingFileAppender::builder()
        .rotation(Rotation::NEVER)
        .filename_prefix("whisper")
        .filename_suffix("log")
        .max_log_files(5)
        .build(&log_dir)?;

    let level = if verbose { "debug" } else { "info" };
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("whisper={level}")));

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::Layer::new().with_writer(file).with_ansi(false))
        .with(fmt::Layer::new().with_writer(std::io::stderr))
        .init();
    Ok(())
}

pub fn log_dir() -> anyhow::Result<PathBuf> {
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no APPDATA"))?;
    Ok(base.join("whisper").join("logs"))
}
```

- [ ] **Step 2: Wire into `lib.rs`**

In `src-tauri/src/lib.rs`, in the `run()` setup hook:
```rust
mod logging;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = logging::init(false);
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .setup(|_app| {
            tracing::info!("whisper starting");
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
```

- [ ] **Step 3: Run dev, confirm log file is created**

```bash
npm run tauri dev
```
Expected: `%APPDATA%\whisper\logs\whisper.log` exists and contains `whisper starting`. Close.

- [ ] **Step 4: Commit**

```bash
git add src-tauri/src/logging.rs src-tauri/src/lib.rs
git commit -m "feat: structured logging with file + stderr layers"
```

---

## Task 3: `presets` module — types and defaults (TDD)

**Files:**
- Create: `src-tauri/src/presets.rs`
- Test: same file (`#[cfg(test)] mod tests`)
- Modify: `src-tauri/src/lib.rs` (add `mod presets;`)

- [ ] **Step 1: Write the failing test**

```rust
// src-tauri/src/presets.rs
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
    pub model_override: Option<String>,
    /// When true, the refine stage is skipped entirely.
    pub skip_refine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PresetStore {
    pub presets: Vec<Preset>,
    pub active_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_include_raw_cleanup_email_bullets_and_active_is_cleanup() {
        let store = PresetStore::with_defaults();
        let names: Vec<_> = store.presets.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Raw"));
        assert!(names.contains(&"Clean-up"));
        assert!(names.contains(&"Formal Email"));
        assert!(names.contains(&"Bullet Points"));
        let active = store.active().unwrap();
        assert_eq!(active.name, "Clean-up");
    }

    #[test]
    fn raw_preset_has_skip_refine_true() {
        let store = PresetStore::with_defaults();
        let raw = store.presets.iter().find(|p| p.name == "Raw").unwrap();
        assert!(raw.skip_refine);
    }
}
```

Add to `src-tauri/Cargo.toml`:
```toml
uuid = { version = "1", features = ["v4", "serde"] }
```

- [ ] **Step 2: Run test, confirm it fails**

Run: `cargo test --manifest-path src-tauri/Cargo.toml presets::tests -- --nocapture`
Expected: FAIL — `with_defaults` not found.

- [ ] **Step 3: Implement minimal `with_defaults` + `active`**

Append to `src-tauri/src/presets.rs`:
```rust
impl PresetStore {
    pub fn with_defaults() -> Self {
        let raw = Preset {
            id: Uuid::new_v4().to_string(),
            name: "Raw".into(),
            system_prompt: String::new(),
            model_override: None,
            skip_refine: true,
        };
        let cleanup = Preset {
            id: Uuid::new_v4().to_string(),
            name: "Clean-up".into(),
            system_prompt: "Remove filler words (uh, um, like), correct obvious grammar mistakes. Preserve style and content. Reply with only the corrected text.".into(),
            model_override: None,
            skip_refine: false,
        };
        let email = Preset {
            id: Uuid::new_v4().to_string(),
            name: "Formal Email".into(),
            system_prompt: "Rewrite the input as a polite, professional email passage. Reply with only the rewritten passage.".into(),
            model_override: None,
            skip_refine: false,
        };
        let bullets = Preset {
            id: Uuid::new_v4().to_string(),
            name: "Bullet Points".into(),
            system_prompt: "Restructure the input as a concise bullet-point list. Reply with only the bullets.".into(),
            model_override: None,
            skip_refine: false,
        };
        let active_id = Some(cleanup.id.clone());
        PresetStore {
            presets: vec![raw, cleanup, email, bullets],
            active_id,
        }
    }

    pub fn active(&self) -> Option<&Preset> {
        self.active_id
            .as_ref()
            .and_then(|id| self.presets.iter().find(|p| &p.id == id))
    }
}
```

In `src-tauri/src/lib.rs` add `mod presets;`.

- [ ] **Step 4: Run test, confirm it passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml presets::tests`
Expected: 2 passed.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/Cargo.toml src-tauri/src/presets.rs src-tauri/src/lib.rs
git commit -m "feat(presets): types, defaults, active selection"
```

---

## Task 4: `presets` CRUD operations (TDD)

**Files:**
- Modify: `src-tauri/src/presets.rs`

- [ ] **Step 1: Write failing tests for create / update / delete / set_active**

Append inside the `#[cfg(test)] mod tests` block:
```rust
#[test]
fn create_appends_and_returns_new_id() {
    let mut s = PresetStore::with_defaults();
    let before = s.presets.len();
    let id = s.create("Custom".into(), "Be terse.".into(), None, false);
    assert_eq!(s.presets.len(), before + 1);
    assert!(s.presets.iter().any(|p| p.id == id));
}

#[test]
fn update_rewrites_fields() {
    let mut s = PresetStore::with_defaults();
    let id = s.presets[1].id.clone();
    s.update(&id, "New Name".into(), "New prompt".into(), Some("m".into()), false).unwrap();
    let p = s.presets.iter().find(|p| p.id == id).unwrap();
    assert_eq!(p.name, "New Name");
    assert_eq!(p.model_override.as_deref(), Some("m"));
}

#[test]
fn delete_active_clears_active() {
    let mut s = PresetStore::with_defaults();
    let active = s.active_id.clone().unwrap();
    s.delete(&active).unwrap();
    assert!(s.active_id.is_none());
    assert!(s.presets.iter().all(|p| p.id != active));
}

#[test]
fn set_active_unknown_id_errors() {
    let mut s = PresetStore::with_defaults();
    assert!(s.set_active("nope").is_err());
}
```

- [ ] **Step 2: Run tests, confirm they fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml presets::tests`
Expected: 4 new tests fail with "method not found".

- [ ] **Step 3: Implement CRUD**

Append to `src-tauri/src/presets.rs`:
```rust
#[derive(Debug, thiserror::Error)]
pub enum PresetError {
    #[error("preset not found: {0}")]
    NotFound(String),
}

impl PresetStore {
    pub fn create(&mut self, name: String, system_prompt: String, model_override: Option<String>, skip_refine: bool) -> String {
        let p = Preset { id: Uuid::new_v4().to_string(), name, system_prompt, model_override, skip_refine };
        let id = p.id.clone();
        self.presets.push(p);
        id
    }

    pub fn update(&mut self, id: &str, name: String, system_prompt: String, model_override: Option<String>, skip_refine: bool) -> Result<(), PresetError> {
        let p = self.presets.iter_mut().find(|p| p.id == id).ok_or_else(|| PresetError::NotFound(id.into()))?;
        p.name = name; p.system_prompt = system_prompt; p.model_override = model_override; p.skip_refine = skip_refine;
        Ok(())
    }

    pub fn delete(&mut self, id: &str) -> Result<(), PresetError> {
        let idx = self.presets.iter().position(|p| p.id == id).ok_or_else(|| PresetError::NotFound(id.into()))?;
        self.presets.remove(idx);
        if self.active_id.as_deref() == Some(id) { self.active_id = None; }
        Ok(())
    }

    pub fn set_active(&mut self, id: &str) -> Result<(), PresetError> {
        if !self.presets.iter().any(|p| p.id == id) { return Err(PresetError::NotFound(id.into())); }
        self.active_id = Some(id.into());
        Ok(())
    }
}
```

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml presets::tests`
Expected: 6 passed.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/presets.rs
git commit -m "feat(presets): CRUD + set_active"
```

---

## Task 5: `settings` module — schema and JSON round-trip (TDD)

**Files:**
- Create: `src-tauri/src/settings.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Write the failing test**

```rust
// src-tauri/src/settings.rs
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const CURRENT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HotkeyBinding {
    pub modifiers: Vec<String>, // e.g. ["Ctrl"]
    pub key: String,             // e.g. "Space"
}

impl Default for HotkeyBinding {
    fn default() -> Self { Self { modifiers: vec!["Ctrl".into()], key: "Space".into() } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub hotkey: HotkeyBinding,
    pub audio_device: Option<String>,
    pub language: String,            // "auto", "de", "en", ...
    pub stt_model: String,           // "whisper-1"
    pub refine_model: String,        // "openai/gpt-4o-mini"
    pub active_preset_id: Option<String>,
    pub overlay_enabled: bool,
    pub start_beep: bool,
    pub end_beep: bool,
    pub auto_start: bool,
    pub verbose_logging: bool,
    pub presets: crate::presets::PresetStore,
}

impl Default for Settings {
    fn default() -> Self {
        let presets = crate::presets::PresetStore::with_defaults();
        let active = presets.active_id.clone();
        Self {
            version: CURRENT_VERSION,
            hotkey: HotkeyBinding::default(),
            audio_device: None,
            language: "auto".into(),
            stt_model: "whisper-1".into(),
            refine_model: "openai/gpt-4o-mini".into(),
            active_preset_id: active,
            overlay_enabled: true,
            start_beep: true,
            end_beep: true,
            auto_start: false,
            verbose_logging: false,
            presets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn save_and_load_round_trip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut s = Settings::default();
        s.language = "de".into();
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.language, "de");
        assert_eq!(loaded.version, CURRENT_VERSION);
    }

    #[test]
    fn load_missing_returns_default() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing.json");
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.version, CURRENT_VERSION);
        assert_eq!(s.hotkey.key, "Space");
    }

    #[test]
    fn load_unknown_version_errors() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"version": 99}"#).unwrap();
        assert!(Settings::load(&path).is_err());
    }
}
```

- [ ] **Step 2: Run tests, confirm fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml settings::tests`
Expected: FAIL — `save`/`load` not implemented.

- [ ] **Step 3: Implement load/save**

Append to `src-tauri/src/settings.rs`:
```rust
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("io: {0}")] Io(#[from] std::io::Error),
    #[error("parse: {0}")] Parse(#[from] serde_json::Error),
    #[error("unsupported config version: {0}")] UnsupportedVersion(u32),
}

impl Settings {
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        if !path.exists() { return Ok(Self::default()); }
        let raw = std::fs::read_to_string(path)?;
        #[derive(Deserialize)]
        struct VersionTag { version: u32 }
        let tag: VersionTag = serde_json::from_str(&raw)?;
        if tag.version != CURRENT_VERSION { return Err(SettingsError::UnsupportedVersion(tag.version)); }
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn config_path() -> Result<PathBuf, SettingsError> {
        let base = dirs::data_dir().ok_or_else(|| SettingsError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "no APPDATA")))?;
        Ok(base.join("whisper").join("config.json"))
    }
}
```

In `src-tauri/src/lib.rs` add `mod settings;`.

- [ ] **Step 4: Run tests, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml settings::tests`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/settings.rs src-tauri/src/lib.rs
git commit -m "feat(settings): schema + JSON load/save with version check"
```

---

## Task 6: `keyring` wrapper for API keys (TDD)

**Files:**
- Create: `src-tauri/src/secrets.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Define a `SecretStore` trait + a real `KeyringStore` + an in-memory fake for tests**

```rust
// src-tauri/src/secrets.rs
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()>;
    fn delete(&self, key: &str) -> anyhow::Result<()>;
}

pub struct KeyringStore { service: String }

impl KeyringStore {
    pub fn new() -> Self { Self { service: "whisper".into() } }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        match keyring::Entry::new(&self.service, key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        keyring::Entry::new(&self.service, key)?.set_password(value)?;
        Ok(())
    }
    fn delete(&self, key: &str) -> anyhow::Result<()> {
        match keyring::Entry::new(&self.service, key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct InMemoryStore { inner: Mutex<HashMap<String, String>> }

    impl SecretStore for InMemoryStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> { Ok(self.inner.lock().unwrap().get(key).cloned()) }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> { self.inner.lock().unwrap().insert(key.into(), value.into()); Ok(()) }
        fn delete(&self, key: &str) -> anyhow::Result<()> { self.inner.lock().unwrap().remove(key); Ok(()) }
    }
}

pub const KEY_OPENAI: &str = "openai_api_key";
pub const KEY_OPENROUTER: &str = "openrouter_api_key";

#[cfg(test)]
mod tests {
    use super::*;
    use fake::InMemoryStore;

    #[test]
    fn round_trip_and_delete() {
        let s = InMemoryStore::default();
        assert!(s.get(KEY_OPENAI).unwrap().is_none());
        s.set(KEY_OPENAI, "sk-x").unwrap();
        assert_eq!(s.get(KEY_OPENAI).unwrap().as_deref(), Some("sk-x"));
        s.delete(KEY_OPENAI).unwrap();
        assert!(s.get(KEY_OPENAI).unwrap().is_none());
    }
}
```

In `src-tauri/src/lib.rs` add `mod secrets;`.

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml secrets::tests`
Expected: 1 passed.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/secrets.rs src-tauri/src/lib.rs
git commit -m "feat(secrets): SecretStore trait + Keyring impl + in-memory fake"
```

---

## Task 7: `stt` module — request building + retry logic (TDD with mockito)

**Files:**
- Create: `src-tauri/src/stt.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Define types and the failing tests**

```rust
// src-tauri/src/stt.rs
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum SttError {
    #[error("auth")] Auth,
    #[error("rate limited")] RateLimited,
    #[error("server error: {0}")] Server(String),
    #[error("network: {0}")] Network(String),
}

#[derive(Deserialize)]
struct WhisperResponse { text: String }

#[derive(Clone)]
pub struct SttConfig {
    pub base_url: String,        // "https://api.openai.com"
    pub api_key: String,
    pub model: String,           // "whisper-1"
    pub language: Option<String>,// None for "auto"
}

pub struct Stt { client: reqwest::Client, cfg: SttConfig }

impl Stt {
    pub fn new(cfg: SttConfig) -> Self {
        Self { client: reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap(), cfg }
    }
    pub async fn transcribe(&self, wav: Vec<u8>) -> Result<String, SttError> {
        self.transcribe_with_retries(wav, 2).await
    }
    async fn transcribe_with_retries(&self, wav: Vec<u8>, max_retries: u32) -> Result<String, SttError> {
        let mut attempt = 0u32;
        loop {
            match self.transcribe_once(wav.clone()).await {
                Ok(t) => return Ok(t),
                Err(SttError::Auth) => return Err(SttError::Auth),
                Err(SttError::RateLimited) if attempt < 1 => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    attempt += 1;
                }
                Err(SttError::RateLimited) => return Err(SttError::RateLimited),
                Err(e @ SttError::Server(_)) | Err(e @ SttError::Network(_)) if attempt < max_retries => {
                    let backoff = if attempt == 0 { 1 } else { 3 };
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    tracing::warn!(?e, attempt, "stt retrying");
                    attempt += 1;
                }
                Err(e) => return Err(e),
            }
        }
    }
    async fn transcribe_once(&self, wav: Vec<u8>) -> Result<String, SttError> {
        let url = format!("{}/v1/audio/transcriptions", self.cfg.base_url);
        let mut form = reqwest::multipart::Form::new()
            .text("model", self.cfg.model.clone())
            .part("file", reqwest::multipart::Part::bytes(wav).file_name("audio.wav").mime_str("audio/wav").unwrap());
        if let Some(lang) = &self.cfg.language { form = form.text("language", lang.clone()); }
        let resp = self.client.post(url)
            .bearer_auth(&self.cfg.api_key)
            .multipart(form)
            .send().await
            .map_err(|e| SttError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {
                let body: WhisperResponse = resp.json().await.map_err(|e| SttError::Network(e.to_string()))?;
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
        SttConfig { base_url: url, api_key: "sk-test".into(), model: "whisper-1".into(), language: Some("de".into()) }
    }

    #[tokio::test]
    async fn success_returns_text() {
        let mut s = Server::new_async().await;
        let _m = s.mock("POST", "/v1/audio/transcriptions")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"text":"hello world"}"#)
            .create_async().await;
        let stt = Stt::new(cfg(s.url()));
        let r = stt.transcribe(vec![0u8; 16]).await.unwrap();
        assert_eq!(r, "hello world");
    }

    #[tokio::test]
    async fn auth_error_no_retry() {
        let mut s = Server::new_async().await;
        let m = s.mock("POST", "/v1/audio/transcriptions").with_status(401).expect(1).create_async().await;
        let stt = Stt::new(cfg(s.url()));
        assert!(matches!(stt.transcribe(vec![0u8; 16]).await, Err(SttError::Auth)));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn server_5xx_retries_then_fails() {
        let mut s = Server::new_async().await;
        let m = s.mock("POST", "/v1/audio/transcriptions").with_status(502).expect(3).create_async().await;
        let stt = Stt::new(cfg(s.url()));
        assert!(matches!(stt.transcribe(vec![0u8; 16]).await, Err(SttError::Server(_))));
        m.assert_async().await;
    }

    #[tokio::test]
    async fn rate_limit_one_retry_then_fails() {
        let mut s = Server::new_async().await;
        let m = s.mock("POST", "/v1/audio/transcriptions").with_status(429).expect(2).create_async().await;
        let stt = Stt::new(cfg(s.url()));
        assert!(matches!(stt.transcribe(vec![0u8; 16]).await, Err(SttError::RateLimited)));
        m.assert_async().await;
    }
}
```

In `src-tauri/src/lib.rs` add `mod stt;`.

> Note: the retry tests use real `tokio::time::sleep` and will take ~5–8 seconds to run. Acceptable for unit tests; if it ever bothers us, swap to `tokio::time::pause()` later.

- [ ] **Step 2: Run tests, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml stt::tests -- --test-threads=1`
Expected: 4 passed.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/stt.rs src-tauri/src/lib.rs
git commit -m "feat(stt): Whisper API client with retry + auth/rate-limit/5xx handling"
```

---

## Task 8: `refine` module — OpenRouter chat completions (TDD with mockito)

**Files:**
- Create: `src-tauri/src/refine.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Implement + tests**

```rust
// src-tauri/src/refine.rs
use serde::{Deserialize, Serialize};
use std::time::Duration;
use crate::presets::Preset;

#[derive(Debug, thiserror::Error)]
pub enum RefineError {
    #[error("auth")] Auth,
    #[error("server: {0}")] Server(String),
    #[error("network: {0}")] Network(String),
    #[error("empty response")] Empty,
}

#[derive(Clone)]
pub struct RefineConfig {
    pub base_url: String,        // "https://openrouter.ai/api"
    pub api_key: String,
    pub default_model: String,   // "openai/gpt-4o-mini"
}

#[derive(Serialize)]
struct Msg<'a> { role: &'a str, content: &'a str }

#[derive(Serialize)]
struct ChatReq<'a> { model: &'a str, messages: Vec<Msg<'a>>, temperature: f32 }

#[derive(Deserialize)]
struct ChatResp { choices: Vec<Choice> }
#[derive(Deserialize)]
struct Choice { message: ChatMsg }
#[derive(Deserialize)]
struct ChatMsg { content: String }

pub struct Refine { client: reqwest::Client, cfg: RefineConfig }

impl Refine {
    pub fn new(cfg: RefineConfig) -> Self {
        Self { client: reqwest::Client::builder().timeout(Duration::from_secs(60)).build().unwrap(), cfg }
    }
    pub async fn refine(&self, preset: &Preset, raw_text: &str) -> Result<String, RefineError> {
        let model = preset.model_override.as_deref().unwrap_or(&self.cfg.default_model);
        let body = ChatReq {
            model,
            messages: vec![
                Msg { role: "system", content: &preset.system_prompt },
                Msg { role: "user", content: raw_text },
            ],
            temperature: 0.2,
        };
        let url = format!("{}/v1/chat/completions", self.cfg.base_url);
        let resp = self.client.post(url)
            .bearer_auth(&self.cfg.api_key)
            .json(&body)
            .send().await
            .map_err(|e| RefineError::Network(e.to_string()))?;
        match resp.status().as_u16() {
            200 => {
                let parsed: ChatResp = resp.json().await.map_err(|e| RefineError::Network(e.to_string()))?;
                let txt = parsed.choices.into_iter().next().map(|c| c.message.content).ok_or(RefineError::Empty)?;
                Ok(txt.trim().to_string())
            }
            401 => Err(RefineError::Auth),
            s => Err(RefineError::Server(format!("status {s}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::Preset;
    use mockito::Server;

    fn cfg(url: String) -> RefineConfig {
        RefineConfig { base_url: url, api_key: "x".into(), default_model: "openai/gpt-4o-mini".into() }
    }
    fn preset() -> Preset {
        Preset { id: "id".into(), name: "Clean-up".into(), system_prompt: "Clean it.".into(), model_override: None, skip_refine: false }
    }

    #[tokio::test]
    async fn success_returns_trimmed_content() {
        let mut s = Server::new_async().await;
        let _m = s.mock("POST", "/v1/chat/completions")
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"  refined  "}}]}"#)
            .create_async().await;
        let r = Refine::new(cfg(s.url())).refine(&preset(), "hello").await.unwrap();
        assert_eq!(r, "refined");
    }

    #[tokio::test]
    async fn auth_error_propagates() {
        let mut s = Server::new_async().await;
        let _m = s.mock("POST", "/v1/chat/completions").with_status(401).create_async().await;
        let e = Refine::new(cfg(s.url())).refine(&preset(), "hello").await.unwrap_err();
        assert!(matches!(e, RefineError::Auth));
    }

    #[tokio::test]
    async fn empty_choices_errors() {
        let mut s = Server::new_async().await;
        let _m = s.mock("POST", "/v1/chat/completions")
            .with_status(200).with_body(r#"{"choices":[]}"#)
            .create_async().await;
        let e = Refine::new(cfg(s.url())).refine(&preset(), "hello").await.unwrap_err();
        assert!(matches!(e, RefineError::Empty));
    }

    #[tokio::test]
    async fn uses_preset_model_override_when_set() {
        let mut s = Server::new_async().await;
        let m = s.mock("POST", "/v1/chat/completions")
            .match_body(mockito::Matcher::PartialJsonString(r#"{"model":"custom/model"}"#.into()))
            .with_status(200)
            .with_body(r#"{"choices":[{"message":{"content":"ok"}}]}"#)
            .create_async().await;
        let mut p = preset(); p.model_override = Some("custom/model".into());
        Refine::new(cfg(s.url())).refine(&p, "hi").await.unwrap();
        m.assert_async().await;
    }
}
```

In `src-tauri/src/lib.rs` add `mod refine;`.

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml refine::tests`
Expected: 4 passed.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/refine.rs src-tauri/src/lib.rs
git commit -m "feat(refine): OpenRouter chat client with preset prompt + model override"
```

---

## Task 9: `audio` module — RMS + WAV encoding (TDD on synthetic input)

**Files:**
- Create: `src-tauri/src/audio.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Implement pure-logic helpers + tests**

```rust
// src-tauri/src/audio.rs
use hound::{SampleFormat, WavSpec, WavWriter};
use std::io::Cursor;

pub const SAMPLE_RATE: u32 = 16_000;

pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() { return 0.0; }
    let sum_sq: f64 = samples.iter().map(|&s| { let f = s as f64; f * f }).sum();
    ((sum_sq / samples.len() as f64).sqrt() / i16::MAX as f64) as f32
}

pub fn encode_wav(samples: &[i16]) -> anyhow::Result<Vec<u8>> {
    let spec = WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: SampleFormat::Int };
    let mut buf = Cursor::new(Vec::<u8>::new());
    {
        let mut w = WavWriter::new(&mut buf, spec)?;
        for &s in samples { w.write_sample(s)?; }
        w.finalize()?;
    }
    Ok(buf.into_inner())
}

pub fn duration_ms(samples: &[i16]) -> u32 {
    ((samples.len() as u64 * 1000) / SAMPLE_RATE as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, ms: u32) -> Vec<i16> {
        let n = (SAMPLE_RATE as u64 * ms as u64 / 1000) as usize;
        (0..n).map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            (f32::sin(2.0 * std::f32::consts::PI * freq * t) * (i16::MAX as f32) * 0.5) as i16
        }).collect()
    }

    #[test]
    fn rms_of_silence_is_zero() { assert_eq!(rms(&vec![0i16; 1000]), 0.0); }

    #[test]
    fn rms_of_half_amplitude_sine_about_0_35() {
        let s = sine(440.0, 100);
        let r = rms(&s);
        assert!((r - 0.354).abs() < 0.02, "got {r}");
    }

    #[test]
    fn wav_starts_with_riff_and_decodes_back() {
        let s = sine(440.0, 50);
        let bytes = encode_wav(&s).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let mut reader = hound::WavReader::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(reader.spec().sample_rate, SAMPLE_RATE);
        assert_eq!(reader.spec().channels, 1);
        let decoded: Vec<i16> = reader.samples::<i16>().map(|x| x.unwrap()).collect();
        assert_eq!(decoded.len(), s.len());
    }

    #[test]
    fn duration_ms_round_trips() { assert_eq!(duration_ms(&vec![0i16; 8000]), 500); }
}
```

In `src-tauri/src/lib.rs` add `mod audio;`.

- [ ] **Step 2: Run tests, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml audio::tests`
Expected: 4 passed.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/audio.rs src-tauri/src/lib.rs
git commit -m "feat(audio): RMS + WAV encoding helpers (pure logic)"
```

---

## Task 10: `audio` module — real microphone capture via cpal

**Files:**
- Modify: `src-tauri/src/audio.rs`

- [ ] **Step 1: Add a `Recorder` struct that captures into a shared buffer**

Append to `src-tauri/src/audio.rs`:
```rust
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub struct Recorder {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<i16>>>,
}

pub enum LevelEvent { Rms(f32) }

impl Recorder {
    pub fn list_input_devices() -> Vec<String> {
        let host = cpal::default_host();
        host.input_devices().map(|it| it.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
    }

    pub fn start(device_name: Option<&str>, level_tx: mpsc::UnboundedSender<LevelEvent>) -> anyhow::Result<Self> {
        let host = cpal::default_host();
        let device = match device_name {
            Some(name) => host.input_devices()?.find(|d| d.name().map(|n| n == name).unwrap_or(false))
                .ok_or_else(|| anyhow::anyhow!("input device not found: {name}"))?,
            None => host.default_input_device().ok_or_else(|| anyhow::anyhow!("no default input device"))?,
        };
        let supported = device.default_input_config()?;
        let config: cpal::StreamConfig = cpal::StreamConfig {
            channels: 1,
            sample_rate: cpal::SampleRate(SAMPLE_RATE),
            buffer_size: cpal::BufferSize::Default,
        };
        let samples = Arc::new(Mutex::new(Vec::<i16>::with_capacity(SAMPLE_RATE as usize * 30)));
        let samples_w = samples.clone();
        let err_fn = |e| tracing::error!(?e, "cpal stream error");

        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(&config,
                move |data: &[f32], _| {
                    let mut buf = samples_w.lock().unwrap();
                    let mut chunk: Vec<i16> = Vec::with_capacity(data.len());
                    for &v in data {
                        let clamped = v.clamp(-1.0, 1.0);
                        chunk.push((clamped * i16::MAX as f32) as i16);
                    }
                    let r = rms(&chunk);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    buf.extend_from_slice(&chunk);
                }, err_fn, None)?,
            cpal::SampleFormat::I16 => device.build_input_stream(&config,
                move |data: &[i16], _| {
                    let r = rms(data);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    samples_w.lock().unwrap().extend_from_slice(data);
                }, err_fn, None)?,
            cpal::SampleFormat::U16 => device.build_input_stream(&config,
                move |data: &[u16], _| {
                    let chunk: Vec<i16> = data.iter().map(|&u| (u as i32 - 32768) as i16).collect();
                    let r = rms(&chunk);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    samples_w.lock().unwrap().extend_from_slice(&chunk);
                }, err_fn, None)?,
            other => return Err(anyhow::anyhow!("unsupported sample format: {:?}", other)),
        };
        stream.play()?;
        Ok(Self { stream, samples })
    }

    pub fn stop(self) -> Vec<i16> {
        drop(self.stream);
        Arc::try_unwrap(self.samples).map(|m| m.into_inner().unwrap()).unwrap_or_default()
    }
}
```

> Not unit-tested — requires a real microphone. Verified manually below.

- [ ] **Step 2: Add a temporary `cargo run` smoke test**

Append to `src-tauri/src/main.rs` (just for this task — revert in Step 4):
```rust
fn main() {
    tracing_subscriber::fmt::init();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async move {
        let r = whisper_lib::audio::Recorder::start(None, tx).unwrap();
        tracing::info!("recording 3 seconds...");
        for _ in 0..30 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            while let Ok(_) = rx.try_recv() {}
        }
        let samples = r.stop();
        tracing::info!("captured {} samples ({} ms)", samples.len(), whisper_lib::audio::duration_ms(&samples));
        let wav = whisper_lib::audio::encode_wav(&samples).unwrap();
        std::fs::write("smoke.wav", wav).unwrap();
        tracing::info!("wrote smoke.wav");
    });
}
```

> If `whisper_lib` isn't the lib name, adjust to whatever `Cargo.toml`'s `[lib].name` is (default = the package name with hyphens replaced by underscores; for our `src-tauri` package, that's `whisper_lib` if you set `[lib] name = "whisper_lib"`; otherwise inspect Cargo metadata).

- [ ] **Step 3: Run smoke test**

```bash
cd src-tauri && cargo run --bin whisper
```
Expected: a `smoke.wav` file appears, ~3 s of recorded mic audio. Open and listen.

- [ ] **Step 4: Revert smoke main and clean up**

`git checkout -- src-tauri/src/main.rs` and delete `smoke.wav`. (The real `main.rs` from the Tauri scaffold should be restored.)

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/audio.rs
git commit -m "feat(audio): cpal Recorder with i16/f32/u16 input + RMS events"
```

---

## Task 11: `inject` module — clipboard save/set/restore (TDD with fake)

**Files:**
- Create: `src-tauri/src/inject.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Trait + real impl + fake + test**

```rust
// src-tauri/src/inject.rs
pub trait Clipboard: Send + Sync {
    fn get_text(&mut self) -> anyhow::Result<Option<String>>;
    fn set_text(&mut self, s: &str) -> anyhow::Result<()>;
}

pub struct ArboardClipboard(arboard::Clipboard);
impl ArboardClipboard {
    pub fn new() -> anyhow::Result<Self> { Ok(Self(arboard::Clipboard::new()?)) }
}
impl Clipboard for ArboardClipboard {
    fn get_text(&mut self) -> anyhow::Result<Option<String>> {
        match self.0.get_text() {
            Ok(s) => Ok(Some(s)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set_text(&mut self, s: &str) -> anyhow::Result<()> { self.0.set_text(s.to_string())?; Ok(()) }
}

pub trait Keystroke: Send + Sync {
    fn paste(&mut self) -> anyhow::Result<()>;
}

pub struct EnigoKeystroke(enigo::Enigo);
impl EnigoKeystroke {
    pub fn new() -> anyhow::Result<Self> { Ok(Self(enigo::Enigo::new(&enigo::Settings::default())?)) }
}
impl Keystroke for EnigoKeystroke {
    fn paste(&mut self) -> anyhow::Result<()> {
        use enigo::{Key, Keyboard, Direction::{Press, Release}};
        self.0.key(Key::Control, Press)?;
        self.0.key(Key::Unicode('v'), Press)?;
        self.0.key(Key::Unicode('v'), Release)?;
        self.0.key(Key::Control, Release)?;
        Ok(())
    }
}

pub async fn inject(text: &str, cb: &mut dyn Clipboard, ks: &mut dyn Keystroke) -> anyhow::Result<()> {
    let prev = cb.get_text().ok().flatten();
    cb.set_text(text)?;
    if let Err(e) = ks.paste() {
        tracing::warn!(?e, "keystroke paste failed");
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    if let Some(prev) = prev {
        if let Err(e) = cb.set_text(&prev) { tracing::warn!(?e, "clipboard restore failed"); }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeCb { text: Option<String>, history: Vec<Option<String>> }
    impl Clipboard for FakeCb {
        fn get_text(&mut self) -> anyhow::Result<Option<String>> { Ok(self.text.clone()) }
        fn set_text(&mut self, s: &str) -> anyhow::Result<()> { self.text = Some(s.into()); self.history.push(self.text.clone()); Ok(()) }
    }
    #[derive(Default)]
    struct FakeKs { paste_count: u32 }
    impl Keystroke for FakeKs { fn paste(&mut self) -> anyhow::Result<()> { self.paste_count += 1; Ok(()) } }

    #[tokio::test]
    async fn inject_sets_then_restores_clipboard() {
        let mut cb = FakeCb { text: Some("OLD".into()), history: vec![] };
        let mut ks = FakeKs::default();
        inject("NEW", &mut cb, &mut ks).await.unwrap();
        assert_eq!(ks.paste_count, 1);
        assert_eq!(cb.text.as_deref(), Some("OLD"));
        // and intermediate state was NEW:
        assert!(cb.history.iter().any(|s| s.as_deref() == Some("NEW")));
    }

    #[tokio::test]
    async fn inject_with_no_prior_clipboard_leaves_text() {
        let mut cb = FakeCb { text: None, history: vec![] };
        let mut ks = FakeKs::default();
        inject("HELLO", &mut cb, &mut ks).await.unwrap();
        assert_eq!(cb.text.as_deref(), Some("HELLO"));
    }
}
```

In `src-tauri/src/lib.rs` add `mod inject;`.

- [ ] **Step 2: Run, confirm pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml inject::tests`
Expected: 2 passed.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/inject.rs src-tauri/src/lib.rs
git commit -m "feat(inject): clipboard-paste with save/restore + Enigo paste"
```

---

## Task 12: `hotkey` module — global push-to-talk binding

**Files:**
- Create: `src-tauri/src/hotkey.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Implement registration + event channel**

```rust
// src-tauri/src/hotkey.rs
use global_hotkey::{hotkey::{Code, HotKey, Modifiers}, GlobalHotKeyManager, GlobalHotKeyEvent, HotKeyState};
use tokio::sync::mpsc;
use crate::settings::HotkeyBinding;

#[derive(Debug, Clone, Copy)]
pub enum HotkeyEvent { Pressed, Released }

pub struct HotkeyService {
    _mgr: GlobalHotKeyManager,
    _hk: HotKey,
}

impl HotkeyService {
    pub fn start(binding: &HotkeyBinding, tx: mpsc::UnboundedSender<HotkeyEvent>) -> anyhow::Result<Self> {
        let mgr = GlobalHotKeyManager::new()?;
        let mods = parse_modifiers(&binding.modifiers)?;
        let code = parse_code(&binding.key)?;
        let hk = HotKey::new(Some(mods), code);
        mgr.register(hk)?;
        let id = hk.id();
        std::thread::spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            for ev in receiver.iter() {
                if ev.id == id {
                    let mapped = match ev.state {
                        HotKeyState::Pressed => HotkeyEvent::Pressed,
                        HotKeyState::Released => HotkeyEvent::Released,
                    };
                    if tx.send(mapped).is_err() { break; }
                }
            }
        });
        Ok(Self { _mgr: mgr, _hk: hk })
    }
}

fn parse_modifiers(mods: &[String]) -> anyhow::Result<Modifiers> {
    let mut m = Modifiers::empty();
    for s in mods {
        m |= match s.as_str() {
            "Ctrl" => Modifiers::CONTROL,
            "Shift" => Modifiers::SHIFT,
            "Alt" => Modifiers::ALT,
            "Super" | "Win" => Modifiers::SUPER,
            other => anyhow::bail!("unknown modifier: {other}"),
        };
    }
    Ok(m)
}

fn parse_code(key: &str) -> anyhow::Result<Code> {
    Ok(match key {
        "Space" => Code::Space,
        "F1" => Code::F1, "F2" => Code::F2, "F3" => Code::F3, "F4" => Code::F4,
        "F5" => Code::F5, "F6" => Code::F6, "F7" => Code::F7, "F8" => Code::F8,
        "F9" => Code::F9, "F10" => Code::F10, "F11" => Code::F11, "F12" => Code::F12,
        s if s.len() == 1 => {
            let c = s.chars().next().unwrap();
            match c {
                'A'..='Z' => match c {
                    'A'=>Code::KeyA,'B'=>Code::KeyB,'C'=>Code::KeyC,'D'=>Code::KeyD,
                    'E'=>Code::KeyE,'F'=>Code::KeyF,'G'=>Code::KeyG,'H'=>Code::KeyH,
                    'I'=>Code::KeyI,'J'=>Code::KeyJ,'K'=>Code::KeyK,'L'=>Code::KeyL,
                    'M'=>Code::KeyM,'N'=>Code::KeyN,'O'=>Code::KeyO,'P'=>Code::KeyP,
                    'Q'=>Code::KeyQ,'R'=>Code::KeyR,'S'=>Code::KeyS,'T'=>Code::KeyT,
                    'U'=>Code::KeyU,'V'=>Code::KeyV,'W'=>Code::KeyW,'X'=>Code::KeyX,
                    'Y'=>Code::KeyY,'Z'=>Code::KeyZ, _ => unreachable!(),
                },
                _ => anyhow::bail!("unsupported key: {s}"),
            }
        }
        other => anyhow::bail!("unsupported key: {other}"),
    })
}
```

In `src-tauri/src/lib.rs` add `mod hotkey;`.

> Manual test only — `global-hotkey` needs OS-level integration. We verify via the orchestrator wiring in Task 16.

- [ ] **Step 2: Confirm `cargo check` passes**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean compile.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/hotkey.rs src-tauri/src/lib.rs
git commit -m "feat(hotkey): global push-to-talk service with press/release events"
```

---

## Task 13: Pipeline orchestrator — wire it end-to-end

**Files:**
- Create: `src-tauri/src/pipeline.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Implement orchestrator**

```rust
// src-tauri/src/pipeline.rs
use crate::{audio::{Recorder, encode_wav, duration_ms, LevelEvent}, hotkey::{HotkeyService, HotkeyEvent}, inject, presets::Preset, refine::{Refine, RefineError}, settings::Settings, stt::{Stt, SttError}};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PipelineEvent {
    Recording { level: f32 },
    Transcribing,
    Refining,
    Done,
    Error { message: String },
}

pub struct Pipeline<E: Fn(PipelineEvent) + Send + Sync + 'static> {
    stt: Arc<Stt>,
    refine: Arc<Refine>,
    settings: Arc<Mutex<Settings>>,
    on_event: Arc<E>,
}

impl<E: Fn(PipelineEvent) + Send + Sync + 'static> Pipeline<E> {
    pub fn new(stt: Arc<Stt>, refine: Arc<Refine>, settings: Arc<Mutex<Settings>>, on_event: E) -> Self {
        Self { stt, refine, settings, on_event: Arc::new(on_event) }
    }

    pub async fn run_loop(self: Arc<Self>, mut hk_rx: mpsc::UnboundedReceiver<HotkeyEvent>) {
        let mut current: Option<(Recorder, mpsc::UnboundedReceiver<LevelEvent>)> = None;
        while let Some(ev) = hk_rx.recv().await {
            match ev {
                HotkeyEvent::Pressed => {
                    if current.is_some() { continue; }
                    let (lvl_tx, lvl_rx) = mpsc::unbounded_channel();
                    let device = self.settings.lock().await.audio_device.clone();
                    match Recorder::start(device.as_deref(), lvl_tx) {
                        Ok(r) => {
                            (self.on_event)(PipelineEvent::Recording { level: 0.0 });
                            current = Some((r, lvl_rx));
                        }
                        Err(e) => (self.on_event)(PipelineEvent::Error { message: format!("microphone: {e}") }),
                    }
                }
                HotkeyEvent::Released => {
                    if let Some((rec, _lvl_rx)) = current.take() {
                        let samples = rec.stop();
                        if duration_ms(&samples) < 300 {
                            (self.on_event)(PipelineEvent::Done);
                            continue;
                        }
                        let me = self.clone();
                        tokio::spawn(async move { me.process(samples).await });
                    }
                }
            }
        }
    }

    async fn process(self: Arc<Self>, samples: Vec<i16>) {
        (self.on_event)(PipelineEvent::Transcribing);
        let wav = match encode_wav(&samples) { Ok(b) => b, Err(e) => { (self.on_event)(PipelineEvent::Error { message: format!("encode: {e}") }); return; } };
        let raw = match self.stt.transcribe(wav).await {
            Ok(t) => t,
            Err(SttError::Auth) => { (self.on_event)(PipelineEvent::Error { message: "Invalid OpenAI API key".into() }); return; }
            Err(e) => { (self.on_event)(PipelineEvent::Error { message: format!("transcription failed: {e}") }); return; }
        };
        let preset_opt: Option<Preset> = {
            let s = self.settings.lock().await;
            s.presets.active().cloned()
        };
        let final_text = match preset_opt {
            Some(p) if !p.skip_refine => {
                (self.on_event)(PipelineEvent::Refining);
                match self.refine.refine(&p, &raw).await {
                    Ok(t) => t,
                    Err(RefineError::Auth) => { (self.on_event)(PipelineEvent::Error { message: "Invalid OpenRouter API key — pasting raw".into() }); raw }
                    Err(e) => { tracing::warn!(?e, "refine failed, pasting raw"); raw }
                }
            }
            _ => raw,
        };
        let mut cb = match inject::ArboardClipboard::new() { Ok(c) => c, Err(e) => { (self.on_event)(PipelineEvent::Error { message: format!("clipboard: {e}") }); return; } };
        let mut ks = match inject::EnigoKeystroke::new() { Ok(k) => k, Err(e) => { (self.on_event)(PipelineEvent::Error { message: format!("keystroke: {e}") }); return; } };
        if let Err(e) = inject::inject(&final_text, &mut cb, &mut ks).await {
            (self.on_event)(PipelineEvent::Error { message: format!("inject: {e}") });
            return;
        }
        (self.on_event)(PipelineEvent::Done);
    }
}
```

In `src-tauri/src/lib.rs` add `mod pipeline;`.

- [ ] **Step 2: Verify it compiles**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/pipeline.rs src-tauri/src/lib.rs
git commit -m "feat(pipeline): orchestrator wires hotkey→record→stt→refine→inject"
```

---

## Task 14: Tauri commands + app state wiring

**Files:**
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Build app state and commands**

Replace `src-tauri/src/lib.rs` with:
```rust
mod logging;
mod presets;
mod settings;
mod secrets;
mod stt;
mod refine;
mod audio;
mod inject;
mod hotkey;
mod pipeline;

use std::sync::Arc;
use tauri::{Manager, Emitter};
use tokio::sync::{mpsc, Mutex};
use crate::settings::Settings;
use crate::secrets::{KeyringStore, SecretStore, KEY_OPENAI, KEY_OPENROUTER};
use crate::stt::{Stt, SttConfig};
use crate::refine::{Refine, RefineConfig};
use crate::pipeline::{Pipeline, PipelineEvent};
use crate::hotkey::HotkeyService;

pub struct AppState {
    pub settings: Arc<Mutex<Settings>>,
    pub secrets: Arc<dyn SecretStore>,
}

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<Settings, String> {
    Ok(state.settings.lock().await.clone())
}

#[tauri::command]
async fn save_settings(new: Settings, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let path = Settings::config_path().map_err(|e| e.to_string())?;
    new.save(&path).map_err(|e| e.to_string())?;
    *state.settings.lock().await = new;
    Ok(())
}

#[tauri::command]
async fn get_api_key(name: String, state: tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    state.secrets.get(&name).map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_api_key(name: String, value: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    if value.is_empty() { state.secrets.delete(&name).map_err(|e| e.to_string()) }
    else { state.secrets.set(&name, &value).map_err(|e| e.to_string()) }
}

#[tauri::command]
async fn list_audio_devices() -> Result<Vec<String>, String> {
    Ok(crate::audio::Recorder::list_input_devices())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = logging::init(false);
    let cfg_path = Settings::config_path().expect("config path");
    let settings = Settings::load(&cfg_path).unwrap_or_else(|e| { tracing::warn!(?e, "settings load failed, using defaults"); Settings::default() });
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::new());
    let openai = secrets.get(KEY_OPENAI).ok().flatten().unwrap_or_default();
    let openrouter = secrets.get(KEY_OPENROUTER).ok().flatten().unwrap_or_default();

    let stt = Arc::new(Stt::new(SttConfig {
        base_url: "https://api.openai.com".into(),
        api_key: openai,
        model: settings.stt_model.clone(),
        language: if settings.language == "auto" { None } else { Some(settings.language.clone()) },
    }));
    let refine = Arc::new(Refine::new(RefineConfig {
        base_url: "https://openrouter.ai/api".into(),
        api_key: openrouter,
        default_model: settings.refine_model.clone(),
    }));

    let settings_arc = Arc::new(Mutex::new(settings.clone()));
    let state = AppState { settings: settings_arc.clone(), secrets: secrets.clone() };

    tauri::Builder::default()
        .manage(state)
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .invoke_handler(tauri::generate_handler![get_settings, save_settings, get_api_key, set_api_key, list_audio_devices])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let (hk_tx, hk_rx) = mpsc::unbounded_channel();
            let _hk_service = HotkeyService::start(&settings.hotkey, hk_tx).map_err(|e| e.to_string())?;
            // Leak the service for the app lifetime so it doesn't drop. Acceptable for a single-shot binding.
            std::mem::forget(_hk_service);

            let pipeline = Arc::new(Pipeline::new(
                stt.clone(),
                refine.clone(),
                settings_arc.clone(),
                move |ev: PipelineEvent| {
                    let _ = app_handle.emit("pipeline", &ev);
                },
            ));
            tauri::async_runtime::spawn(async move { pipeline.run_loop(hk_rx).await; });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
```

- [ ] **Step 2: `cargo check`**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean.

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/lib.rs
git commit -m "feat: wire Tauri commands, state, and pipeline event bridge"
```

---

## Task 15: Frontend — overlay window UI

**Files:**
- Create: `src/overlay/Overlay.svelte`, `src/overlay/main.ts`, `overlay.html`
- Modify: `vite.config.ts` (add overlay entry)
- Modify: `src-tauri/src/lib.rs` (open overlay window on app start)
- Modify: `src-tauri/tauri.conf.json` (allow `overlay.html`)

- [ ] **Step 1: Add overlay HTML entry**

Create `overlay.html` at repo root:
```html
<!doctype html>
<html lang="en">
  <head><meta charset="UTF-8" /><title>Whisper Overlay</title></head>
  <body style="margin:0;background:transparent;">
    <div id="app"></div>
    <script type="module" src="/src/overlay/main.ts"></script>
  </body>
</html>
```

- [ ] **Step 2: Overlay component**

Create `src/overlay/main.ts`:
```ts
import Overlay from "./Overlay.svelte";
new Overlay({ target: document.getElementById("app")! });
```

Create `src/overlay/Overlay.svelte`:
```svelte
<script lang="ts">
  import { listen } from "@tauri-apps/api/event";
  import { onMount } from "svelte";

  type Ev =
    | { kind: "recording"; level: number }
    | { kind: "transcribing" }
    | { kind: "refining" }
    | { kind: "done" }
    | { kind: "error"; message: string };

  let status: string = "";
  let level = 0;
  let visible = false;
  let hideTimeout: number | null = null;

  function show(s: string, autohideMs: number | null = null) {
    status = s; visible = true;
    if (hideTimeout) { clearTimeout(hideTimeout); hideTimeout = null; }
    if (autohideMs !== null) hideTimeout = setTimeout(() => (visible = false), autohideMs) as unknown as number;
  }

  onMount(() => {
    const un = listen<Ev>("pipeline", (e) => {
      const p = e.payload;
      switch (p.kind) {
        case "recording": show("Recording…"); level = p.level; break;
        case "transcribing": show("Transcribing…"); break;
        case "refining": show("Refining…"); break;
        case "done": show("Done", 600); break;
        case "error": show(`⚠ ${p.message}`, 3000); break;
      }
    });
    return () => { un.then(fn => fn()); };
  });
</script>

<style>
  .pill {
    position: fixed; bottom: 24px; left: 50%; transform: translateX(-50%);
    background: rgba(20,20,20,0.85); color: #fff; padding: 10px 18px;
    border-radius: 999px; font-family: -apple-system, system-ui, sans-serif;
    font-size: 14px; backdrop-filter: blur(8px); display: flex; align-items: center; gap: 10px;
    transition: opacity 200ms ease;
  }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: #f33; }
  .bar { width: 60px; height: 4px; background: #333; border-radius: 2px; overflow: hidden; }
  .level { height: 100%; background: #f55; transition: width 60ms linear; }
</style>

{#if visible}
<div class="pill">
  <div class="dot"></div>
  <span>{status}</span>
  <div class="bar"><div class="level" style="width: {Math.min(100, level * 200)}%"></div></div>
</div>
{/if}
```

- [ ] **Step 3: Vite multi-page entry**

Edit `vite.config.ts`:
```ts
import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { resolve } from "path";

export default defineConfig({
  plugins: [svelte()],
  build: {
    rollupOptions: {
      input: {
        main: resolve(__dirname, "index.html"),
        overlay: resolve(__dirname, "overlay.html"),
      },
    },
  },
});
```

- [ ] **Step 4: Open overlay window from Rust**

In `src-tauri/src/lib.rs` `setup` block, before spawning the pipeline:
```rust
use tauri::WebviewUrl;
let _overlay = tauri::WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
    .title("Whisper Overlay")
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .inner_size(320.0, 80.0)
    .position(0.0, 0.0)
    .build()?;
// position bottom-center on primary monitor
if let Some(monitor) = _overlay.primary_monitor()? {
    let s = monitor.size();
    let scale = monitor.scale_factor();
    let w = 320.0 * scale; let h = 80.0 * scale;
    let x = (s.width as f64 - w) / 2.0;
    let y = s.height as f64 - h - 40.0 * scale;
    _overlay.set_position(tauri::PhysicalPosition::new(x, y))?;
}
```

- [ ] **Step 5: Run dev**

```bash
npm run tauri dev
```
Expected: an overlay window appears at bottom-center; main window also appears (will be repurposed as the settings window in Task 16). Press the hotkey (`Ctrl+Space`), say something, release — the overlay updates through Recording → Transcribing → Done. (Will fail at the API step until keys are set; the overlay error path will show "Invalid OpenAI API key" — that's expected.)

- [ ] **Step 6: Commit**

```bash
git add overlay.html src/overlay vite.config.ts src-tauri/src/lib.rs src-tauri/tauri.conf.json
git commit -m "feat(overlay): floating recording-status pill window"
```

---

## Task 16: Frontend — settings window with tabs

**Files:**
- Modify: `src/App.svelte`
- Create: `src/lib/api.ts`, `src/views/General.svelte`, `src/views/Keys.svelte`, `src/views/Presets.svelte`, `src/views/FirstRun.svelte`

- [ ] **Step 1: API client**

Create `src/lib/api.ts`:
```ts
import { invoke } from "@tauri-apps/api/core";

export type Preset = {
  id: string; name: string; system_prompt: string;
  model_override: string | null; skip_refine: boolean;
};
export type PresetStore = { presets: Preset[]; active_id: string | null };
export type HotkeyBinding = { modifiers: string[]; key: string };
export type Settings = {
  version: number;
  hotkey: HotkeyBinding;
  audio_device: string | null;
  language: string;
  stt_model: string;
  refine_model: string;
  active_preset_id: string | null;
  overlay_enabled: boolean;
  start_beep: boolean;
  end_beep: boolean;
  auto_start: boolean;
  verbose_logging: boolean;
  presets: PresetStore;
};

export const api = {
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (s: Settings) => invoke<void>("save_settings", { new: s }),
  getApiKey: (name: string) => invoke<string | null>("get_api_key", { name }),
  setApiKey: (name: string, value: string) => invoke<void>("set_api_key", { name, value }),
  listAudioDevices: () => invoke<string[]>("list_audio_devices"),
};
```

- [ ] **Step 2: Replace `App.svelte` with the tabbed shell**

```svelte
<!-- src/App.svelte -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Settings } from "./lib/api";
  import General from "./views/General.svelte";
  import Keys from "./views/Keys.svelte";
  import Presets from "./views/Presets.svelte";
  import FirstRun from "./views/FirstRun.svelte";

  let tab: "general" | "keys" | "presets" = "general";
  let settings: Settings | null = null;
  let firstRun = false;

  onMount(async () => {
    settings = await api.getSettings();
    const k = await api.getApiKey("openai_api_key");
    firstRun = !k;
  });

  async function save() {
    if (!settings) return;
    await api.saveSettings(settings);
  }
</script>

<style>
  main { font-family: system-ui; padding: 16px; max-width: 720px; margin: 0 auto; color: #222; }
  nav button { padding: 8px 14px; margin-right: 6px; border: none; background: #eee; border-radius: 6px; cursor: pointer; }
  nav button.active { background: #333; color: #fff; }
</style>

<main>
  {#if firstRun}
    <FirstRun on:done={() => (firstRun = false)} />
  {:else if settings}
    <nav>
      <button class:active={tab === "general"} on:click={() => (tab = "general")}>General</button>
      <button class:active={tab === "keys"} on:click={() => (tab = "keys")}>API Keys</button>
      <button class:active={tab === "presets"} on:click={() => (tab = "presets")}>Presets</button>
    </nav>
    <hr />
    {#if tab === "general"}<General bind:settings on:change={save} />
    {:else if tab === "keys"}<Keys />
    {:else}<Presets bind:settings on:change={save} />{/if}
  {/if}
</main>
```

- [ ] **Step 3: General tab**

Create `src/views/General.svelte`:
```svelte
<script lang="ts">
  import { createEventDispatcher, onMount } from "svelte";
  import { api, type Settings } from "../lib/api";
  export let settings: Settings;
  const dispatch = createEventDispatcher();
  let devices: string[] = [];
  onMount(async () => { devices = await api.listAudioDevices(); });
  function changed() { dispatch("change"); }
</script>

<label>
  Hotkey: Ctrl + <input bind:value={settings.hotkey.key} on:change={changed} maxlength="10" />
</label>
<label>
  Audio device:
  <select bind:value={settings.audio_device} on:change={changed}>
    <option value={null}>System default</option>
    {#each devices as d}<option value={d}>{d}</option>{/each}
  </select>
</label>
<label>Language:
  <select bind:value={settings.language} on:change={changed}>
    <option value="auto">Auto</option><option value="de">Deutsch</option><option value="en">English</option>
  </select>
</label>
<label>STT model: <input bind:value={settings.stt_model} on:change={changed} /></label>
<label>Refine model: <input bind:value={settings.refine_model} on:change={changed} /></label>
<label><input type="checkbox" bind:checked={settings.overlay_enabled} on:change={changed} /> Overlay</label>
<label><input type="checkbox" bind:checked={settings.start_beep} on:change={changed} /> Start beep</label>
<label><input type="checkbox" bind:checked={settings.end_beep} on:change={changed} /> End beep</label>
<label><input type="checkbox" bind:checked={settings.auto_start} on:change={changed} /> Start with Windows</label>
<label><input type="checkbox" bind:checked={settings.verbose_logging} on:change={changed} /> Verbose logging</label>

<style>label { display: block; margin: 8px 0; }</style>
```

- [ ] **Step 4: Keys tab**

Create `src/views/Keys.svelte`:
```svelte
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api";
  let openai = ""; let openrouter = ""; let status = "";
  onMount(async () => {
    openai = (await api.getApiKey("openai_api_key")) ?? "";
    openrouter = (await api.getApiKey("openrouter_api_key")) ?? "";
  });
  async function save() {
    await api.setApiKey("openai_api_key", openai);
    await api.setApiKey("openrouter_api_key", openrouter);
    status = "Saved.";
    setTimeout(() => (status = ""), 1500);
  }
</script>

<label>OpenAI key: <input type="password" bind:value={openai} /></label>
<label>OpenRouter key (optional): <input type="password" bind:value={openrouter} /></label>
<button on:click={save}>Save</button> <span>{status}</span>
<p style="font-size:12px;color:#666">Stored in Windows Credential Manager.</p>

<style>label { display: block; margin: 8px 0; } input { width: 380px; }</style>
```

- [ ] **Step 5: Presets tab**

Create `src/views/Presets.svelte`:
```svelte
<script lang="ts">
  import { createEventDispatcher } from "svelte";
  import type { Settings, Preset } from "../lib/api";
  export let settings: Settings;
  const dispatch = createEventDispatcher();
  function changed() { dispatch("change"); }
  function add() {
    const p: Preset = { id: crypto.randomUUID(), name: "New", system_prompt: "", model_override: null, skip_refine: false };
    settings.presets.presets = [...settings.presets.presets, p];
    changed();
  }
  function remove(id: string) {
    settings.presets.presets = settings.presets.presets.filter(p => p.id !== id);
    if (settings.presets.active_id === id) settings.presets.active_id = null;
    changed();
  }
  function setActive(id: string) { settings.presets.active_id = id; changed(); }
</script>

<button on:click={add}>+ New preset</button>
{#each settings.presets.presets as p (p.id)}
  <fieldset>
    <legend>
      <input bind:value={p.name} on:change={changed} />
      <label><input type="radio" name="active" checked={settings.presets.active_id === p.id} on:change={() => setActive(p.id)} /> active</label>
      <button on:click={() => remove(p.id)} style="float:right">Delete</button>
    </legend>
    <label><input type="checkbox" bind:checked={p.skip_refine} on:change={changed} /> Raw (skip refine)</label>
    <textarea rows="4" bind:value={p.system_prompt} on:change={changed} placeholder="System prompt"></textarea>
    <label>Model override: <input bind:value={p.model_override} on:change={changed} placeholder="(default)" /></label>
  </fieldset>
{/each}

<style>fieldset { margin: 12px 0; padding: 8px; } textarea { width: 100%; }</style>
```

- [ ] **Step 6: First-run wizard**

Create `src/views/FirstRun.svelte`:
```svelte
<script lang="ts">
  import { createEventDispatcher } from "svelte";
  import { api } from "../lib/api";
  const dispatch = createEventDispatcher();
  let openai = ""; let openrouter = ""; let saving = false;
  async function finish() {
    saving = true;
    await api.setApiKey("openai_api_key", openai);
    if (openrouter) await api.setApiKey("openrouter_api_key", openrouter);
    saving = false;
    dispatch("done");
  }
</script>

<h2>Welcome to Whisper</h2>
<ol>
  <li>Paste your <a href="https://platform.openai.com/api-keys" target="_blank">OpenAI key</a>: <input type="password" bind:value={openai} /></li>
  <li>Optional: <a href="https://openrouter.ai/keys" target="_blank">OpenRouter key</a> for refinement: <input type="password" bind:value={openrouter} /></li>
  <li>Default hotkey is <code>Ctrl+Space</code>. Change it later in General settings.</li>
</ol>
<button disabled={!openai || saving} on:click={finish}>Done</button>

<style>input { width: 320px; } li { margin: 10px 0; }</style>
```

- [ ] **Step 7: Run dev, click through**

```bash
npm run tauri dev
```
Manual checks: First-run wizard appears (unless an OpenAI key was already set); after entering keys, tabs work; saving persists across restarts (kill + relaunch).

- [ ] **Step 8: Commit**

```bash
git add src/App.svelte src/lib/api.ts src/views
git commit -m "feat(ui): settings window with General/Keys/Presets tabs + first-run wizard"
```

---

## Task 17: Tray icon + active-preset switcher

**Files:**
- Modify: `src-tauri/src/lib.rs`
- Add: `src-tauri/icons/tray.png` (use the default Tauri icon as a placeholder)

- [ ] **Step 1: Build tray with menu**

In `src-tauri/src/lib.rs`, inside `setup`, add after creating the overlay window:
```rust
use tauri::tray::{TrayIconBuilder, MouseButton, MouseButtonState};
use tauri::menu::{Menu, MenuItem, Submenu, MenuItemBuilder, SubmenuBuilder, PredefinedMenuItem};

let presets_snapshot: Vec<(String, String, bool)> = {
    let s = settings_arc.blocking_lock();
    s.presets.presets.iter().map(|p| (p.id.clone(), p.name.clone(), Some(&p.id) == s.presets.active_id.as_ref())).collect()
};
let mut preset_submenu = SubmenuBuilder::new(app, "Active Preset");
for (id, name, _active) in &presets_snapshot {
    preset_submenu = preset_submenu.text(format!("preset:{id}"), name);
}
let preset_submenu = preset_submenu.build()?;

let settings_item = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
let menu = Menu::with_items(app, &[&preset_submenu, &PredefinedMenuItem::separator(app, None)?, &settings_item, &quit_item])?;

let settings_for_tray = settings_arc.clone();
let _tray = TrayIconBuilder::new()
    .menu(&menu)
    .tooltip("Whisper")
    .on_menu_event(move |app, event| {
        let id = event.id().0.as_str().to_string();
        if id == "quit" { app.exit(0); return; }
        if id == "settings" {
            if let Some(w) = app.get_webview_window("main") { let _ = w.show(); let _ = w.set_focus(); }
            return;
        }
        if let Some(pid) = id.strip_prefix("preset:") {
            let pid = pid.to_string();
            let s = settings_for_tray.clone();
            tauri::async_runtime::spawn(async move {
                let mut g = s.lock().await;
                let _ = g.presets.set_active(&pid);
                if let Ok(path) = crate::settings::Settings::config_path() { let _ = g.save(&path); }
            });
        }
    })
    .build(app)?;
```

- [ ] **Step 2: Run dev, verify tray**

```bash
npm run tauri dev
```
Expected: tray icon present, menu opens, "Active Preset" submenu lists the four defaults, clicking one persists `active_id` (verify by reopening settings).

- [ ] **Step 3: Commit**

```bash
git add src-tauri/src/lib.rs
git commit -m "feat(tray): tray icon with preset switcher and settings/quit"
```

---

## Task 18: Spec-completeness polish (5-min cap, failed-audio cache, Esc-cancel, hotkey-conflict)

**Files:**
- Modify: `src-tauri/src/pipeline.rs`
- Modify: `src-tauri/src/lib.rs`

- [ ] **Step 1: Enforce 5-min recording cap in the pipeline**

In `src-tauri/src/pipeline.rs`, in the `Pressed` branch of `run_loop`, replace the simple `Recorder::start` call with a watchdog that auto-finalises after 5 min:
```rust
HotkeyEvent::Pressed => {
    if current.is_some() { continue; }
    let (lvl_tx, lvl_rx) = mpsc::unbounded_channel();
    let device = self.settings.lock().await.audio_device.clone();
    match Recorder::start(device.as_deref(), lvl_tx) {
        Ok(r) => {
            (self.on_event)(PipelineEvent::Recording { level: 0.0 });
            current = Some((r, lvl_rx, std::time::Instant::now()));
        }
        Err(e) => (self.on_event)(PipelineEvent::Error { message: format!("microphone: {e}") }),
    }
}
```

Update `current`'s tuple type to `Option<(Recorder, mpsc::UnboundedReceiver<LevelEvent>, std::time::Instant)>`.

Replace the top-level `while let Some(ev) = hk_rx.recv().await` with a `select!` that also wakes every 1 s to check the 5-min cap:
```rust
loop {
    let timeout = tokio::time::sleep(std::time::Duration::from_secs(1));
    tokio::pin!(timeout);
    tokio::select! {
        maybe_ev = hk_rx.recv() => {
            let Some(ev) = maybe_ev else { break; };
            // ... existing match on Pressed/Released ...
        }
        _ = &mut timeout => {
            if let Some((_, _, started)) = &current {
                if started.elapsed() >= std::time::Duration::from_secs(300) {
                    if let Some((rec, _lvl_rx, _)) = current.take() {
                        (self.on_event)(PipelineEvent::Error { message: "Max duration reached".into() });
                        let samples = rec.stop();
                        let me = self.clone();
                        tokio::spawn(async move { me.process(samples).await });
                    }
                }
            }
        }
    }
}
```

- [ ] **Step 2: Failed-audio cache on STT failure**

In `pipeline.rs` `process`, when `transcribe` returns a non-`Auth` error, write the WAV to disk:
```rust
Err(e) => {
    let dir = dirs::data_dir().map(|d| d.join("whisper").join("failed"));
    if let Some(dir) = dir {
        let _ = std::fs::create_dir_all(&dir);
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        let path = dir.join(format!("{ts}.wav"));
        if let Err(e) = std::fs::write(&path, &wav_for_cache) { tracing::warn!(?e, "failed-audio cache write failed"); }
        else { tracing::info!(?path, "failed-audio cached"); }
    }
    (self.on_event)(PipelineEvent::Error { message: format!("transcription failed: {e}") });
    return;
}
```

To avoid re-encoding, capture `let wav_for_cache = wav.clone();` before passing `wav` to `self.stt.transcribe(wav)`.

- [ ] **Step 3: Esc-to-cancel**

Cancellation is per-pipeline-spawn. Wrap the `process` async work in a cancellable structure: store an `AtomicBool` in `Pipeline` named `cancel_flag`, plus a second global hotkey for `Escape` registered alongside the push-to-talk hotkey.

In `src-tauri/src/lib.rs` `setup`, register a second hotkey:
```rust
let esc_binding = crate::settings::HotkeyBinding { modifiers: vec![], key: "Escape".into() };
```
Extend `parse_modifiers` in `hotkey.rs` to allow an empty `modifiers` slice (just remove the `for` loop guard — it already handles empty). Extend `parse_code` to accept `"Escape"` → `Code::Escape`.

In `Pipeline`, add:
```rust
pub cancel: Arc<std::sync::atomic::AtomicBool>,
```
Set it on Esc (wire from a second `HotkeyService` in `lib.rs`), and check it at each await point in `process` — between `transcribe` and `refine`, and between `refine` and `inject`. If set: clear it, emit `PipelineEvent::Done`, return.

- [ ] **Step 4: Hotkey conflict — log and continue**

In `src-tauri/src/lib.rs` `setup`, replace the hotkey unwrap with:
```rust
let hk_service = match HotkeyService::start(&settings.hotkey, hk_tx) {
    Ok(s) => Some(s),
    Err(e) => {
        tracing::warn!(?e, "hotkey registration failed; app continues without push-to-talk");
        None
    }
};
std::mem::forget(hk_service);
```

This satisfies the spec's "Hotkey already in use → app still starts (no hotkey active)". The settings UI already lets the user pick a different hotkey.

- [ ] **Step 5: Verify it compiles**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: clean.

- [ ] **Step 6: Manual sanity check**

Run `npm run tauri dev`. Hold the hotkey for >5 minutes (or temporarily lower the cap to 5 s while testing) — verify auto-stop. Force a 5xx by pointing `Stt` base URL to an invalid host temporarily — verify a `.wav` appears in `%APPDATA%\whisper\failed\`. Press Esc during a long refinement — verify nothing pastes. Bind the hotkey to `Ctrl+Tab` in settings, restart — app should still launch (with a warning in the log) instead of crashing.

- [ ] **Step 7: Commit**

```bash
git add src-tauri/src
git commit -m "feat: 5-min cap, failed-audio cache, Esc-cancel, soft hotkey-conflict"
```

---

## Task 19: Manual end-to-end smoke run

This is a manual verification gate, not a code task. Perform every check; if any fails, file a bug task and fix before proceeding.

**Files:** none

- [ ] **Step 1: Fresh-state smoke run**

Delete `%APPDATA%\whisper\` (settings + logs) and any keyring entries via Windows Credential Manager (search "Windows-Anmeldeinformationen" / "Credential Manager", remove `whisper`/`openai_api_key` and `whisper`/`openrouter_api_key`).

Run `npm run tauri dev`.

- [ ] **Step 2: First-run wizard**

Expected: settings window opens on the wizard. Enter real OpenAI + OpenRouter keys, click Done. Wizard closes, tabs appear.

- [ ] **Step 3: Dictation in Notepad**

Open Notepad, focus the text area. Hold `Ctrl+Space`, say "this is a test". Release. Expected: overlay shows Recording → Transcribing → Refining → Done, then "this is a test" (cleaned up) appears in Notepad.

- [ ] **Step 4: Dictation in browser address bar + VS Code editor + Word**

Repeat the test in each. All four windows must accept the pasted text.

- [ ] **Step 5: Preset switching**

Tray → Active Preset → Raw. Dictate again. Expected: raw transcript pasted with no refinement (overlay skips the "Refining…" step).

- [ ] **Step 6: Error path — bad OpenAI key**

Set OpenAI key to `sk-invalid` in the Keys tab. Restart app. Dictate. Expected: overlay shows "Invalid OpenAI API key" for ~3 s, no text pasted.

- [ ] **Step 7: Error path — refine fallback**

Set OpenRouter key to `sk-invalid`. Set active preset back to Clean-up. Dictate. Expected: overlay shows "Invalid OpenRouter API key — pasting raw" for ~2 s, raw transcript is pasted.

- [ ] **Step 8: Short-tap suppression**

Tap the hotkey for less than 300 ms. Expected: nothing happens, no overlay, no API calls.

- [ ] **Step 9: Commit a manual-test log**

Create `docs/superpowers/test-runs/2026-04-27-smoke.md` with check/fail notes per step.
```bash
git add docs/superpowers/test-runs/2026-04-27-smoke.md
git commit -m "test: manual E2E smoke run notes"
```

---

## Task 20: Bundle as `.msi`

**Files:**
- Modify: `src-tauri/tauri.conf.json`

- [ ] **Step 1: Configure bundle targets**

In `src-tauri/tauri.conf.json` add:
```json
"bundle": {
  "active": true,
  "targets": ["msi"],
  "category": "Productivity",
  "shortDescription": "Push-to-talk dictation",
  "longDescription": "Hold a hotkey, speak, release — text is transcribed and pasted into the focused field.",
  "windows": { "wix": { "language": "en-US" } }
}
```

- [ ] **Step 2: Build**

```bash
npm run tauri build
```
Expected: `src-tauri/target/release/bundle/msi/Whisper_0.1.0_x64_en-US.msi` exists.

- [ ] **Step 3: Install, run, repeat smoke run from Task 18**

Run the `.msi`. Verify dictation works in Notepad. Then uninstall.

- [ ] **Step 4: Commit**

```bash
git add src-tauri/tauri.conf.json
git commit -m "chore: configure msi bundle"
```

---

## Notes for the executing engineer

- **You will hit type-name churn between Tauri 2 minor versions.** If something like `WebviewWindowBuilder` or `MenuItemBuilder` doesn't compile, check the current `tauri@2.x` docs and adjust — the *shape* of the call is correct, only names drift.
- **Don't add features beyond the spec.** No history, no auto-update, no multi-platform code paths. v1 is Windows-only.
- **No unrelated refactoring.** If `lib.rs` grows past ~300 lines, that's fine for v1.
- **Commit after every step that ends in a passing test or a verified manual check.** Frequent small commits.
- **If a manual step fails, file a bug task in the same plan rather than silently fixing while moving on.**
