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

/// USD cost for a transcription request. For per-minute models (whisper-1)
/// the text is ignored; for token-based models (gpt-4o-(mini-)transcribe)
/// we estimate audio tokens from duration and output tokens from `output`
/// length.
///
/// Reference rates (per 1M tokens / per minute):
///   whisper-1                : $0.006 / min flat
///   gpt-4o-transcribe        : $2.50 in (audio+text), $10  out
///   gpt-4o-mini-transcribe   : $1.25 in (audio+text), $5   out
///
/// Audio is billed at ~25 tokens/sec for the 4o family. Output is billed
/// at the text-token rate; we approximate 1 token ≈ 4 characters.
pub fn transcription_cost_usd(model: &str, seconds: f32, output: &str) -> f32 {
    let stripped = model.strip_prefix("openai/").unwrap_or(model);
    match stripped {
        "whisper-1" => (seconds / 60.0) * 0.006,
        "gpt-4o-transcribe" => token_priced(seconds, output, 2.50, 10.0),
        "gpt-4o-mini-transcribe" => token_priced(seconds, output, 1.25, 5.0),
        _ => (seconds / 60.0) * 0.006,
    }
}

fn token_priced(seconds: f32, output: &str, input_per_m: f32, output_per_m: f32) -> f32 {
    let audio_tokens = seconds * 25.0;
    let output_tokens = (output.chars().count() as f32 / 4.0).ceil();
    audio_tokens * input_per_m / 1_000_000.0 + output_tokens * output_per_m / 1_000_000.0
}
