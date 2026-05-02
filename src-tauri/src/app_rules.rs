//! Per-application glossary & language rules.
//!
//! At recording start, the pipeline samples the foreground window's .exe
//! basename and asks `resolve()` what glossary text and language code to
//! pass to Whisper. The active preset (refine style) is unaffected — these
//! rules are an orthogonal mechanism that only feeds the STT call.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppRule {
    pub id: String,
    pub name: String,
    /// Lowercase .exe basename (e.g. `"code.exe"`). `None` marks the Default
    /// rule, which applies whenever no app-specific rule matches.
    pub exe: Option<String>,
    pub glossary: String,
    /// BCP-47-ish code (`"de"`, `"en"`, `"auto"`). `None` = inherit from the
    /// Default rule, then from the global `Settings.language`.
    pub language: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppRulesStore {
    pub rules: Vec<AppRule>,
}

#[derive(Debug, thiserror::Error)]
pub enum AppRuleError {
    #[error("rule not found: {0}")]
    NotFound(String),
    #[error("a rule for {0} already exists")]
    DuplicateExe(String),
    #[error("default rule must not have an exe value")]
    DefaultWithExe,
    #[error("non-default rule must have an exe value")]
    NonDefaultWithoutExe,
}

#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub glossary: String,
    pub language: Option<String>,
    /// Name of the most-specific rule that contributed (app-specific match
    /// preferred; falls back to the default rule's name; `None` if neither
    /// applied).
    pub rule_name: Option<String>,
}

impl AppRulesStore {
    /// Case-insensitive match against the .exe basename.
    pub fn match_exe(&self, exe: &str) -> Option<&AppRule> {
        let needle = exe.to_ascii_lowercase();
        self.rules.iter().find(|r| {
            r.exe
                .as_deref()
                .map(|e| e.eq_ignore_ascii_case(&needle))
                .unwrap_or(false)
        })
    }

    pub fn default_rule(&self) -> Option<&AppRule> {
        self.rules.iter().find(|r| r.is_default)
    }

    pub fn create(&mut self, mut rule: AppRule) -> Result<String, AppRuleError> {
        validate_shape(&rule)?;
        self.ensure_unique_exe(&rule, None)?;
        if rule.is_default {
            self.clear_default_flag();
        }
        if rule.id.is_empty() {
            rule.id = Uuid::new_v4().to_string();
        }
        let id = rule.id.clone();
        self.rules.push(rule);
        Ok(id)
    }

    pub fn update(&mut self, id: &str, rule: AppRule) -> Result<(), AppRuleError> {
        validate_shape(&rule)?;
        self.ensure_unique_exe(&rule, Some(id))?;
        let pos = self
            .rules
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| AppRuleError::NotFound(id.into()))?;
        if rule.is_default {
            self.clear_default_flag();
        }
        let mut next = rule;
        next.id = id.into();
        self.rules[pos] = next;
        Ok(())
    }

    pub fn delete(&mut self, id: &str) -> Result<(), AppRuleError> {
        let pos = self
            .rules
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| AppRuleError::NotFound(id.into()))?;
        self.rules.remove(pos);
        Ok(())
    }

    pub fn set_default(&mut self, id: &str) -> Result<(), AppRuleError> {
        if !self.rules.iter().any(|r| r.id == id) {
            return Err(AppRuleError::NotFound(id.into()));
        }
        for r in &mut self.rules {
            r.is_default = r.id == id;
            if r.is_default {
                r.exe = None;
            }
        }
        Ok(())
    }

    fn clear_default_flag(&mut self) {
        for r in &mut self.rules {
            r.is_default = false;
        }
    }

    fn ensure_unique_exe(&self, rule: &AppRule, except_id: Option<&str>) -> Result<(), AppRuleError> {
        let Some(exe) = rule.exe.as_deref() else {
            return Ok(());
        };
        let needle = exe.to_ascii_lowercase();
        let conflict = self.rules.iter().any(|r| {
            Some(r.id.as_str()) != except_id
                && r.exe
                    .as_deref()
                    .map(|e| e.eq_ignore_ascii_case(&needle))
                    .unwrap_or(false)
        });
        if conflict {
            Err(AppRuleError::DuplicateExe(exe.to_string()))
        } else {
            Ok(())
        }
    }
}

fn validate_shape(rule: &AppRule) -> Result<(), AppRuleError> {
    match (rule.is_default, rule.exe.as_deref()) {
        (true, Some(_)) => Err(AppRuleError::DefaultWithExe),
        (false, None) => Err(AppRuleError::NonDefaultWithoutExe),
        _ => Ok(()),
    }
}

/// Combine the Default rule (if any) with the .exe-matched rule (if any) into
/// the effective glossary and language for a single recording.
///
/// - `glossary`: Default's glossary and the matched rule's glossary are joined
///   with `\n\n`; empty strings drop out. Result may be empty.
/// - `language`: most-specific Some wins (`app.language.or(default.language)`).
///   `None` means the caller should fall back to the global setting.
pub fn resolve(store: &AppRulesStore, exe: Option<&str>) -> Resolved {
    let app = exe.and_then(|e| store.match_exe(e));
    let default = store.default_rule();

    let parts: Vec<&str> = [default, app]
        .into_iter()
        .flatten()
        .map(|r| r.glossary.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let glossary = parts.join("\n\n");

    let language = app
        .and_then(|r| r.language.clone())
        .or_else(|| default.and_then(|r| r.language.clone()));

    let rule_name = app
        .map(|r| r.name.clone())
        .or_else(|| default.map(|r| r.name.clone()));

    Resolved { glossary, language, rule_name }
}
