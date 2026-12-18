use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The default "Clean-up" instruction.
///
/// Deliberately written as a *transcription* prompt rather than an *editing*
/// one: the earlier version told the model to "correct grammar" and "preserve
/// style", which models happily read as licence to rewrite whole sentences.
/// Everything here pushes the other way — the output should still sound like
/// the person who dictated it.
pub const CLEANUP_PROMPT: &str = "You are a transcription clean-up tool, not an editor. \
Return the speaker's own words with only these changes: drop filler words and hesitations \
(uh, um, äh, ähm, like, halt, sozusagen), drop stutters and false starts, and fix \
punctuation, capitalisation and obvious speech-recognition errors. \
Keep the speaker's exact wording, tone, slang, sentence structure and level of formality. \
Do not rephrase, shorten, expand, reorder, summarise or otherwise improve anything. \
Never translate — always answer in the language the speaker used. \
If the input is already clean, return it unchanged. \
Reply with only the resulting text: no preamble, no comments, no quotation marks.";

/// The prompt shipped before the clean-up preset was made less aggressive.
/// Used by the migration to recognise an untouched default.
pub const LEGACY_CLEANUP_PROMPT: &str = "Remove filler words (uh, um, like), correct obvious grammar mistakes. Preserve style and content. Reply with only the corrected text.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub system_prompt: String,
    pub model_override: Option<String>,
    pub skip_refine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PresetStore {
    pub presets: Vec<Preset>,
    pub active_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum PresetError {
    #[error("preset not found: {0}")]
    NotFound(String),
}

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
            system_prompt: CLEANUP_PROMPT.into(),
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

    pub fn create(
        &mut self,
        name: String,
        system_prompt: String,
        model_override: Option<String>,
        skip_refine: bool,
    ) -> String {
        let p = Preset {
            id: Uuid::new_v4().to_string(),
            name,
            system_prompt,
            model_override,
            skip_refine,
        };
        let id = p.id.clone();
        self.presets.push(p);
        id
    }

    pub fn update(
        &mut self,
        id: &str,
        name: String,
        system_prompt: String,
        model_override: Option<String>,
        skip_refine: bool,
    ) -> Result<(), PresetError> {
        let p = self
            .presets
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| PresetError::NotFound(id.into()))?;
        p.name = name;
        p.system_prompt = system_prompt;
        p.model_override = model_override;
        p.skip_refine = skip_refine;
        Ok(())
    }

    pub fn delete(&mut self, id: &str) -> Result<(), PresetError> {
        let idx = self
            .presets
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| PresetError::NotFound(id.into()))?;
        self.presets.remove(idx);
        if self.active_id.as_deref() == Some(id) {
            self.active_id = None;
        }
        Ok(())
    }

    pub fn set_active(&mut self, id: &str) -> Result<(), PresetError> {
        if !self.presets.iter().any(|p| p.id == id) {
            return Err(PresetError::NotFound(id.into()));
        }
        self.active_id = Some(id.into());
        Ok(())
    }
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
        s.update(
            &id,
            "New Name".into(),
            "New prompt".into(),
            Some("m".into()),
            false,
        )
        .unwrap();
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
}
