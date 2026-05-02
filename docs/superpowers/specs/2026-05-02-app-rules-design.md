# Per-Application Glossary & Language Rules — Design Spec

**Date:** 2026-05-02
**Status:** Draft v1, awaiting user review

## Overview

Whisper occasionally mistranscribes proper nouns, technical terms, and foreign-language words. The Whisper API supports a `prompt` field that biases transcription toward terms in a short text, and an explicit `language` parameter that suppresses cross-language guessing. Today, the project already wires both — but the prompt is only populated by the Doppel-Ctrl+C context-capture feature, and `language` is a single global setting.

This spec adds **App Rules**: a list of user-defined rules that auto-apply a glossary and language based on which application has keyboard focus when a recording starts. The active preset (refine style) remains untouched — App Rules are an orthogonal, parallel mechanism.

**Example:** the user has a "Clean-up" preset selected globally. They dictate into VS Code (`Code.exe` matches a rule with `language: "en"` and a glossary of code-related terms) and into Slack (`slack.exe` matches a rule with a glossary of colleague names, language inherited from a Default rule). Both transcriptions go through Whisper biased correctly; both then run through the same Clean-up refine.

**Non-goals:**
- Auto-switching the active **preset** based on app (rejected — refine style is orthogonal).
- Wildcard or glob matching on .exe (YAGNI; exact case-insensitive match covers the cases).
- Window-title matching (brittle; titles change constantly).
- Resampling the foreground app during a running recording.
- Multi-OS support of the foreground module (Murmel is Windows-only).

## User-Facing Behavior

### Match key

- A rule matches by case-insensitive comparison against the **basename** of the foreground window's process .exe (e.g. `Code.exe`, `slack.exe`, `Thunderbird.exe`).
- The .exe is sampled exactly once per recording, at the Idle → Recording transition. Because PTT hotkeys do not steal focus, the foreground at that moment is the user's intended target app.
- If `GetForegroundWindow` returns null (lock screen, no foreground), the .exe is treated as unknown.
- Murmel's own .exe (currently `whisper.exe`) is filtered: if the user happened to focus Murmel itself when starting the recording, the match falls through as if no exe were detected.

### Default rule

- At most one rule may be marked as the **Default** rule. A Default rule has no .exe and matches whenever no app-specific rule matches.
- The Default rule may also be combined with an app-specific rule (see "Resolution" below).
- The Default rule is optional. Without one, an unknown app yields no glossary contribution and no language override (i.e. behavior is identical to today).

### Resolution at recording start

Given the focused .exe (possibly `None`):

1. **App rule** = the rule whose `exe` field equals the focused .exe (case-insensitive). At most one match (uniqueness enforced at create/update time).
2. **Default rule** = the rule with `is_default: true`, if any.
3. **Resolved glossary** = `[default.glossary, app.glossary]` joined with `"\n\n"`, with empty strings dropped. Result may be empty.
4. **Resolved language** = `app.language.or(default.language)` — most-specific Some wins. May be `None` (= caller falls back to the global `Settings.language`).

### Effect on the pipeline

- **Whisper STT prompt** — the resolved glossary is concatenated with the captured context (if any), glossary first: `"{glossary}\n\n{truncated_context}"`. The existing `truncate_for_whisper_prompt` helper trims only the context portion; the glossary itself is forwarded unmodified (the user is responsible for the ~224-token cap on glossary content). If both are empty, no prompt field is sent.
- **Whisper STT language** — the resolved language (if `Some`) overrides the global `Settings.language` for this recording. If `None`, the global setting is used as before. The same value is sent to all chunks of a multi-chunk recording.
- **Live mode (Realtime API)** — the resolved glossary is sent as `input_audio_transcription.prompt` in the `transcription_session.update` payload, and the resolved language as `input_audio_transcription.language`. Both are set once at session start; mid-session updates are not in scope.
- **Refine step** — unaffected. App Rules feed Whisper, not the LLM.

### General-tab Language setting

- The existing global Language dropdown stays. A subtitle is added: *"Used when no app rule overrides it."*
- Behavior unchanged when no app rules exist: `auto` means no `language` field is sent.

## Architecture

### New backend modules

**`src-tauri/src/app_rules.rs`** — pure logic, fully testable, mirrors the shape of `presets.rs`.

