//! OpenAI Speech (text-to-speech) client and helpers.

/// Splits `text` into chunks each ≤ `max_chars` characters, preferring to
/// break at paragraph (`\n\n`) or sentence-ending punctuation boundaries.
///
/// Falls back to a hard char cut when no boundary is reachable in time.
/// `max_chars` is in *characters*, not bytes — multibyte input is fine.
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
