use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64;
            f * f
        })
        .sum();
    ((sum_sq / samples.len() as f64).sqrt() / i16::MAX as f64) as f32
}

pub fn encode_wav(samples: &[i16], sample_rate: u32, channels: u16) -> anyhow::Result<Vec<u8>> {
    let spec = WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut buf = Cursor::new(Vec::<u8>::new());
    {
        let mut w = WavWriter::new(&mut buf, spec)?;
        for &s in samples {
            w.write_sample(s)?;
        }
        w.finalize()?;
    }
    Ok(buf.into_inner())
}

pub fn duration_ms(samples: &[i16], sample_rate: u32, channels: u16) -> u32 {
    let frames = samples.len() as u64 / channels.max(1) as u64;
    ((frames * 1000) / sample_rate.max(1) as u64) as u32
}

/// Find the lowest-energy 200 ms window in `samples[search_start..search_end]`
/// and return its center. Used to pick chunk boundaries that fall between
/// words instead of mid-syllable. `samples` is mono.
pub fn find_silence_split(
    samples: &[i16],
    sample_rate: u32,
    search_start: usize,
    search_end: usize,
) -> usize {
    let window = (sample_rate / 5) as usize; // 200 ms
    let start = search_start.min(samples.len());
    let end = search_end.min(samples.len()).max(start);
    if end <= start || end - start < window {
        return (start + end) / 2;
    }
    let step = (window / 4).max(1);
    let mut best_pos = start;
    let mut best_energy = u64::MAX;
    let mut pos = start;
    while pos + window <= end {
        let energy: u64 = samples[pos..pos + window]
            .iter()
            .map(|&s| (s as i64 * s as i64) as u64)
            .sum();
        if energy < best_energy {
            best_energy = energy;
            best_pos = pos;
        }
        pos += step;
    }
    best_pos + window / 2
}

/// Split a long mono PCM16 buffer into ~`target_seconds`-long chunks, biased
/// toward silence boundaries within ±`flex_seconds` of each target so words
/// don't get cut. Returns one chunk if the input is already short enough.
pub fn split_for_upload(
    samples: &[i16],
    sample_rate: u32,
    target_seconds: u32,
    flex_seconds: u32,
) -> Vec<Vec<i16>> {
    let target = (sample_rate as usize) * target_seconds as usize;
    if samples.len() <= target {
        return vec![samples.to_vec()];
    }
    let flex = (sample_rate as usize) * flex_seconds as usize;
    let mut out = Vec::new();
    let mut start = 0;
    while start < samples.len() {
        let nominal_end = start + target;
        if nominal_end >= samples.len() {
            out.push(samples[start..].to_vec());
            break;
        }
        let search_start = nominal_end.saturating_sub(flex);
        let search_end = (nominal_end + flex).min(samples.len());
        let split_at = find_silence_split(samples, sample_rate, search_start, search_end);
        let split_at = split_at.max(start + sample_rate as usize); // never tiny chunk
        let split_at = split_at.min(samples.len());
        out.push(samples[start..split_at].to_vec());
        start = split_at;
    }
    out
}

/// Downsample interleaved PCM16 to 16 kHz mono. Whisper internally resamples
/// to 16 kHz anyway, so this is lossless w.r.t. transcription quality and
/// keeps every 5-minute capture comfortably under the 25 MB upload cap.
pub fn to_16k_mono(samples: &[i16], src_rate: u32, channels: u16) -> Vec<i16> {
    if src_rate == 16_000 && channels == 1 {
        return samples.to_vec();
    }
    let frames: Vec<f32> = if channels <= 1 {
        samples.iter().map(|&s| s as f32).collect()
    } else {
        let ch = channels as usize;
        samples
            .chunks_exact(ch)
            .map(|frame| frame.iter().map(|&s| s as f32).sum::<f32>() / ch as f32)
            .collect()
    };
    let ratio = src_rate as f32 / 16_000.0;
    let out_len = (frames.len() as f32 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_pos = i as f32 * ratio;
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(frames.len().saturating_sub(1));
        let frac = src_pos - i0 as f32;
        let v = frames[i0] * (1.0 - frac) + frames[i1] * frac;
        out.push(v.clamp(i16::MIN as f32, i16::MAX as f32) as i16);
    }
    out
}

#[allow(dead_code)]
pub enum LevelEvent {
    Rms(f32),
}

pub struct Recorder {
    _stream: cpal::Stream,
    samples: Arc<Mutex<Vec<i16>>>,
    sample_rate: u32,
    channels: u16,
}