```rust
pub struct AppRule {
    pub id: String,                  // uuid
    pub name: String,                // user-facing label, e.g. "VS Code"
    pub exe: Option<String>,         // case-insensitive basename, None for the Default rule
    pub glossary: String,            // freeform Whisper prompt text
    pub language: Option<String>,    // BCP-47-ish code; None = inherit from Default / global
    pub is_default: bool,            // exactly one rule may have this true
}

pub struct AppRulesStore {
    pub rules: Vec<AppRule>,
}

pub struct Resolved {
    pub glossary: String,            // possibly empty
    pub language: Option<String>,    // None = caller falls back to Settings.language
}

impl AppRulesStore {
    pub fn match_exe(&self, exe: &str) -> Option<&AppRule>;        // case-insensitive
    pub fn default_rule(&self) -> Option<&AppRule>;
    pub fn create(&mut self, rule: AppRule) -> Result<String, AppRuleError>;
    pub fn update(&mut self, id: &str, rule: AppRule) -> Result<(), AppRuleError>;
    pub fn delete(&mut self, id: &str) -> Result<(), AppRuleError>;
    pub fn set_default(&mut self, id: &str) -> Result<(), AppRuleError>;
}

pub fn resolve(store: &AppRulesStore, exe: Option<&str>) -> Resolved;
```

Validation in `create` / `update`:
- An `exe` value (case-insensitive) must be unique across the rule list.
- An `is_default: true` rule must have `exe: None`. (And vice-versa: a rule with `exe: None` must be the Default rule.)
- `set_default(id)` flips the chosen rule's `is_default` to true and clears it on all others.

**`src-tauri/src/foreground.rs`** — Win32 wrapper.

```rust
/// Lowercase basename of the foreground window's .exe, or None if the
/// foreground is unknown / Murmel itself.
pub fn focused_exe_name() -> Option<String>;
```

Implementation under `#[cfg(windows)]`:
1. `GetForegroundWindow()` → HWND. If null, return `None`.
2. `GetWindowThreadProcessId(hwnd, &mut pid)`.
3. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)`.
4. `QueryFullProcessImageNameW` → full path. Extract basename, lowercase.
5. If basename equals our own bin name (`whisper.exe`, hard-coded const matching the Cargo bin name), return `None`.

Under `#[cfg(not(windows))]`: stub returns `None` so `cargo check` passes elsewhere.

### Settings integration

`Settings` gains:

```rust
#[serde(default)]
pub app_rules: AppRulesStore,
```

No version bump — this follows the established pattern (e.g. `tts`, `idle_minimize_timeout_ms`). Existing config files without `app_rules` parse cleanly into an empty store, and behavior matches today.

### Pipeline integration

In `pipeline::run_loop`, at the Idle → Recording transition (Clipboard, Streaming, and Live modes alike):

```rust
let exe = crate::foreground::focused_exe_name();
let resolved = crate::app_rules::resolve(&settings.app_rules, exe.as_deref());

let effective_language: Option<String> = resolved.language
    .clone()
    .or_else(|| (settings.language != "auto").then(|| settings.language.clone()));
```

For buffered modes, `effective_language` and the merged prompt are stored in the `ActiveRecording` snapshot and used in `process()`. For Live mode, both are sent in the initial `transcription_session.update`.

The merged Whisper prompt is built per-chunk in `process()`:

```rust
let whisper_prompt: Option<String> = match (&resolved.glossary, &captured) {
    (g, _)        if g.is_empty() && captured.is_none() => None,
    (g, None)                                            => Some(g.clone()),
    (g, Some(c))  if g.is_empty()                        => Some(truncate_for_whisper_prompt(&c.text)),
    (g, Some(c))                                         => Some(format!("{g}\n\n{}", truncate_for_whisper_prompt(&c.text))),
};
```

### STT API change

`stt::transcribe_with_prompt` is extended to also forward the `language` parameter on a per-call basis (today the language is fixed at `Stt` construction time). New signature:

```rust
pub async fn transcribe_with_options(
    &self,
    wav: Vec<u8>,
    prompt: Option<&str>,
    language: Option<&str>,
) -> Result<String, SttError>;
```

`transcribe` and `transcribe_with_prompt` remain as wrappers that pass through `cfg.language` for backwards compatibility with existing callers.

### Realtime API change

In `realtime.rs`, the session-update payload accepts an optional language and prompt:

```rust
pub struct TranscriptionSessionConfig {
    pub model: String,
    pub language: Option<String>,
    pub prompt: Option<String>,
    // ...existing fields (server_vad config, etc.)
}
```

Both fields are placed inside the `input_audio_transcription` object of the `transcription_session.update` message, per the OpenAI Realtime API schema.

### Logging

At recording start, `info!` log line:

```
app rule matched: exe=Some("code.exe") rule=Some("VS Code") language=Some("en") glossary_len=132
```

This is the primary debugging surface when "my term is not being recognised" — the user can grep `murmel.log` to see what was actually sent.

## UI

### New "App Rules" tab

Inserted between **Presets** and **History** in the settings nav. New view: `src/lib/views/AppRules.svelte`.

Layout sketch:

