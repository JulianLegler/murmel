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

    /// Like `peek` but returns the full captured text. Used by TTS, which
    /// reads the whole context aloud and must not consume it.
    pub fn peek_text(&self) -> Option<String> {
        self.inner.lock().unwrap().as_ref().map(|c| c.text.clone())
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
    let trimmed_char_count = trimmed.chars().count();
    let head: String = trimmed.chars().take(60).collect();
    let head_char_count = head.chars().count();
    let truncated = (char_count as usize) > trimmed_char_count  // text had a newline → first line shown
        || head_char_count < trimmed_char_count;                // first line itself exceeded 60 chars
    let preview_60 = if truncated {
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
    // Trim from the start to the next whitespace so we don't cut a word in
    // half. Search up to 400 chars in; if no whitespace is found, accept the
    // rough cut.
    if let Some(idx) = tail
        .char_indices()
        .take(400)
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
}
