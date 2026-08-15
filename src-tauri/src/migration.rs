//! One-shot migrations for the Whisper → Murmel rebrand.
//!
//! - `%APPDATA%\whisper\` → `%APPDATA%\murmel\` (preserves config.json,
//!   history SQLite, logs, failed-chunk dumps).
//! - Keyring service `"whisper"` → `"murmel"` (openai/openrouter keys).
//!
//! Both are idempotent: re-running on an already-migrated profile is a no-op.

use crate::secrets::{KEY_OPENAI, KEY_OPENROUTER};
use crate::settings::Settings;

const OLD_DIR: &str = "whisper";
const NEW_DIR: &str = "murmel";
const OLD_SERVICE: &str = "whisper";
const NEW_SERVICE: &str = "murmel";

/// Move the legacy AppData directory in place. Must run BEFORE
/// `logging::init` — otherwise the logger creates the new dir first and the
/// rename fails because the destination already exists.
pub fn migrate_data_dir() {
    let Some(base) = dirs::data_dir() else { return };
    let old = base.join(OLD_DIR);
    let new = base.join(NEW_DIR);
    if new.exists() || !old.exists() {
        return;
    }
    if let Err(e) = std::fs::rename(&old, &new) {
        eprintln!(
            "[murmel] failed to migrate {} → {}: {e}",
            old.display(),
            new.display()
        );
        return;
    }
    let old_log = new.join("logs").join("whisper.log");
    let new_log = new.join("logs").join("murmel.log");
    if old_log.exists() && !new_log.exists() {
        let _ = std::fs::rename(old_log, new_log);
    }
}

/// Move a config that still carries the *old shipped defaults* onto the new
/// ones: the newer STT/refine models and the less aggressive clean-up prompt.
///
/// Every check is an exact match against the previous default, so a value the
/// user picked themselves is never touched. Returns `true` if anything changed
/// (the caller persists it).
pub fn migrate_stale_defaults(settings: &mut Settings) -> bool {
    use crate::presets::{CLEANUP_PROMPT, LEGACY_CLEANUP_PROMPT};
    use crate::settings::{
        DEFAULT_REFINE_MODEL, DEFAULT_STT_MODEL, LEGACY_REFINE_MODELS, LEGACY_STT_MODEL,
    };

    let mut changed = false;
    if settings.stt_model == LEGACY_STT_MODEL {
        settings.stt_model = DEFAULT_STT_MODEL.to_string();
        tracing::info!(model = DEFAULT_STT_MODEL, "migrated stale stt_model default");
        changed = true;
    }
    if LEGACY_REFINE_MODELS.contains(&settings.refine_model.as_str()) {
        settings.refine_model = DEFAULT_REFINE_MODEL.to_string();
        tracing::info!(
            model = DEFAULT_REFINE_MODEL,
            "migrated stale refine_model default"
        );
        changed = true;
    }
    for p in settings.presets.presets.iter_mut() {
        if p.system_prompt == LEGACY_CLEANUP_PROMPT {
            p.system_prompt = CLEANUP_PROMPT.to_string();
            tracing::info!(preset = %p.name, "migrated stale clean-up prompt");
            changed = true;
        }
    }
    changed
}

/// Copy any credentials stored under the legacy `"whisper"` keyring service to
/// `"murmel"` and remove the originals. Safe to call repeatedly: if the new
/// service already has a value for a key, the old entry is left untouched.
pub fn migrate_keyring() {
    for key in [KEY_OPENAI, KEY_OPENROUTER] {
        let (Ok(new), Ok(old)) = (
            keyring::Entry::new(NEW_SERVICE, key),
            keyring::Entry::new(OLD_SERVICE, key),
        ) else {
            continue;
        };
        if new.get_password().is_ok() {
            continue;
        }
        match old.get_password() {
            Ok(value) => {
                if let Err(e) = new.set_password(&value) {
                    tracing::warn!(key, error = %e, "keyring migrate: set failed");
                    continue;
                }
                let _ = old.delete_credential();
                tracing::info!(key, "keyring migrate: copied whisper → murmel");
            }
            Err(keyring::Error::NoEntry) => {}
            Err(e) => tracing::warn!(key, error = %e, "keyring migrate: read failed"),
        }
    }
}
