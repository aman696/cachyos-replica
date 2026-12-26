//! The one kind of sound that whisper.cpp gets: 16 kHz, one channel, 16 bits. Sound of another kind is refused (a file) or
//! converted (the microphone).

use super::Fail;
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::io::Cursor;

pub const RATE: u32 = 16_000;
pub const MAX_SECS: u32 = 120;
const MAX: usize = (MAX_SECS * RATE) as usize;
/// 0.3 s
const MIN: usize = RATE as usize * 3 / 10;
/// Bytes of the longest file, with room for what some programs write into the header.
pub const FILE_MAX: usize = 2 * MAX + 4096;
const SPEC: WavSpec = WavSpec { channels: 1, sample_rate: RATE, bits_per_sample: 16, sample_format: SampleFormat::Int };

pub fn check_length(samples: usize) -> Result<(), Fail> {
    match samples {
        n if n > MAX => Err(Fail::TooLong),
        n if n < MIN => Err(Fail::Nothing("the recording is too short")),
        _ => Ok(()),
    }
}

/// The samples of a file, if it is exactly what its header says. whisper.cpp never gets the file itself, only a new one with
/// these samples.
pub fn read(data: &[u8]) -> Result<Vec<i16>, Fail> {
    const LIES: Fail = Fail::NotWav("its size is not the one in its header");
    let mut at = Cursor::new(data);
    let mut wav = WavReader::new(&mut at).map_err(|_| Fail::NotWav("the header cannot be read"))?;
    if wav.spec() != SPEC {
        return Err(Fail::NotWav("it has another format"));
    }
    if data.get(4..8).map(|b| b.iter().rev().fold(0, |n, b| n << 8 | *b as usize)) != Some(data.len() - 8) {
        return Err(LIES);
    }
    check_length(wav.len() as usize)?;
    let sound = wav.samples::<i16>().collect::<Result<Vec<_>, _>>().map_err(|_| LIES)?;
    if at.position() as usize != data.len() {
        return Err(LIES);
    }
    Ok(sound)
}

pub fn bytes(sound: &[i16]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::with_capacity(44 + 2 * sound.len()));
    // writing into memory does not fail, and an incomplete file would only be refused by whisper.cpp
    if let Ok(mut w) = WavWriter::new(&mut out, SPEC) {
        let _ = sound.iter().try_for_each(|s| w.write_sample(*s));
        let _ = w.finalize();
    }
    out.into_inner()
}

