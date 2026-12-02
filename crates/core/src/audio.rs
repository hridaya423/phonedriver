//! What a device played, as a number and a file: a WAV and a loudness timeline (decision D490). No speech is read.

use std::f64::consts::PI;

/// What a device played for some seconds: mono 16-bit samples at `rate` Hz.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub rate: u32,
    pub pcm: Vec<i16>,
}

/// What to do with the device's recorder: record for a time, or start and stop it around something else. Only sound
/// that begins after the recorder is open is captured: the device routes a sound to the recorder when it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listen {
    Seconds(u64),
    Start,
    Stop,
}

/// One tenth of a second of the capture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub at: f64,
    pub db: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub seconds: f64,
    pub peak_db: f64,
    pub rms_db: f64,
    pub timeline: Vec<Beat>,
    /// The loudest frequency, when there was sound.
    pub hz: Option<f64>,
    /// Where sound starts and stops, in seconds.
    pub sound: Vec<(f64, f64)>,
}

/// Quieter than this, a tenth of a second is silence: a 16-bit capture's own noise sits far below.
pub const SILENCE_DB: f64 = -60.0;

const FLOOR_DB: f64 = -120.0;

fn db(level: f64) -> f64 {
    if level <= 0.0 {
        FLOOR_DB
    } else {
        (20.0 * level.log10()).max(FLOOR_DB)
    }
}

pub fn analyse(heard: &Heard) -> Analysis {
    let rate = f64::from(heard.rate);
    let samples: Vec<f64> = heard.pcm.iter().map(|s| f64::from(*s) / 32768.0).collect();
    let step = (heard.rate / 10).max(1) as usize;
    let timeline: Vec<Beat> = samples
        .chunks(step)
        .enumerate()
        .map(|(i, w)| {
            let mean = w.iter().map(|s| s * s).sum::<f64>() / w.len() as f64;
            Beat {
                at: i as f64 * step as f64 / rate,
                db: db(mean.sqrt()),
            }
        })
        .collect();
    let peak = samples.iter().fold(0.0_f64, |m, s| m.max(s.abs()));
    let all = samples.iter().map(|s| s * s).sum::<f64>() / samples.len().max(1) as f64;
    let mut sound: Vec<(f64, f64)> = Vec::new();
    let tenth = step as f64 / rate;
    for beat in timeline.iter().filter(|b| b.db > SILENCE_DB) {
        match sound.last_mut() {
            Some(last) if (beat.at - last.1).abs() < 1e-9 => last.1 = beat.at + tenth,
            _ => sound.push((beat.at, beat.at + tenth)),
        }
    }
    let loud = samples_of(&samples, &timeline, step);
    Analysis {
        seconds: samples.len() as f64 / rate,
        peak_db: db(peak),
        rms_db: db(all.sqrt()),
        hz: loud.and_then(|s| dominant(s, rate)),
        timeline,
        sound,
    }
}

fn samples_of<'a>(samples: &'a [f64], timeline: &[Beat], step: usize) -> Option<&'a [f64]> {
    let loudest = timeline
        .iter()
        .enumerate()
        .filter(|(_, b)| b.db > SILENCE_DB)
        .max_by(|a, b| a.1.db.total_cmp(&b.1.db))?
        .0;
    let from = loudest * step;
    let window = 4096.min(samples.len());
    let from = from.min(samples.len() - window);
    Some(&samples[from..from + window])
}

fn dominant(window: &[f64], rate: f64) -> Option<f64> {
    let n = 1usize << window.len().max(1).ilog2();
    if n < 64 {
        return None;
    }
    let mut re: Vec<f64> = (0..n)
        .map(|i| window[i] * (0.5 - 0.5 * (2.0 * PI * i as f64 / (n - 1) as f64).cos()))
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    let power: Vec<f64> = (0..n / 2).map(|k| re[k] * re[k] + im[k] * im[k]).collect();
    let (peak, best) = power
        .iter()
        .enumerate()
        .skip(1)
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    if *best <= 0.0 {
        return None;
    }
    let at = |k: usize| power[k].max(1e-30).ln();
    let shift = if peak > 0 && peak + 1 < power.len() {
        let (a, b, c) = (at(peak - 1), at(peak), at(peak + 1));
        let denominator = a - 2.0 * b + c;
        if denominator == 0.0 {
            0.0
        } else {
            0.5 * (a - c) / denominator
        }
    } else {
        0.0
    };
    Some((peak as f64 + shift) * rate / n as f64)
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * PI / len as f64;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (s, c) = (angle * k as f64).sin_cos();
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

/// A WAV file (mono, 16-bit) of what was heard.
pub fn wav(heard: &Heard) -> Vec<u8> {
    let data = (heard.pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&heard.rate.to_le_bytes());
    out.extend_from_slice(&(heard.rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in &heard.pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// A sine tone, for tests and for a fake device.
pub fn tone(hz: f64, rate: u32, seconds: f64, amplitude: f64) -> Heard {
    let n = (f64::from(rate) * seconds) as usize;
    Heard {
        rate,
        pcm: (0..n)
            .map(|i| {
                (amplitude * 32767.0 * (2.0 * PI * hz * i as f64 / f64::from(rate)).sin()) as i16
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_found_within_a_percent() {
        for hz in [220.0, 440.0, 523.0, 1000.0, 3300.0] {
            let a = analyse(&tone(hz, 16000, 2.0, 0.4));
            let got = a.hz.unwrap();
            assert!((got - hz).abs() / hz < 0.01, "{hz} heard as {got}");
            assert!((a.peak_db - db(0.4)).abs() < 0.2, "{}", a.peak_db);
        }
    }

    #[test]
    fn silence_has_no_frequency_and_no_sound() {
        let a = analyse(&Heard {
            rate: 16000,
            pcm: vec![0; 16000],
        });
        assert_eq!(a.hz, None);
        assert!(a.sound.is_empty());
        assert_eq!(a.peak_db, FLOOR_DB);
        assert_eq!(a.timeline.len(), 10);
    }

    #[test]
    fn a_tone_after_silence_starts_where_it_does() {
        let mut pcm = vec![0i16; 8000];
        pcm.extend(tone(440.0, 16000, 1.0, 0.5).pcm);
        pcm.extend(vec![0i16; 8000]);
        let a = analyse(&Heard { rate: 16000, pcm });
        assert_eq!(a.sound.len(), 1);
        assert!((a.sound[0].0 - 0.5).abs() < 0.11, "{:?}", a.sound);
        assert!((a.sound[0].1 - 1.5).abs() < 0.11, "{:?}", a.sound);
    }

    #[test]
    fn a_wav_has_a_header_and_every_sample() {
        let w = wav(&tone(440.0, 16000, 0.5, 0.5));
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(w.len(), 44 + 8000 * 2);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16000);
    }
}
