//! Frame loop: analysis, psy, stereo decision, rate control and stream assembly.

use crate::bands::{sample_rate_index, Layouts};
use crate::bitstream::{self, bitrates, frame_bytes, side_info_bytes, Mode};
use crate::blockswitch;
use crate::filterbank::{Analysis, Subbands};
use crate::mdct::Mdct;
use crate::psy::{self, BandStats, Psy, PsyState};
use crate::quantize::{Coded, Params, Quantizer};
use crate::reservoir::{StreamWriter, RESV_MAX, RESV_MAX_LSF};
use crate::wav::Audio;
use crate::xing::{self, TagInfo, TAG_BYTES};

/// Encoder + decoder delay in samples, measured with a click (DESIGN §9).
pub const TOTAL_LAG: usize = 1057;
/// Decoder delay that ffmpeg adds to the LAME start padding.
const DECODER_DELAY: usize = 529;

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
fn choose_rate(fs_in: u32, cfg: &Config, coded_ch: usize) -> Result<(u32, f64), String> {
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
        return Ok((fs_in, lp)); // rejected by encode_at with a clear message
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

struct ChannelState {
    fb: Analysis,
    prev_sb: Subbands,
    psy: PsyState,
}

/// CBR frame sizes with the padding accumulator.
struct CbrFrames {
    kbps: u32,
    fs: u32,
    rem: u32,
    lsf: bool,
}

impl CbrFrames {
    fn next(&mut self) -> bool {
        let k = if self.lsf { 72_000 } else { 144_000 };
        self.rem += (k * self.kbps) % self.fs;
        if self.rem >= self.fs {
            self.rem -= self.fs;
            true
        } else {
            false
        }
    }
}

/// Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
/// input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
pub const SAMPLE_LIMIT: f32 = 2_097_152.0;

pub fn encode(audio: &Audio, cfg: &Config) -> Result<Encoded, String> {
    if audio.channels.iter().flatten().any(|s| !(s.abs() <= SAMPLE_LIMIT)) {
        let channels = audio
            .channels
            .iter()
            .map(|c| c.iter().map(|&s| if s.is_nan() { 0.0 } else { s.clamp(-SAMPLE_LIMIT, SAMPLE_LIMIT) }).collect())
            .collect();
        return encode(&Audio { sample_rate: audio.sample_rate, channels }, cfg);
    }
    // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer
    // frequency resolution, less overhead per second).
    let coded_ch = if audio.channels.len() == 1 || cfg.channel_mode == ChannelMode::Mono { 1 } else { 2 };
    let (to, lp) = choose_rate(audio.sample_rate, cfg, coded_ch)?;
    if to != audio.sample_rate {
        let cutoff = lp.min(15500.0 * to as f64 / 32000.0);
        let channels = audio
            .channels
            .iter()
            .map(|c| {
                let x: Vec<f64> = c.iter().map(|&s| s as f64).collect();
                crate::resample::resample(&x, audio.sample_rate, to, cutoff).into_iter().map(|s| s as f32).collect()
            })
            .collect();
        let cfg = Config { lowpass: Some(lp), ..cfg.clone() };
        return encode_at(&Audio { sample_rate: to, channels }, &cfg);
    }
    encode_at(audio, &Config { lowpass: Some(lp), ..cfg.clone() })
}

fn encode_at(audio: &Audio, cfg: &Config) -> Result<Encoded, String> {
    let fs = audio.sample_rate;
    let sr = sample_rate_index(fs).ok_or_else(|| {
        format!("sample rate {fs} Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)")
    })?;
    if audio.channels.is_empty() || audio.channels.len() > 2 {
        return Err(format!("{} channels not supported (1 or 2 only)", audio.channels.len()));
    }
    // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    let lsf = sr >= 3;
    let ngr = if lsf { 1 } else { 2 };
    let spf = 576 * ngr;
    let rates = bitrates(lsf);
    let resv_max = if lsf { RESV_MAX_LSF } else { RESV_MAX };
    let cbr_index = match cfg.rate {
        RateMode::Cbr(kbps) => Some(
            rates
                .iter()
                .position(|&b| b == kbps && b != 0)
                .ok_or_else(|| format!("invalid bitrate {kbps} kbps at {fs} Hz"))?,
        ),
        RateMode::Vbr(v) if v > 9 => return Err(format!("invalid VBR quality {v} (0..9)")),
        RateMode::Vbr(_) => None,
    };

    // Coded channels in int16 units.
    let to_f64 = |c: &Vec<f32>| c.iter().map(|&s| s as f64).collect::<Vec<f64>>();
    let (pcm, mode): (Vec<Vec<f64>>, Mode) = if audio.channels.len() == 1 {
        (vec![to_f64(&audio.channels[0])], Mode::Mono)
    } else {
        match cfg.channel_mode {
            ChannelMode::Mono => {
                let (l, r) = (&audio.channels[0], &audio.channels[1]);
                (vec![l.iter().zip(r).map(|(&a, &b)| (a as f64 + b as f64) / 2.0).collect()], Mode::Mono)
            }
            ChannelMode::Stereo => (audio.channels.iter().map(to_f64).collect(), Mode::Stereo),
            ChannelMode::Joint => (audio.channels.iter().map(to_f64).collect(), Mode::Joint),
        }
    };
    let nch = pcm.len();
    let n = pcm[0].len();
    let side_bytes = side_info_bytes(nch, lsf);

    let n_frames = (n + TOTAL_LAG).div_ceil(spf);
    let n_gr = ngr * n_frames;
    let start_pad = TOTAL_LAG - DECODER_DELAY;
    let end_pad = n_frames * spf - start_pad - n;

    let attacks = blockswitch::detect_attacks(&pcm, n_gr + 1);
    let types = blockswitch::block_types(&attacks, n_gr);

    let lowpass = cfg.lowpass.unwrap_or_else(|| default_lowpass(cfg.rate, nch) * crate::tuning::get().lp_scale).min(0.98 * fs as f64 / 2.0);
    let layouts = Layouts::new(sr, fs);
    let mdct = Mdct::new(fs, lowpass, layouts.sfb_short);
    let q_db = match cfg.rate {
        RateMode::Cbr(_) => crate::tuning::get().cbr_q,
        RateMode::Vbr(v) if lsf => VBR_Q_DB_LSF[v as usize] + crate::tuning::get().vbr_base + 15.5 + crate::tuning::get().lsf_q,
        RateMode::Vbr(v) => VBR_Q_DB[v as usize] + crate::tuning::get().vbr_base + 15.5,
    };
    // CBR: the ATH drops at high rates (spare bits go to quiet passages and bands). VBR: a
    // per-level offset (the bits are paid for by a higher Q_DB, which only pays off at V0–V2).
    let ath = match cfg.rate {
        RateMode::Cbr(kbps) => crate::tuning::get().ath_at(kbps as f64 / nch as f64),
        RateMode::Vbr(v) => crate::tuning::get().ath + VBR_ATH_DELTA[v as usize],
    };
    let psy = Psy::new(&layouts, q_db, ath);

    // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
    let tag_index = if cfg.write_tag {
        let mut i = cbr_index.unwrap_or(9);
        while frame_bytes(rates[i], fs, false, lsf) < 4 + side_bytes + TAG_BYTES {
            i += 1;
        }
        Some(i)
    } else {
        None
    };
    let tag_len = tag_index.map_or(0, |i| frame_bytes(rates[i], fs, false, lsf));

    let mut writer = StreamWriter::with_max(tag_len, resv_max);
    let mut chans: Vec<ChannelState> = (0..nch)
        .map(|_| ChannelState { fb: Analysis::new(), prev_sb: [[0.0; 32]; 18], psy: PsyState::default() })
        .collect();
    let mut cbr = cbr_index.map(|i| CbrFrames { kbps: rates[i], fs, rem: 0, lsf });
    let mut min_kbps = u32::MAX;

    let scale = 1.0 / 32768.0;
    let mut pcm_buf = vec![0.0f64; 576];
    for k in 0..n_frames {
        // Analysis and psychoacoustics for all granules of the frame.
        let mut xr = [[[0.0f64; 576]; 2]; 2]; // [gr][ch]
        let mut stats: [Vec<BandStats>; 2] = [Vec::new(), Vec::new()];
        let mut bt = [0u8; 2];
        for gr in 0..ngr {
            let g = ngr * k + gr;
            bt[gr] = types[g];
            for (ch, st) in chans.iter_mut().enumerate() {
                let src = &pcm[ch];
                for (i, v) in pcm_buf.iter_mut().enumerate() {
                    *v = src.get(576 * g + i).map_or(0.0, |&s| s * scale);
                }
                let mut sb = [[0.0; 32]; 18];
                st.fb.granule(&pcm_buf, &mut sb);
                mdct.transform(&st.prev_sb, &sb, bt[gr], &mut xr[gr][ch]);
                st.prev_sb = sb;
                stats[gr].push(psy.analyze(&mut st.psy, layouts.for_block(bt[gr]), &xr[gr][ch]));
                if std::env::var("MP3_DBG_FRAME").ok().and_then(|v| v.parse::<usize>().ok()) == Some(k) {
                    let s = stats[gr].last().unwrap();
                    let f = |v: &Vec<f64>| v.iter().map(|x| format!("{:.1}", 10.0 * (x + 1e-30).log10())).collect::<Vec<_>>().join(" ");
                    eprintln!("gr{gr} ch{ch} bt{:?}\n  en   {}\n  xmin {}", bt[gr], f(&s.en), f(&s.xmin));
                }
            }
        }

        // Stereo decision (per frame).
        let mut ms = false;
        if mode == Mode::Joint {
            let (mut pe_lr, mut pe_ms) = (0.0, 0.0);
            let mut xmin_ms: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
            let mut xr_ms = xr;
            for gr in 0..ngr {
                let layout = layouts.for_block(bt[gr]);
                let [l, r] = &stats[gr][..] else { unreachable!() };
                xmin_ms[gr] = l.xmin.iter().zip(&r.xmin).map(|(a, b)| a.min(*b)).collect();
                for i in 0..576 {
                    let (a, b) = (xr[gr][0][i], xr[gr][1][i]);
                    xr_ms[gr][0][i] = (a + b) * std::f64::consts::FRAC_1_SQRT_2;
                    xr_ms[gr][1][i] = (a - b) * std::f64::consts::FRAC_1_SQRT_2;
                }
                for ch in 0..2 {
                    pe_lr += psy::perceptual_entropy(layout, &stats[gr][ch].en, &stats[gr][ch].xmin);
                    let en = psy::band_energies(layout, &xr_ms[gr][ch]);
                    pe_ms += psy::perceptual_entropy(layout, &en, &xmin_ms[gr]);
                }
            }
            if pe_ms < crate::tuning::get().ms_bias * pe_lr {
                ms = true;
                xr = xr_ms;
                for (st, xm) in stats.iter_mut().zip(xmin_ms.iter()).take(ngr) {
                    for s in st.iter_mut() {
                        s.xmin = xm.clone();
                    }
                }
            }
        }

        // Rate control.
        let r = writer.available();
        let mut coded: Vec<Vec<Coded>> = vec![Vec::new(); ngr];
        let (bitrate_index, padding, slot);
        if let Some(cbr) = cbr.as_mut() {
            padding = cbr.next();
            bitrate_index = cbr_index.unwrap();
            slot = frame_bytes(cbr.kbps, fs, padding, lsf) - 4 - side_bytes;
            let mean_gr = 8 * slot as i64 / ngr as i64;
            let mut resv_bits = 8 * r as i64;
            for gr in 0..ngr {
                let last = gr + 1 == ngr;
                let layout = layouts.for_block(bt[gr]);
                let mut qs: Vec<Quantizer> = (0..nch)
                    .map(|ch| Quantizer::new(layout, bt[gr], &layouts.sfb_long, &xr[gr][ch], &stats[gr][ch].xmin))
                    .collect();
                let ideal: Vec<(Params, i64)> = qs
                    .iter_mut()
                    .map(|q| {
                        let p = q.ideal();
                        let b = q.bits(&p).unwrap() as i64;
                        (p, b)
                    })
                    .collect();
                let need: i64 = ideal.iter().map(|x| x.1).sum();
                let factor = if last { 1.0 } else { crate::tuning::get().resv_frac };
                // The last granule keeps 8 bits back for the byte padding at the end of the frame.
                let grant = need.min(mean_gr + (factor * resv_bits as f64) as i64 - if last { 8 } else { 0 });
                let budgets: Vec<i64> = ideal
                    .iter()
                    .map(|&(_, b)| if need <= grant { b } else { grant * b / need.max(1) }.min(4095))
                    .collect();
                let over = resv_bits + mean_gr - need - 8 * resv_max as i64;
                let mut used = 0i64;
                for (ch, q) in qs.iter_mut().enumerate() {
                    let (p, b) = &ideal[ch];
                    let p = if *b > budgets[ch] {
                        let f = q.fit(p, budgets[ch] as u32);
                        q.outer_loop(&f, budgets[ch] as u32)
                    } else if over > 0 {
                        q.fill(p, (b + over / nch as i64).min(4095) as u32)
                    } else {
                        p.clone()
                    };
                    let c = q.finish(&p);
                    if std::env::var("MP3_DBG_FRAME").ok().and_then(|v| v.parse::<usize>().ok()) == Some(k) {
                        eprintln!("RC gr{gr} ch{ch} resv={resv_bits} need={need} grant={grant} over={over} ideal_gg={} ideal_bits={} budget={} final_gg={} bits={} sf={:?}",
                            ideal[ch].0.gg, ideal[ch].1, budgets[ch], p.gg, c.part2_3_length(), &p.sf[..21]);
                    }
                    used += c.part2_3_length() as i64;
                    coded[gr].push(c);
                }
                resv_bits += mean_gr - used;
            }
            if !lsf {
                apply_scfsi(&mut coded);
            }
        } else {
            let s_max = frame_bytes(rates[14], fs, false, lsf) - 4 - side_bytes;
            let max_bits = (8 * (s_max + r) / (ngr * nch)).min(4095) as u32;
            for gr in 0..ngr {
                let layout = layouts.for_block(bt[gr]);
                for ch in 0..nch {
                    let mut q = Quantizer::new(layout, bt[gr], &layouts.sfb_long, &xr[gr][ch], &stats[gr][ch].xmin);
                    let ideal = q.ideal();
                    let p = q.fit(&ideal, max_bits);
                    // Outer loop only when the budget forced a coarser gain than the ideal.
                    let p = if p.gg != ideal.gg { q.outer_loop(&p, max_bits) } else { p };
                    coded[gr].push(q.finish(&p));
                }
            }
            if !lsf {
                apply_scfsi(&mut coded);
            }
            let bits: usize = coded.iter().flatten().map(|c| c.part2_3_length() as usize).sum();
            let bytes = bits.div_ceil(8);
            bitrate_index = (1..=14)
                .find(|&i| frame_bytes(rates[i], fs, false, lsf) - 4 - side_bytes + r >= bytes)
                .expect("frame exceeds the largest bitrate");
            padding = false;
            slot = frame_bytes(rates[bitrate_index], fs, false, lsf) - 4 - side_bytes;
            min_kbps = min_kbps.min(rates[bitrate_index]);
        }

        let mode_ext = if ms { 2 } else { 0 };
        let mut head = bitstream::header(bitrate_index, sr, padding, mode, mode_ext).to_vec();
        head.extend(bitstream::side_info(r, &coded));
        let main = bitstream::main_data(&coded);
        writer.push_frame(&head, &main, slot);
    }

    let mut bytes = writer.out;
    if let Some(ti) = tag_index {
        let total = bytes.len();
        let header = bitstream::header(ti, sr, false, mode, 0);
        bytes[..4].copy_from_slice(&header);
        let info = TagInfo {
            vbr: cbr_index.is_none(),
            frames: n_frames as u32,
            bytes: total as u32,
            toc: xing::toc(&writer.frame_offsets, total),
            quality: match cfg.rate {
                RateMode::Vbr(v) => v * 10,
                RateMode::Cbr(_) => 0,
            },
            lowpass_hz: lowpass,
            bitrate: match cfg.rate {
                RateMode::Cbr(kbps) => kbps,
                RateMode::Vbr(_) => min_kbps.min(320),
            },
            enc_delay: start_pad as u32,
            padding: end_pad as u32,
            sample_rate: fs,
            music_crc: xing::crc16_arc(&bytes[tag_len..]),
        };
        xing::write_tag(&mut bytes[..tag_len], side_bytes, &info);
    }
    Ok(Encoded { bytes, frames: n_frames, lowpass, sample_rate: fs })
}

/// scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused).
fn apply_scfsi(coded: &mut [Vec<Coded>]) {
    let [g0, g1] = coded else { unreachable!() };
    for (c1, c0) in g1.iter_mut().zip(g0.iter()) {
        c1.apply_scfsi(c0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk the frames of a stream: (ID bit, sample-rate field, frame count).
    fn walk(bytes: &[u8]) -> (u8, u8, usize) {
        let (mut i, mut n, mut id, mut srf) = (0, 0, 0, 0);
        while i < bytes.len() {
            assert_eq!(bytes[i], 0xFF, "sync at {i}");
            id = (bytes[i + 1] >> 3) & 1;
            let lsf = id == 0;
            let (bi, sf, pad) = ((bytes[i + 2] >> 4) as usize, (bytes[i + 2] >> 2) & 3, (bytes[i + 2] >> 1) & 1);
            srf = sf;
            let fs = [[44100, 48000, 32000], [22050, 24000, 16000]][lsf as usize][sf as usize];
            i += frame_bytes(bitrates(lsf)[bi], fs, pad == 1, lsf);
            n += 1;
        }
        assert_eq!(i, bytes.len());
        (id, srf, n)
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
