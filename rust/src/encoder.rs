//! Frame loop: analysis, psy, stereo decision, rate control and stream assembly.

use crate::bands::{sample_rate_index, Layouts};
use crate::bitstream::{self, frame_bytes, side_info_bytes, Mode, BITRATES};
use crate::blockswitch;
use crate::filterbank::{Analysis, Subbands};
use crate::mdct::Mdct;
use crate::psy::{self, BandStats, Psy, PsyState};
use crate::quantize::{Coded, Params, Quantizer};
use crate::reservoir::{StreamWriter, RESV_MAX};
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
}

impl Default for Config {
    fn default() -> Self {
        Config { rate: RateMode::Vbr(2), channel_mode: ChannelMode::Joint, lowpass: None, write_tag: true }
    }
}

pub struct Encoded {
    pub bytes: Vec<u8>,
    /// Audio frames (excluding the tag frame).
    pub frames: usize,
    pub lowpass: f64,
}

/// VBR quality offset Q_DB per V level, calibrated so each level's average bitrate on the SQAM
/// holdout matches LAME's (V5..V9 are encoded at 32 kHz). `tuning.vbr_base` shifts all levels.
pub const VBR_Q_DB: [f64; 10] = [-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, 2.0, 3.4, 5.2, 9.8];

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
}

impl CbrFrames {
    fn next(&mut self) -> bool {
        self.rem += (144_000 * self.kbps) % self.fs;
        if self.rem >= self.fs {
            self.rem -= self.fs;
            true
        } else {
            false
        }
    }
}

pub fn encode(audio: &Audio, cfg: &Config) -> Result<Encoded, String> {
    // Low rates (CBR, and VBR with an equally low lowpass): resample 44.1/48 kHz to 32 kHz
    // first (finer resolution, less overhead).
    {
        let tn = crate::tuning::get();
        let coded_ch = if audio.channels.len() == 1 || cfg.channel_mode == ChannelMode::Mono { 1 } else { 2 };
        let lp = cfg.lowpass.unwrap_or_else(|| default_lowpass(cfg.rate, coded_ch) * tn.lp_scale);
        if audio.sample_rate > 32000 && lp <= tn.resample_lp && sample_rate_index(audio.sample_rate).is_some() {
            let cutoff = lp.min(15500.0);
            let channels = audio
                .channels
                .iter()
                .map(|c| {
                    let x: Vec<f64> = c.iter().map(|&s| s as f64).collect();
                    crate::resample::resample(&x, audio.sample_rate, 32000, cutoff).into_iter().map(|s| s as f32).collect()
                })
                .collect();
            return encode_at(&Audio { sample_rate: 32000, channels }, cfg);
        }
    }
    encode_at(audio, cfg)
}

