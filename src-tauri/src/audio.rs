use hound::{SampleFormat, WavSpec, WavWriter};
use std::io::Cursor;

pub const SAMPLE_RATE: u32 = 16_000;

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

pub fn encode_wav(samples: &[i16]) -> anyhow::Result<Vec<u8>> {
    let spec = WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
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

pub fn duration_ms(samples: &[i16]) -> u32 {
    ((samples.len() as u64 * 1000) / SAMPLE_RATE as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, ms: u32) -> Vec<i16> {
        let n = (SAMPLE_RATE as u64 * ms as u64 / 1000) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / SAMPLE_RATE as f32;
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
        let s = sine(440.0, 100);
        let r = rms(&s);
        assert!((r - 0.354).abs() < 0.02, "got {r}");
    }

    #[test]
    fn wav_starts_with_riff_and_decodes_back() {
        let s = sine(440.0, 50);
        let bytes = encode_wav(&s).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let mut reader = hound::WavReader::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(reader.spec().sample_rate, SAMPLE_RATE);
        assert_eq!(reader.spec().channels, 1);
        let decoded: Vec<i16> = reader.samples::<i16>().map(|x| x.unwrap()).collect();
        assert_eq!(decoded.len(), s.len());
    }

    #[test]
    fn duration_ms_round_trips() {
        assert_eq!(duration_ms(&vec![0i16; 8000]), 500);
    }
}
