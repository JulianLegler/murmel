/// USD prices per 1M tokens (input, output) for known chat models.
/// Both `openai/foo` (OpenRouter style) and `foo` (direct OpenAI) match.
fn chat_rate_per_million(model: &str) -> Option<(f32, f32)> {
    // OpenRouter ids carry a vendor prefix; match on the bare model name so
    // `openai/gpt-4o-mini` and `gpt-4o-mini` share one row. DeepSeek keeps its
    // prefix because the bare names would collide with nothing useful.
    let stripped = model.strip_prefix("openai/").unwrap_or(model);
    match stripped {
        "gpt-4o-mini" => Some((0.15, 0.60)),
        "gpt-4o" => Some((2.50, 10.00)),
        "gpt-4-turbo" => Some((10.0, 30.0)),
        "gpt-4" => Some((30.0, 60.0)),
        "gpt-3.5-turbo" => Some((0.50, 1.50)),
        "gpt-4.1-nano" => Some((0.10, 0.40)),
        "gpt-4.1" => Some((2.00, 8.00)),
        "gpt-4.1-mini" => Some((0.40, 1.60)),
        "gpt-5-nano" => Some((0.05, 0.40)),
        "gpt-5-mini" => Some((0.25, 2.00)),
        // OpenRouter-only ids, rates as published on openrouter.ai/models.
        "deepseek/deepseek-v4-flash" => Some((0.07, 0.14)),
        "deepseek/deepseek-v4-pro" => Some((1.17, 2.34)),
        "deepseek/deepseek-v3.2" => Some((0.27, 0.40)),
        "deepseek/deepseek-chat-v3.1" => Some((0.25, 0.95)),
        "google/gemini-2.5-flash-lite" => Some((0.10, 0.40)),
        "google/gemini-2.5-flash" => Some((0.30, 2.50)),
        _ => None,
    }
}

pub fn refine_cost_usd(model: &str, prompt_tokens: u32, completion_tokens: u32) -> Option<f32> {
    let (in_rate, out_rate) = chat_rate_per_million(model)?;
    let cost = (prompt_tokens as f32) * in_rate / 1_000_000.0
        + (completion_tokens as f32) * out_rate / 1_000_000.0;
    Some(cost)
}

/// USD cost for an OpenAI Whisper transcription of `seconds` of audio.
/// $0.006 per minute as of 2026.
pub fn whisper_cost_usd(seconds: f32) -> f32 {
    transcription_cost_usd("whisper-1", seconds, "")
}

/// USD cost for a transcription request, using the providers' simplified
/// per-minute rates from their public pricing pages.
///
///   whisper-1                          : $0.006 / min
///   gpt-4o-transcribe                  : $0.006 / min
///   gpt-4o-mini-transcribe             : $0.003 / min
///   gpt-live-transcribe                : $0.017 / min
///   gpt-transcribe                     : $0.0045 / min
///   voxtral-mini-transcribe-3          : $0.0035 / min (Mistral)
///   voxtral-small-transcribe-3         : $0.004 / min (Mistral)
///   voxtral-mini-transcribe-realtime-3 : $0.008 / min (Mistral)
///
/// `output` is currently unused — it's accepted to leave room for a
/// per-token model later without churning callers.
pub fn transcription_cost_usd(model: &str, seconds: f32, _output: &str) -> f32 {
    let per_min = transcription_per_minute(model);
    (seconds / 60.0) * per_min
}

fn transcription_per_minute(model: &str) -> f32 {
    let stripped = model
        .strip_prefix("openai/")
        .or_else(|| model.strip_prefix("mistral/"))
        .unwrap_or(model);
    match stripped {
        "whisper-1" => 0.006,
        "gpt-4o-transcribe" => 0.006,
        "gpt-4o-mini-transcribe" => 0.003,
        "gpt-live-transcribe" => 0.017,
        "gpt-transcribe" => 0.0045,
        "voxtral-mini-transcribe-3" => 0.0035,
        "voxtral-small-transcribe-3" => 0.004,
        "voxtral-mini-transcribe-realtime-3" => 0.008,
        _ => 0.006,
    }
}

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