```
┌─ App Rules ──────────────────────────────────────────────┐
│  Each rule auto-applies a glossary and language when     │
│  the matching app is in focus. Whisper recognises terms  │
│  better when written as a natural sentence.              │
│                                                           │
│  ┌─────────────────────────────────────────────────────┐ │
│  │ ★ Default                                  [Edit] [⋮]│ │
│  │   any app · de · 47 chars                            │ │
│  ├─────────────────────────────────────────────────────┤ │
│  │   VS Code                                  [Edit] [⋮]│ │
│  │   Code.exe · en · 132 chars                          │ │
│  ├─────────────────────────────────────────────────────┤ │
│  │   Slack                                    [Edit] [⋮]│ │
│  │   slack.exe · (default lang) · 89 chars              │ │
│  └─────────────────────────────────────────────────────┘ │
│                                                           │
│  [+ Add rule]                                             │
└──────────────────────────────────────────────────────────┘
```

### Add/Edit form (inline expansion, mirroring `Presets.svelte`)

Fields:
- **Name** — free text, e.g. "VS Code" or "Slack — work".
- **Match** — radio buttons:
  - `( ) Default rule (no specific app)` — disabled if another Default already exists for a different rule.
  - `(•) Match by .exe` — followed by:
    - Text field for the .exe basename.
    - Button **"Pick from focused window (3s)"** — on click, starts a 3-second visible countdown, then calls the `foreground_exe` Tauri command and writes the result into the field. The user uses the countdown to focus the target app.
- **Glossary** — `<textarea>`, 4-6 rows. Help text below: *"Tip: Whisper recognises terms better when written as a natural sentence (e.g. 'Häufig erwähnte Namen sind Tom Schöninger und Anna Müller.'). Aim for under ~200 words."*
- **Language** — `<select>`:
  - `(use default)` → `language: None` (inherit from Default rule, then global setting).
  - `Auto-detect` → `"auto"`.
  - `German (de)`, `English (en)`, plus a small set of common codes. (The exact dropdown contents mirror the General-tab Language dropdown.)
- **Test match** button (visible in edit mode for non-default rules) — calls `app_rules_test_match(id)`, displays an inline result: green "matches focused app" or red "does not match (focused: `chrome.exe`)".

### Tauri commands (new)

Registered in `lib.rs::run`'s `tauri::generate_handler!` and exposed via `src/lib/api.ts`:

- `app_rules_list() -> Vec<AppRule>`
- `app_rules_create(name, exe: Option<String>, glossary, language: Option<String>, is_default) -> Result<String>`
- `app_rules_update(id, name, exe, glossary, language, is_default) -> Result<()>`
- `app_rules_delete(id) -> Result<()>`
- `app_rules_set_default(id) -> Result<()>`
- `foreground_exe() -> Option<String>` — reads the current foreground .exe, used by the "Pick" button.
- `app_rules_test_match(id: String) -> bool` — convenience for the inline Test button.

After every mutation, `Settings` is saved to disk and the event `app_rules_changed` is emitted (mirroring `presets_changed`), so any other open window can resync.

### General tab

The existing Language dropdown gains a subtitle: *"Used when no app rule overrides it."* No other change.

## Edge Cases

- **No foreground window** (lock screen, momentary nothing-focused): `focused_exe_name()` returns `None`, only the Default rule applies.
- **Murmel itself focused**: filtered to `None` (user clicked Settings UI then triggered the hotkey from there). Default rule still applies.
- **Foreign / unknown .exe** with no Default rule: nothing is added to the prompt and the global language setting is used. Same behavior as today.
- **Glossary + context together exceed prompt budget**: only the captured-context portion is trimmed by `truncate_for_whisper_prompt` (max 800 chars). The glossary is forwarded as-is. Glossaries longer than ~224 tokens may exceed Whisper's effective limit; the help text warns the user.
- **Concurrent settings edit during recording**: the active recording snapshots `(language, prompt)` at start. UI edits during recording do not affect the in-flight transcription; they take effect on the next recording.
- **Settings migration**: existing `config.json` without `app_rules` deserializes into an empty store via `#[serde(default)]`. No version bump.
- **Duplicate .exe**: `create` / `update` reject case-insensitive duplicates with `AppRuleError::DuplicateExe`. The UI surfaces the error inline.
- **More than one Default**: `set_default(id)` is the only legal way to add a Default; it implicitly clears the flag on any other rule. Direct field manipulation is not exposed via the commands.

## Verification

Per project convention for this feature, no new unit tests are written. After implementation, the user is given a manual smoke-test checklist that exercises:
- New rule creation via "Pick from focused window" (countdown UX, .exe captured correctly).
- Default-rule glossary applied when dictating into an unmapped app.
- App-specific rule glossary + Default-rule glossary concatenated for a mapped app.
- Language override (German vs English) actually changes Whisper's output behavior.
- Live-mode (Realtime) honours both prompt and language.
- Existing functionality (presets, context capture, history) unaffected.
- `cargo test` and `cargo check` still pass against existing tests.

## Out of Scope / Future Work

- Wildcard, regex, or window-title matching.
- Auto-switching the active **preset** based on the focused app.
- Per-rule chunk-level prompts for very long recordings (currently identical across chunks).
- Cross-platform foreground detection.
- Importing / exporting rule sets.