fn encode_at(audio: &Audio, cfg: &Config) -> Result<Encoded, String> {
    let fs = audio.sample_rate;
    let sr = sample_rate_index(fs)
        .ok_or_else(|| format!("sample rate {fs} Hz not supported (MPEG-1: 32000, 44100, 48000)"))?;
    if audio.channels.is_empty() || audio.channels.len() > 2 {
        return Err(format!("{} channels not supported (1 or 2 only)", audio.channels.len()));
    }
    let cbr_index = match cfg.rate {
        RateMode::Cbr(kbps) => Some(
            BITRATES
                .iter()
                .position(|&b| b == kbps && b != 0)
                .ok_or_else(|| format!("invalid bitrate {kbps} kbps"))?,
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
    let side_bytes = side_info_bytes(nch);

    let n_frames = (n + TOTAL_LAG).div_ceil(1152);
    let n_gr = 2 * n_frames;
    let start_pad = TOTAL_LAG - DECODER_DELAY;
    let end_pad = n_frames * 1152 - start_pad - n;

    let attacks = blockswitch::detect_attacks(&pcm, n_gr + 1);
    let types = blockswitch::block_types(&attacks, n_gr);

    let lowpass = cfg.lowpass.unwrap_or_else(|| default_lowpass(cfg.rate, nch) * crate::tuning::get().lp_scale).min(0.98 * fs as f64 / 2.0);
    let layouts = Layouts::new(sr, fs);
    let mdct = Mdct::new(fs, lowpass, layouts.sfb_short);
    let q_db = match cfg.rate {
        RateMode::Cbr(_) => crate::tuning::get().cbr_q,
        RateMode::Vbr(v) => VBR_Q_DB[v as usize] + crate::tuning::get().vbr_base + 15.5,
    };
    // CBR: the ATH drops at high rates (spare bits go to quiet high bands). VBR keeps the
    // base ATH: there the extra bits must be paid for with more noise everywhere, which
    // measured worse (V2–V4 −0.3…−1.2 ODG at LAME's bitrates).
    let ath = match cfg.rate {
        RateMode::Cbr(kbps) => crate::tuning::get().ath_at(kbps as f64 / nch as f64),
        RateMode::Vbr(_) => crate::tuning::get().ath,
    };
    let psy = Psy::new(&layouts, q_db, ath);

    // Tag frame (frame 0): CBR uses the stream bitrate, VBR 128 kbps; grow if too small.
    let tag_index = if cfg.write_tag {
        let mut i = cbr_index.unwrap_or(9);
        while frame_bytes(BITRATES[i], fs, false) < 4 + side_bytes + TAG_BYTES {
            i += 1;
        }
        Some(i)
    } else {
        None
    };
    let tag_len = tag_index.map_or(0, |i| frame_bytes(BITRATES[i], fs, false));

    let mut writer = StreamWriter::new(tag_len);
    let mut chans: Vec<ChannelState> = (0..nch)
        .map(|_| ChannelState { fb: Analysis::new(), prev_sb: [[0.0; 32]; 18], psy: PsyState::default() })
        .collect();
    let mut cbr = cbr_index.map(|i| CbrFrames { kbps: BITRATES[i], fs, rem: 0 });
    let mut min_kbps = u32::MAX;

    let scale = 1.0 / 32768.0;
    let mut pcm_buf = vec![0.0f64; 576];
    for k in 0..n_frames {
        // Analysis and psychoacoustics for both granules.
        let mut xr = [[[0.0f64; 576]; 2]; 2]; // [gr][ch]
        let mut stats: [Vec<BandStats>; 2] = [Vec::new(), Vec::new()];
        let bt = [types[2 * k], types[2 * k + 1]];
        for gr in 0..2 {
            let g = 2 * k + gr;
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
            for gr in 0..2 {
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
                for (st, xm) in stats.iter_mut().zip(xmin_ms.iter()) {
                    for s in st.iter_mut() {
                        s.xmin = xm.clone();
                    }
                }
            }
        }

        // Rate control.
        let r = writer.available();
        let mut coded: [Vec<Coded>; 2] = [Vec::new(), Vec::new()];
        let (bitrate_index, padding, slot);
        if let Some(cbr) = cbr.as_mut() {
            padding = cbr.next();
            bitrate_index = cbr_index.unwrap();
            slot = frame_bytes(cbr.kbps, fs, padding) - 4 - side_bytes;
            let mean_gr = 4 * slot as i64;
            let mut resv_bits = 8 * r as i64;
            for gr in 0..2 {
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
                let factor = if gr == 0 { crate::tuning::get().resv_frac } else { 1.0 };
                // Granule 1 keeps 8 bits back for the byte padding at the end of the frame.
                let grant = need.min(mean_gr + (factor * resv_bits as f64) as i64 - if gr == 1 { 8 } else { 0 });
                let budgets: Vec<i64> = ideal
                    .iter()
                    .map(|&(_, b)| if need <= grant { b } else { grant * b / need.max(1) }.min(4095))
                    .collect();
                let over = resv_bits + mean_gr - need - 8 * RESV_MAX as i64;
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
            apply_scfsi(&mut coded);
        } else {
            let s320 = frame_bytes(320, fs, false) - 4 - side_bytes;
            let max_bits = (8 * (s320 + r) / (2 * nch)).min(4095) as u32;
            for gr in 0..2 {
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
            apply_scfsi(&mut coded);
            let bits: usize = coded.iter().flatten().map(|c| c.part2_3_length() as usize).sum();
            let bytes = bits.div_ceil(8);
            bitrate_index = (1..=14)
                .find(|&i| frame_bytes(BITRATES[i], fs, false) - 4 - side_bytes + r >= bytes)
                .expect("frame exceeds 320 kbps");
            padding = false;
            slot = frame_bytes(BITRATES[bitrate_index], fs, false) - 4 - side_bytes;
            min_kbps = min_kbps.min(BITRATES[bitrate_index]);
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
    Ok(Encoded { bytes, frames: n_frames, lowpass })
}

/// scfsi for granule 1 of every channel (after quantization; saved bits stay unused).
fn apply_scfsi(coded: &mut [Vec<Coded>; 2]) {
    let [g0, g1] = coded;
    for (c1, c0) in g1.iter_mut().zip(g0.iter()) {
        c1.apply_scfsi(c0);
    }
}