/// Sound of one channel with `rate` samples a second as 16 kHz. What is too high for 16 kHz is filtered out first, or it
/// would come back as noise at another pitch.
pub fn from_rate(sound: &[f32], rate: u32) -> Vec<i16> {
    let whole = |x: f32| (x.clamp(-1.0, 1.0) * 32767.0).round() as i16; // NaN becomes 0
    if rate == RATE || rate == 0 {
        return sound.iter().map(|x| whole(*x)).collect();
    }
    let (mut g, mut b) = (rate, RATE);
    while b > 0 {
        (g, b) = (b, g % b);
    }
    // sample n of the result is at n * step / parts in `sound`
    let (parts, step) = ((RATE / g) as usize, (rate / g) as usize);
    // a windowed sinc; `cut` in periods per sample of `sound`
    let cut = 0.46 * f64::from(RATE.min(rate)) / f64::from(rate);
    let half = (8.0 / cut).ceil() as usize;
    let filter = |part: usize| -> Vec<f32> {
        let shift = part as f64 / parts as f64;
        let weight = |k: usize| {
            let x = k as f64 - half as f64 - shift;
            let y = std::f64::consts::PI * x;
            let sinc = if x == 0.0 { 2.0 * cut } else { (2.0 * cut * y).sin() / y };
            let z = y / (half + 1) as f64;
            sinc * (0.42 + 0.5 * z.cos() + 0.08 * (2.0 * z).cos())
        };
        let all: Vec<f64> = (0..=2 * half).map(weight).collect();
        let sum: f64 = all.iter().sum();
        all.iter().map(|w| (w / sum) as f32).collect()
    };
    let filters: Vec<Vec<f32>> = (0..parts).map(filter).collect();
    let one = |n: usize| {
        let (at, part) = (n * step / parts, n * step % parts);
        // the filter reaches over both ends, where there is silence
        let skip = half.saturating_sub(at);
        let from = at + skip - half;
        whole(sound[from..].iter().zip(&filters[part][skip..]).map(|(s, w)| s * w).sum())
    };
    (0..sound.len() * parts / step).map(one).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::tone;
    use super::*;

    /// A file with any header.
    fn file(spec: WavSpec, samples: usize) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut w = WavWriter::new(&mut out, spec).unwrap();
        for _ in 0..samples * spec.channels as usize {
            match spec.sample_format {
                SampleFormat::Float => w.write_sample(0.5f32).unwrap(),
                SampleFormat::Int => w.write_sample(100i16).unwrap(),
            }
        }
        w.finalize().unwrap();
        out.into_inner()
    }
    fn why(data: &[u8]) -> String {
        format!("{:?}", read(data).unwrap_err())
    }

    #[test]
    fn only_the_right_kind_of_file_is_taken() {
        let sound: Vec<i16> = (0..8000).map(|n| n as i16).collect();
        assert_eq!(read(&bytes(&sound)).unwrap(), sound);
        assert_eq!(bytes(&sound).len(), 44 + 16_000);
        for spec in [
            WavSpec { sample_rate: 44_100, ..SPEC },
            WavSpec { sample_rate: 8000, ..SPEC },
            WavSpec { channels: 2, ..SPEC },
            WavSpec { bits_per_sample: 24, ..SPEC },
            WavSpec { bits_per_sample: 32, sample_format: SampleFormat::Float, ..SPEC },
        ] {
            assert!(why(&file(spec, 8000)).contains("another format"), "{:?}", spec);
        }
        for junk in [&b""[..], b"RIFF", b"\x1a\x45\xdf\xa3 webm", b"RIFF\x04\0\0\0WAVE", &[0; 64]] {
            assert!(why(junk).contains("header cannot be read"), "{:?}", junk);
        }
    }

    #[test]
    fn a_header_that_lies_is_noticed() {
        let good = bytes(&[100; 8000]);
        let with = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut d = good.clone();
            change(&mut d);
            why(&d)
        };
        let number = |d: &mut Vec<u8>, at: usize, n: u32| d[at..at + 4].copy_from_slice(&n.to_le_bytes());
        for lie in [
            with(&|d| d.truncate(9000)),
            with(&|d| d.extend([0; 100])),
            // both sizes, or only the one of the sound
            with(&|d| {
                d.truncate(12_000);
                number(d, 4, 12_000 - 8);
            }),
            with(&|d| number(d, 40, 12_000)),
            with(&|d| number(d, 40, 20_000)),
            with(&|d| number(d, 4, 5)),
        ] {
            assert!(lie.contains("not the one in its header"), "{}", lie);
        }
        // a length without end: nothing is kept for it in advance
        assert_eq!(with(&|d| number(d, 40, u32::MAX - 1)), "TooLong");
        // no channels, no bits, no bytes per sample: hound must not divide by them
        for at in [22, 32, 34] {
            assert!(with(&|d| d[at..at + 2].fill(0)).contains("header cannot be read"), "{}", at);
        }
    }

    #[test]
    fn too_short_and_too_long() {
        assert!(read(&bytes(&[1; MIN])).is_ok() && read(&bytes(&vec![1; MAX])).is_ok());
        assert!(matches!(read(&bytes(&[1; MIN - 1])), Err(Fail::Nothing(w)) if w.contains("too short")));
        assert_eq!(read(&bytes(&vec![1; MAX + 1])), Err(Fail::TooLong));
        assert!(bytes(&vec![1; MAX]).len() < FILE_MAX);
    }

    /// How loud `hz` is in `sound`, 1 being full, and how loud everything is.
    fn heard(sound: &[i16], hz: f64) -> (f64, f64) {
        let mid = &sound[sound.len() / 4..sound.len() * 3 / 4];
        let turn = |n: usize| std::f64::consts::TAU * hz * n as f64 / f64::from(RATE);
        let sum = |f: fn(f64) -> f64| mid.iter().enumerate().map(|(n, s)| f64::from(*s) / 32767.0 * f(turn(n))).sum::<f64>() * 2.0 / mid.len() as f64;
        let all = (mid.iter().map(|s| (f64::from(*s) / 32767.0).powi(2)).sum::<f64>() * 2.0 / mid.len() as f64).sqrt();
        (sum(f64::sin).hypot(sum(f64::cos)), all)
    }

    #[test]
    fn a_tone_stays_the_same_at_every_rate() {
        for rate in [8000, 11_025, 16_000, 22_050, 44_100, 48_000, 96_000, 192_000] {
            for hz in [200.0, 1000.0, 3000.0] {
                let out = from_rate(&tone(rate, hz, 0.5, 0.5), rate);
                assert!(out.len().abs_diff(8000) <= 1, "{} {}", rate, out.len());
                let (this, all) = heard(&out, hz);
                assert!((this - 0.5).abs() < 0.01 && (all - 0.5).abs() < 0.01, "{} at {}: {} of {}", hz, rate, this, all);
            }
        }
    }

    #[test]
    fn what_is_too_high_does_not_come_back_as_noise() {
        for (rate, hz) in [(48_000, 9500.0), (48_000, 15_000.0), (44_100, 12_000.0), (96_000, 30_000.0)] {
            let (_, all) = heard(&from_rate(&tone(rate, hz, 0.5, 0.9), rate), 1000.0);
            assert!(all < 0.003, "{} at {}: {}", hz, rate, all);
        }
    }

    #[test]
    fn odd_sound_is_no_problem() {
        assert!(from_rate(&[], 48_000).is_empty() && from_rate(&[0.5], 48_000).is_empty());
        assert_eq!(from_rate(&[f32::NAN, 9.0, -9.0], RATE), [0, 32767, -32767]);
        assert_eq!(from_rate(&[1.0; 30], 48_000).len(), 10, "shorter than the filter");
        assert_eq!(from_rate(&[1.0; 10], 0).len(), 10);
    }
}
