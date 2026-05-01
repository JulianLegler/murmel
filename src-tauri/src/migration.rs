//! One-shot migrations for the Whisper → Murmur rebrand.
//!
//! - `%APPDATA%\whisper\` → `%APPDATA%\murmur\` (preserves config.json,
//!   history SQLite, logs, failed-chunk dumps).
//! - Keyring service `"whisper"` → `"murmur"` (openai/openrouter keys).
//!
//! Both are idempotent: re-running on an already-migrated profile is a no-op.

use crate::secrets::{KEY_OPENAI, KEY_OPENROUTER};

const OLD_DIR: &str = "whisper";
const NEW_DIR: &str = "murmur";
const OLD_SERVICE: &str = "whisper";
const NEW_SERVICE: &str = "murmur";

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
            "[murmur] failed to migrate {} → {}: {e}",
            old.display(),
            new.display()
        );
        return;
    }
    let old_log = new.join("logs").join("whisper.log");
    let new_log = new.join("logs").join("murmur.log");
    if old_log.exists() && !new_log.exists() {
        let _ = std::fs::rename(old_log, new_log);
    }
}

/// Copy any credentials stored under the legacy `"whisper"` keyring service to
/// `"murmur"` and remove the originals. Safe to call repeatedly: if the new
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
                tracing::info!(key, "keyring migrate: copied whisper → murmur");
            }
            Err(keyring::Error::NoEntry) => {}
            Err(e) => tracing::warn!(key, error = %e, "keyring migrate: read failed"),
        }
    }
}
