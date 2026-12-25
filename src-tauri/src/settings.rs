use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const CURRENT_VERSION: u32 = 1;

/// Newer and cheaper than `whisper-1`, and noticeably better on German and on
/// mixed German/English speech, which is what this app mostly sees.
pub const DEFAULT_STT_MODEL: &str = "gpt-4o-mini-transcribe";
/// Refine sits directly between the user releasing the hotkey and text
/// appearing, so latency matters more than raw quality here.
///
/// `gpt-4.1-nano` supports no reasoning parameters at all, which is the point:
/// hybrid reasoning models (DeepSeek V4, Gemini Flash) can decide to "think"
/// before answering and turn a sub-second clean-up into 10+ seconds. Only used
/// when an OpenRouter key is present; without one, `refine` falls back to
/// OpenAI's `gpt-4o-mini` on its own.
pub const DEFAULT_REFINE_MODEL: &str = "openai/gpt-4.1-nano";
/// Shipped as defaults before the model refresh; the migration treats a config
/// still carrying these as untouched and moves it forward.
pub const LEGACY_STT_MODEL: &str = "whisper-1";
/// Both the original default and the short-lived DeepSeek one, which was
/// measured spending thousands of reasoning tokens on one-line clean-ups.
pub const LEGACY_REFINE_MODELS: [&str; 2] =
    ["openai/gpt-4o-mini", "deepseek/deepseek-v4-flash"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PasteMode {
    /// Wait for full text, then paste via clipboard + Ctrl+V.
    Clipboard,
    /// Type the refined text character by character as the LLM streams.
    Streaming,
    /// Type the live transcript deltas into the target field while the user
    /// is still speaking. Always uses the realtime session, regardless of
    /// `live_transcription`. Skips the refine step.
    Live,
}

impl Default for PasteMode {
    fn default() -> Self {
        PasteMode::Clipboard
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    /// Press toggles recording on; second press toggles off (current behavior).
    Toggle,
    /// Press starts recording; release stops it.
    PushToTalk,
}

impl Default for TriggerMode {
    fn default() -> Self {
        TriggerMode::Toggle
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HotkeyBinding {
    pub modifiers: Vec<String>,
    pub key: String,
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self {
            modifiers: vec!["Ctrl".into()],
            key: "Space".into(),
        }
    }
}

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
    #[serde(default)]
    pub trigger_mode: TriggerMode,
    #[serde(default = "default_context_capture_enabled")]
    pub context_capture_enabled: bool,
    #[serde(default = "default_idle_minimize_timeout_ms")]
    pub idle_minimize_timeout_ms: u64,
    #[serde(default)]
    pub start_hidden: bool,
    #[serde(default)]
    pub tts: TtsSettings,
    /// Stream audio to the OpenAI Realtime API while recording, so the
    /// transcript is ready at release and can be previewed in the overlay.
    /// Off means the pure batch path.
    /// When true, the dictation hotkey is only observed (low-level keyboard
    /// hook) instead of captured with `RegisterHotKey`, so other apps bound
    /// to the same combo still receive it.
    #[serde(default)]
    pub hotkey_shared: bool,
    #[serde(default = "default_live_transcription")]
    pub live_transcription: bool,
    /// Realtime transcription model used for the live session. The id picks
    /// the provider: `voxtral-*` runs on Mistral, anything else on OpenAI.
    #[serde(default = "default_live_model")]
    pub live_model: String,
    pub presets: crate::presets::PresetStore,
    #[serde(default)]
    pub app_rules: crate::app_rules::AppRulesStore,
}

fn default_context_capture_enabled() -> bool {
    true
}

fn default_idle_minimize_timeout_ms() -> u64 {
    3000
}

fn default_live_transcription() -> bool {
    true
}

fn default_live_model() -> String {
    "gpt-live-transcribe".into()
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
            stt_model: DEFAULT_STT_MODEL.into(),
            refine_model: DEFAULT_REFINE_MODEL.into(),
            active_preset_id: active,
            overlay_enabled: true,
            start_beep: true,
            end_beep: true,
            auto_start: false,
            verbose_logging: false,
            paste_mode: PasteMode::default(),
            trigger_mode: TriggerMode::default(),
            context_capture_enabled: true,
            idle_minimize_timeout_ms: 3000,
            start_hidden: false,
            tts: TtsSettings::default(),
            hotkey_shared: false,
            live_transcription: default_live_transcription(),
            live_model: default_live_model(),
            presets,
            app_rules: crate::app_rules::AppRulesStore::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("parse: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("unsupported config version: {0}")]
    UnsupportedVersion(u32),
}

impl Settings {
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, SettingsError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        // Editors on Windows (and PowerShell's `Set-Content -Encoding utf8`)
        // happily prepend a UTF-8 BOM. serde_json rejects it, and a rejected
        // config silently reverts *every* setting to defaults — so strip it
        // rather than lose the user's presets over one invisible byte.
        let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        #[derive(Deserialize)]
        struct VersionTag {
            version: u32,
        }
        let tag: VersionTag = serde_json::from_str(raw)?;
        if tag.version != CURRENT_VERSION {
            return Err(SettingsError::UnsupportedVersion(tag.version));
        }
        Ok(serde_json::from_str(raw)?)
    }

    pub fn config_path() -> Result<PathBuf, SettingsError> {
        let base = dirs::data_dir().ok_or_else(|| {
            SettingsError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no APPDATA",
            ))
        })?;
        Ok(base.join("murmel").join("config.json"))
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
    fn load_tolerates_a_utf8_bom() {
        // A BOM used to make the whole config unparseable, which silently
        // reset the hotkey, presets and app rules to defaults.
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut s = Settings::default();
        s.language = "de".into();
        s.save(&path).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
        let loaded = Settings::load(&path).expect("BOM must not break loading");
        assert_eq!(loaded.language, "de");
    }

    #[test]
    fn load_unknown_version_errors() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"version": 99}"#).unwrap();
        assert!(Settings::load(&path).is_err());
    }

    #[test]
    fn idle_minimize_timeout_defaults_when_missing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let raw = serde_json::json!({
            "version": CURRENT_VERSION,
            "hotkey": { "modifiers": ["Ctrl"], "key": "Space" },
            "audio_device": null,
            "language": "auto",
            "stt_model": "whisper-1",
            "refine_model": "openai/gpt-4o-mini",
            "active_preset_id": null,
            "overlay_enabled": true,
            "start_beep": true,
            "end_beep": true,
            "auto_start": false,
            "verbose_logging": false,
            "paste_mode": "clipboard",
            "context_capture_enabled": true,
            "presets": { "presets": [], "active_id": null }
        });
        std::fs::write(&path, raw.to_string()).unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.idle_minimize_timeout_ms, 3000);
    }

    #[test]
    fn idle_minimize_timeout_round_trips() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut s = Settings::default();
        s.idle_minimize_timeout_ms = 1500;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.idle_minimize_timeout_ms, 1500);
    }

    #[test]
    fn start_hidden_defaults_to_false_when_missing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let raw = serde_json::json!({
            "version": CURRENT_VERSION,
            "hotkey": { "modifiers": ["Ctrl"], "key": "Space" },
            "audio_device": null,
            "language": "auto",
            "stt_model": "whisper-1",
            "refine_model": "openai/gpt-4o-mini",
            "active_preset_id": null,
            "overlay_enabled": true,
            "start_beep": true,
            "end_beep": true,
            "auto_start": false,
            "verbose_logging": false,
            "paste_mode": "clipboard",
            "context_capture_enabled": true,
            "idle_minimize_timeout_ms": 3000,
            "presets": { "presets": [], "active_id": null }
        });
        std::fs::write(&path, raw.to_string()).unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.start_hidden, false);
    }

    #[test]
    fn start_hidden_round_trips() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut s = Settings::default();
        s.start_hidden = true;
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.start_hidden, true);
    }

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
}
