//! Frame loop: analysis, psy, stereo decision, rate control and stream assembly.

use crate::bands::sample_rate_index;
use crate::bitstream::bitrates;
use crate::stream::StreamEncoder;
use crate::wav::Audio;

/// Encoder + decoder delay in samples, measured with a click (DESIGN §9).
pub const TOTAL_LAG: usize = 1057;
/// Decoder delay that ffmpeg adds to the LAME start padding.
pub(crate) const DECODER_DELAY: usize = 529;

#[derive(Clone, Copy, Debug)]
pub enum RateMode {
    Cbr(u32),
    Vbr(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelMode {
    Joint,
    Stereo,
    Mono,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub rate: RateMode,
    pub channel_mode: ChannelMode,
    pub lowpass: Option<f64>,
    pub write_tag: bool,
    /// Force the coded sample rate (input is resampled down to it); None = automatic.
    pub out_rate: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        Config { rate: RateMode::Vbr(2), channel_mode: ChannelMode::Joint, lowpass: None, write_tag: true, out_rate: None }
    }
}

pub struct Encoded {
    pub bytes: Vec<u8>,
    /// Audio frames (excluding the tag frame).
    pub frames: usize,
    pub lowpass: f64,
    /// Coded sample rate.
    pub sample_rate: u32,
}

/// VBR quality offset Q_DB per V level, calibrated so each level's average bitrate on the SQAM
/// holdout matches LAME's (V5..V9 are encoded at 32 kHz). `tuning.vbr_base` shifts all levels.
/// VBR ATH offset relative to `ath` per level: lower at V0–V2, where it gained 0.04–0.08 ODG at
/// equal bitrate (VBR_Q_DB raised to compensate); V3+ measured worse with it.
pub const VBR_ATH_DELTA: [f64; 10] = [-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
pub const VBR_Q_DB: [f64; 10] = [-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8];
/// Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12); V7..V9 calibrated to LAME's bitrates.
pub const VBR_Q_DB_LSF: [f64; 10] = [-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79];

fn default_lowpass(rate: RateMode, nch: usize) -> f64 {
    match rate {
        RateMode::Cbr(kbps) => {
            let per_ch = if nch == 2 { kbps / 2 } else { kbps };
            match per_ch {
                0..=48 => 15000.0,
                49..=56 => 15600.0,
                57..=64 => 17000.0,
                65..=80 => 17500.0,
                81..=96 => 18600.0,
                97..=112 => 19400.0,
                113..=159 => 19700.0,
                _ => 20500.0,
            }
        }
        RateMode::Vbr(v) => {
            [19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0]
                [v.min(9) as usize]
        }
    }
}

/// MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12); None = MPEG-1.
/// CBR by kbps per channel (stereo: kbps/2) up to `tuning.lsf_kbps`; VBR from `tuning.lsf_vbr` up.
fn lsf_choice(rate: RateMode, coded_ch: usize) -> Option<(u32, f64)> {
    let tn = crate::tuning::get();
    match rate {
        RateMode::Cbr(kbps) => {
            let per_ch = if coded_ch == 2 { kbps / 2 } else { kbps };
            if per_ch as f64 > tn.lsf_kbps {
                return None;
            }
            Some(match per_ch {
                0..=8 => (16000, 4000.0),
                9..=16 => (16000, 5500.0),
                17..=24 => (16000, 7000.0),
                25..=32 => (22050, 9000.0),
                _ => (24000, 11000.0),
            })
        }
        RateMode::Vbr(v) => {
            if (v as f64) < tn.lsf_vbr {
                return None;
            }
            Some(if v >= 9 { (16000, 7000.0) } else { (24000, 11000.0) })
        }
    }
}

/// Coded sample rate and lowpass chosen for an input rate (DESIGN §0, §12).
pub(crate) fn choose_rate(fs_in: u32, cfg: &Config, coded_ch: usize) -> Result<(u32, f64), String> {
    let tn = crate::tuning::get();
    let lp_default = default_lowpass(cfg.rate, coded_ch) * tn.lp_scale;
    let lp = cfg.lowpass.unwrap_or(lp_default);
    if let Some(r) = cfg.out_rate {
        if sample_rate_index(r).is_none() || r > fs_in {
            return Err(format!("cannot encode {fs_in} Hz input at {r} Hz"));
        }
        return Ok((r, lp));
    }
    if sample_rate_index(fs_in).is_none() {
        return Ok((fs_in, lp)); // rejected by StreamEncoder::new with a clear message
    }
    // Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
    if let Some((r, lsf_lp)) = lsf_choice(cfg.rate, coded_ch) {
        let lp = cfg.lowpass.unwrap_or(lsf_lp);
        if fs_in > r {
            return Ok((r, lp));
        }
        if fs_in <= 24000 {
            return Ok((fs_in, lp));
        }
    }
    // CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
    if let RateMode::Cbr(kbps) = cfg.rate {
        let in_mpeg1 = bitrates(false).contains(&kbps) && kbps != 0;
        let in_lsf = bitrates(true).contains(&kbps) && kbps != 0;
        if !in_mpeg1 && in_lsf && fs_in > 24000 {
            let r = if kbps >= 144 { 24000 } else { 16000 };
            return Ok((r, lp.min(0.98 * r as f64 / 2.0)));
        }
        if !in_lsf && in_mpeg1 && fs_in < 32000 {
            return Err(format!("{kbps} kbps needs a sample rate of 32 kHz or more"));
        }
    }
    if fs_in > 32000 && lp <= tn.resample_lp {
        return Ok((32000, lp));
    }
    Ok((fs_in, lp))
}

/// Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
/// input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
pub const SAMPLE_LIMIT: f32 = 2_097_152.0;

/// Encodes a whole signal: a wrapper around `StreamEncoder` (all input, `finish`, then the tag
/// frame written over the placeholder), so both give the same bytes.
pub fn encode(audio: &Audio, cfg: &Config) -> Result<Encoded, String> {
    let mut enc = StreamEncoder::new(audio.sample_rate, audio.channels.len(), cfg)?;
    if audio.channels.iter().any(|c| c.len() != audio.channels[0].len()) {
        return Err("channels differ in length".into());
    }
    let channels: Vec<&[f32]> = audio.channels.iter().map(|c| c.as_slice()).collect();
    let mut bytes = enc.encode(&channels);
    bytes.extend(enc.finish());
    if let Some(tag) = enc.tag_frame() {
        bytes[..tag.len()].copy_from_slice(&tag);
    }
    Ok(Encoded { bytes, frames: enc.stats().frames, lowpass: enc.lowpass(), sample_rate: enc.sample_rate() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitstream::frame_bytes;

    /// Walk the frames of a stream: (ID bit, sample-rate field, frame count).
    fn walk(bytes: &[u8]) -> (u8, u8, usize) {
        let (mut i, mut n, mut id, mut srf) = (0, 0, 0, 0);
        while i < bytes.len() {
            assert_eq!((bytes[i], bytes[i + 1] & 0xE0), (0xFF, 0xE0), "sync at {i}");
            let version = (bytes[i + 1] >> 3) & 3; // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
            id = version & 1;
            let lsf = id == 0;
            let (bi, sf, pad) = ((bytes[i + 2] >> 4) as usize, (bytes[i + 2] >> 2) & 3, (bytes[i + 2] >> 1) & 1);
            srf = sf;
            let table = match version { 3 => 0, 2 => 1, 0 => 2, _ => panic!("reserved version at {i}") };
            let fs = [[44100, 48000, 32000], [22050, 24000, 16000], [11025, 12000, 8000]][table][sf as usize];
            i += frame_bytes(bitrates(lsf)[bi], fs, pad == 1, lsf);
            n += 1;
        }
        assert_eq!(i, bytes.len());
        (id, srf, n)
    }

    /// MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples.
    #[test]
    fn mpeg25_streams() {
        for (fs, field) in [(11025, 0u8), (12000, 1), (8000, 2)] {
            for rate in [RateMode::Cbr(8), RateMode::Cbr(16), RateMode::Cbr(64), RateMode::Vbr(4)] {
                for audio in [tone(fs, 1.0), Audio { sample_rate: fs, channels: vec![tone(fs, 1.0).channels.remove(0)] }] {
                    let e = encode(&audio, &Config { rate, ..Config::default() }).unwrap();
                    assert_eq!(e.sample_rate, fs);
                    assert_eq!((e.bytes[1] >> 3) & 3, 0, "version bits");
                    let (_, srf, frames) = walk(&e.bytes);
                    assert_eq!(srf, field);
                    assert_eq!(frames, (fs as usize + 1057).div_ceil(576) + 1); // + tag frame
                }
            }
        }
        // Downsampling to an MPEG-2.5 rate on request.
        let e = encode(&tone(44100, 0.5), &Config { rate: RateMode::Cbr(16), out_rate: Some(8000), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, walk(&e.bytes).1), (8000, 2));
    }

    fn tone(fs: u32, secs: f64) -> Audio {
        let n = (fs as f64 * secs) as usize;
        let ch = |f: f64| (0..n).map(|i| (8000.0 * (2.0 * std::f64::consts::PI * f * i as f64 / fs as f64).sin()) as f32).collect();
        Audio { sample_rate: fs, channels: vec![ch(440.0), ch(1250.0)] }
    }

    #[test]
    fn lsf_streams() {
        for (fs, field) in [(22050, 0), (24000, 1), (16000, 2)] {
            for rate in [RateMode::Cbr(32), RateMode::Cbr(160), RateMode::Cbr(8), RateMode::Vbr(4)] {
                let a = tone(fs, 1.0);
                let e = encode(&a, &Config { rate, out_rate: Some(fs), ..Config::default() }).unwrap();
                assert_eq!(e.sample_rate, fs);
                let (id, srf, frames) = walk(&e.bytes);
                assert_eq!((id, srf), (0, field));
                assert_eq!(frames, e.frames + 1); // + tag frame
                assert_eq!(e.frames, (fs as usize + TOTAL_LAG).div_ceil(576));
                assert_eq!(&e.bytes[4 + 17..4 + 21], if matches!(rate, RateMode::Cbr(_)) { b"Info" } else { b"Xing" });
            }
        }
    }

    #[test]
    fn forced_lsf_resampling() {
        let a = tone(44100, 0.5);
        let cfg = Config { rate: RateMode::Cbr(40), out_rate: Some(24000), ..Config::default() };
        let e = encode(&a, &cfg).unwrap();
        assert_eq!((e.sample_rate, walk(&e.bytes).0), (24000, 0));
        // 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
        assert!(encode(&a, &Config { rate: RateMode::Cbr(320), out_rate: Some(22050), ..Config::default() }).is_err());
        let e = encode(&a, &Config { rate: RateMode::Cbr(8), ..Config::default() }).unwrap();
        assert_eq!(walk(&e.bytes).0, 0);
        // Defaults (DESIGN §12): 32 kbps stereo → 16 kHz, V7 → 24 kHz, 22.05 kHz input at 64 kbps stays.
        let e = encode(&a, &Config { rate: RateMode::Cbr(32), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, e.lowpass), (16000, 5500.0));
        let e = encode(&a, &Config { rate: RateMode::Vbr(7), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, e.lowpass), (24000, 11000.0));
        let e = encode(&tone(22050, 0.5), &Config { rate: RateMode::Cbr(64), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, e.lowpass), (22050, 9000.0));
        // MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate.
        let e = encode(&a, &Config { rate: RateMode::Cbr(128), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, walk(&e.bytes).0), (32000, 1));
        let e = encode(&a, &Config { rate: RateMode::Cbr(192), ..Config::default() }).unwrap();
        assert_eq!((e.sample_rate, walk(&e.bytes).0), (44100, 1));
    }
}