impl Recorder {
    pub fn list_input_devices() -> Vec<String> {
        let host = cpal::default_host();
        host.input_devices()
            .map(|it| it.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default()
    }

    pub fn start(
        device_name: Option<&str>,
        level_tx: mpsc::UnboundedSender<LevelEvent>,
    ) -> anyhow::Result<Self> {
        Self::start_with_chunk_sink(device_name, level_tx, None)
    }

    pub fn start_with_chunk_sink(
        device_name: Option<&str>,
        level_tx: mpsc::UnboundedSender<LevelEvent>,
        chunk_sink: Option<mpsc::UnboundedSender<Vec<i16>>>,
    ) -> anyhow::Result<Self> {
        let host = cpal::default_host();
        let device = match device_name {
            Some(name) => host
                .input_devices()?
                .find(|d| d.name().map(|n| n == name).unwrap_or(false))
                .ok_or_else(|| anyhow::anyhow!("input device not found: {name}"))?,
            None => host
                .default_input_device()
                .ok_or_else(|| anyhow::anyhow!("no default input device"))?,
        };
        let supported = device.default_input_config()?;
        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels();
        tracing::info!(sample_rate, channels, format = ?supported.sample_format(), "using device config");

        let config: cpal::StreamConfig = supported.config();
        let samples = Arc::new(Mutex::new(Vec::<i16>::with_capacity(
            sample_rate as usize * 30 * channels as usize,
        )));
        let samples_w = samples.clone();
        let err_fn = |e| tracing::error!(error = ?e, "cpal stream error");

        let chunk_sink_f32 = chunk_sink.clone();
        let chunk_sink_i16 = chunk_sink.clone();
        let chunk_sink_u16 = chunk_sink;
        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    let mut chunk: Vec<i16> = Vec::with_capacity(data.len());
                    for &v in data {
                        let clamped = v.clamp(-1.0, 1.0);
                        chunk.push((clamped * i16::MAX as f32) as i16);
                    }
                    let r = rms(&chunk);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    samples_w.lock().unwrap().extend_from_slice(&chunk);
                    if let Some(sink) = &chunk_sink_f32 {
                        let _ = sink.send(chunk);
                    }
                },
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    let r = rms(data);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    samples_w.lock().unwrap().extend_from_slice(data);
                    if let Some(sink) = &chunk_sink_i16 {
                        let _ = sink.send(data.to_vec());
                    }
                },
                err_fn,
                None,
            )?,
            cpal::SampleFormat::U16 => device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    let chunk: Vec<i16> = data.iter().map(|&u| (u as i32 - 32768) as i16).collect();
                    let r = rms(&chunk);
                    let _ = level_tx.send(LevelEvent::Rms(r));
                    samples_w.lock().unwrap().extend_from_slice(&chunk);
                    if let Some(sink) = &chunk_sink_u16 {
                        let _ = sink.send(chunk);
                    }
                },
                err_fn,
                None,
            )?,
            other => return Err(anyhow::anyhow!("unsupported sample format: {:?}", other)),
        };
        stream.play()?;
        Ok(Self {
            _stream: stream,
            samples,
            sample_rate,
            channels,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn stop(self) -> Vec<i16> {
        drop(self._stream);
        Arc::try_unwrap(self.samples)
            .map(|m| m.into_inner().unwrap())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, ms: u32, sample_rate: u32) -> Vec<i16> {
        let n = (sample_rate as u64 * ms as u64 / 1000) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                (f32::sin(2.0 * std::f32::consts::PI * freq * t) * (i16::MAX as f32) * 0.5) as i16
            })
            .collect()
    }

    #[test]
    fn rms_of_silence_is_zero() {
        assert_eq!(rms(&vec![0i16; 1000]), 0.0);
    }

    #[test]
    fn rms_of_half_amplitude_sine_about_0_35() {
        let s = sine(440.0, 100, 16_000);
        let r = rms(&s);
        assert!((r - 0.354).abs() < 0.02, "got {r}");
    }

    #[test]
    fn wav_starts_with_riff_and_decodes_back() {
        let s = sine(440.0, 50, 16_000);
        let bytes = encode_wav(&s, 16_000, 1).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let mut reader = hound::WavReader::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);
        let decoded: Vec<i16> = reader.samples::<i16>().map(|x| x.unwrap()).collect();
        assert_eq!(decoded.len(), s.len());
    }

    #[test]
    fn duration_ms_round_trips() {
        // 8000 mono samples at 16kHz = 500ms
        assert_eq!(duration_ms(&vec![0i16; 8000], 16_000, 1), 500);
        // 8000 samples at 16kHz stereo (= 4000 frames) = 250ms
        assert_eq!(duration_ms(&vec![0i16; 8000], 16_000, 2), 250);
    }

    #[test]
    fn split_under_target_returns_one_chunk() {
        let s = vec![1i16; 16_000 * 30]; // 30 s
        let chunks = split_for_upload(&s, 16_000, 60, 5);
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn split_long_buffer_into_multiple_chunks() {
        let s = vec![1i16; 16_000 * 60 * 3]; // 3 minutes
        let chunks = split_for_upload(&s, 16_000, 60, 5);
        assert!(chunks.len() >= 3);
        let total: usize = chunks.iter().map(|c| c.len()).sum();
        assert_eq!(total, s.len());
    }

    #[test]
    fn split_picks_silence_window_when_present() {
        // 60 seconds of constant tone, then 1 second of silence around the 60s mark, then more tone
        let mut s: Vec<i16> = (0..16_000 * 65)
            .map(|i| if (50 * 16_000..51 * 16_000).contains(&i) { 0 } else { 1000 })
            .collect();
        // Force the buffer to be long enough to require a split
        s.extend(vec![1000i16; 16_000 * 60]);
        let chunks = split_for_upload(&s, 16_000, 60, 15);
        // The first chunk should end inside the silent window (around 50 s)
        assert!(chunks[0].len() < 60 * 16_000);
        assert!(chunks[0].len() > 45 * 16_000);
    }
}
