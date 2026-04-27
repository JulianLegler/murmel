/// USD prices per 1M tokens (input, output) for known chat models.
/// Both `openai/foo` (OpenRouter style) and `foo` (direct OpenAI) match.
fn chat_rate_per_million(model: &str) -> Option<(f32, f32)> {
    let stripped = model.strip_prefix("openai/").unwrap_or(model);
    match stripped {
        "gpt-4o-mini" => Some((0.15, 0.60)),
        "gpt-4o" => Some((2.50, 10.00)),
        "gpt-4-turbo" => Some((10.0, 30.0)),
        "gpt-4" => Some((30.0, 60.0)),
        "gpt-3.5-turbo" => Some((0.50, 1.50)),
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

/// USD cost for a transcription request, using OpenAI's simplified
/// per-minute rates from the public pricing page.
///
///   whisper-1                : $0.006 / min
///   gpt-4o-transcribe        : $0.006 / min
///   gpt-4o-mini-transcribe   : $0.003 / min
///
/// `output` is currently unused — it's accepted to leave room for a
/// per-token model later without churning callers.
pub fn transcription_cost_usd(model: &str, seconds: f32, _output: &str) -> f32 {
    let per_min = transcription_per_minute(model);
    (seconds / 60.0) * per_min
}

fn transcription_per_minute(model: &str) -> f32 {
    let stripped = model.strip_prefix("openai/").unwrap_or(model);
    match stripped {
        "whisper-1" => 0.006,
        "gpt-4o-transcribe" => 0.006,
        "gpt-4o-mini-transcribe" => 0.003,
        _ => 0.006,
    }
}
