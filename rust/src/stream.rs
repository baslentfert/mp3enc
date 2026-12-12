//! Streaming encoder (DESIGN §9, Streaming): feed PCM in pieces of any length, get the MP3 bytes
//! that are final so far. `encoder::encode` is a wrapper around it, so both give the same bytes.
//!
//! The frame loop keeps its state between calls and works on a sliding PCM buffer: frame f is
//! encoded once `576·ngr·(f+1) + 160` coded samples are in (its granules plus the look-ahead of
//! attack detection). Memory stays a few frames of PCM plus one offset per frame (Xing TOC).
//!
//! The stream starts with an empty frame when `Config::write_tag` is set; after `finish`,
//! `tag_frame` returns the Xing/Info frame of the same size to write over it.

use crate::bands::{sample_rate_index, Layouts};
use crate::bitstream::{self, bitrates, frame_bytes, side_info_bytes, Mode};
use crate::blockswitch::ATTACK_FLOOR;
use crate::encoder::{choose_rate, ChannelMode, Config, RateMode, DECODER_DELAY, SAMPLE_LIMIT, TOTAL_LAG, VBR_ATH_DELTA, VBR_Q_DB, VBR_Q_DB_LSF};
use crate::filterbank::{Analysis, Subbands};
use crate::mdct::Mdct;
use crate::psy::{self, BandStats, Psy, PsyState};
use crate::quantize::{Coded, Params, Quantizer};
use crate::resample::Resampler;
use crate::reservoir::{StreamWriter, RESV_MAX, RESV_MAX_LSF};
use crate::xing::{self, TagInfo, TAG_BYTES};

/// Counters of a stream so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Audio frames encoded (excluding the tag frame).
    pub frames: usize,
    /// Bytes handed out (incl. the tag placeholder).
    pub bytes: usize,
    /// Samples per channel received, at the coded sample rate.
    pub samples: usize,
    pub short_granules: usize,
    /// Frames coded as mid/side.
    pub ms_frames: usize,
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

/// Pieces longer than this are encoded in parts, so the buffers stay small.
const CHUNK: usize = 1 << 16;
/// The PCM and resampler buffers are trimmed once this much can go (amortizes the move).
const TRIM_MIN: usize = 16384;

pub struct StreamEncoder {
    cfg: Config,
    in_channels: usize,
    /// Coded channels, mode, sample rate and its index.
    nch: usize,
    mode: Mode,
    fs: u32,
    sr: usize,
    /// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    lsf: bool,
    ngr: usize,
    rates: &'static [u32; 15],
    side_bytes: usize,
    resv_max: usize,
    cbr_index: Option<usize>,
    tag_index: Option<usize>,
    tag_len: usize,
    lowpass: f64,
    layouts: Layouts,
    mdct: Mdct,
    psy: Psy,
    dbg_frame: Option<usize>,

    /// One per input channel when the input is resampled (before the mono downmix).
    resamplers: Vec<Resampler>,
    /// Coded PCM (int16 units) from absolute sample `buf_base` on; `avail` samples received.
    buf: Vec<Vec<f64>>,
    buf_base: usize,
    avail: usize,
    /// Attack-detection segment energies (DESIGN §3) from segment `e_base` on, per channel.
    energies: Vec<Vec<f64>>,
    e_base: usize,
    /// Known after `finish`.
    n_frames: Option<usize>,

    chans: Vec<ChannelState>,
    writer: StreamWriter,
    cbr: Option<CbrFrames>,
    min_kbps: u32,
    prev_type: u8,
    pcm_buf: Vec<f64>,

    emitted: usize,
    music_crc: u16,
    finished: bool,
    stats: StreamStats,
}

impl StreamEncoder {
    /// Input `sample_rate` and `channels` (1 or 2); rate choice, resampling, LSF and errors as
    /// `encoder::encode`.
    pub fn new(sample_rate: u32, channels: usize, cfg: &Config) -> Result<StreamEncoder, String> {
        // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer
        // frequency resolution, less overhead per second).
        let coded_ch = if channels == 1 || cfg.channel_mode == ChannelMode::Mono { 1 } else { 2 };
        let (fs, lp) = choose_rate(sample_rate, cfg, coded_ch)?;
        let resamplers = if fs != sample_rate {
            let cutoff = lp.min(15500.0 * fs as f64 / 32000.0);
            (0..channels).map(|_| Resampler::new(sample_rate, fs, cutoff)).collect()
        } else {
            Vec::new()
        };
        let cfg = Config { lowpass: Some(lp), ..cfg.clone() };

        let sr = sample_rate_index(fs).ok_or_else(|| {
            format!("sample rate {fs} Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000; MPEG-2.5: 8000, 11025, 12000)")
        })?;
        if channels == 0 || channels > 2 {
            return Err(format!("{channels} channels not supported (1 or 2 only)"));
        }
        let lsf = sr >= 3;
        let ngr = if lsf { 1 } else { 2 };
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

        let mode = if channels == 1 {
            Mode::Mono
        } else {
            match cfg.channel_mode {
                ChannelMode::Mono => Mode::Mono,
                ChannelMode::Stereo => Mode::Stereo,
                ChannelMode::Joint => Mode::Joint,
            }
        };
        let nch = coded_ch;
        let side_bytes = side_info_bytes(nch, lsf);

        let tn = crate::tuning::get();
        let lowpass = lp.min(0.98 * fs as f64 / 2.0);
        let layouts = Layouts::new(sr, fs);
        let mdct = Mdct::new(fs, lowpass, layouts.sfb_short);
        let q_db = match cfg.rate {
            RateMode::Cbr(_) => tn.cbr_q,
            RateMode::Vbr(v) if lsf => VBR_Q_DB_LSF[v as usize] + tn.vbr_base + 15.5 + tn.lsf_q,
            RateMode::Vbr(v) => VBR_Q_DB[v as usize] + tn.vbr_base + 15.5,
        };
        // CBR: the ATH drops at high rates (spare bits go to quiet passages and bands). VBR: a
        // per-level offset (the bits are paid for by a higher Q_DB, which only pays off at V0–V2).
        let ath = match cfg.rate {
            RateMode::Cbr(kbps) => tn.ath_at(kbps as f64 / nch as f64),
            RateMode::Vbr(v) => tn.ath + VBR_ATH_DELTA[v as usize],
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
        if let Some(ti) = tag_index {
            // The placeholder is an empty frame: header, zero side info and zero main data.
            writer.out[..4].copy_from_slice(&bitstream::header(ti, sr, false, mode, 0));
        }

        Ok(StreamEncoder {
            in_channels: channels,
            nch,
            mode,
            fs,
            sr,
            lsf,
            ngr,
            rates,
            side_bytes,
            resv_max,
            cbr_index,
            tag_index,
            tag_len,
            lowpass,
            layouts,
            mdct,
            psy,
            dbg_frame: std::env::var("MP3_DBG_FRAME").ok().and_then(|v| v.parse::<usize>().ok()),
            resamplers,
            buf: vec![Vec::new(); nch],
            buf_base: 0,
            avail: 0,
            energies: vec![Vec::new(); nch],
            e_base: 0,
            n_frames: None,
            chans: (0..nch)
                .map(|_| ChannelState { fb: Analysis::new(), prev_sb: [[0.0; 32]; 18], psy: PsyState::default() })
                .collect(),
            writer,
            cbr: cbr_index.map(|i| CbrFrames { kbps: rates[i], fs, rem: 0, lsf }),
            min_kbps: u32::MAX,
            prev_type: 0,
            pcm_buf: vec![0.0; 576],
            emitted: 0,
            music_crc: 0,
            finished: false,
            stats: StreamStats::default(),
            cfg,
        })
    }

    /// Coded sample rate (after resampling).
    pub fn sample_rate(&self) -> u32 {
        self.fs
    }

    /// Lowpass in Hz.
    pub fn lowpass(&self) -> f64 {
        self.lowpass
    }

    pub fn stats(&self) -> StreamStats {
        self.stats
    }

    /// Whether `finish` has been called.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Input channel count given to `new`.
    pub fn input_channels(&self) -> usize {
        self.in_channels
    }

    /// Adds samples (int16 units, one slice per input channel, all the same length, any
    /// length incl. 0) and returns the MP3 bytes that are final (possibly none).
    ///
    /// # Panics
    /// After `finish`, or when the slice count differs from the input channel count or the
    /// slices differ in length.
    pub fn encode(&mut self, channels: &[&[f32]]) -> Vec<u8> {
        assert!(!self.finished, "encode after finish");
        assert!(
            channels.len() == self.in_channels && channels.iter().all(|c| c.len() == channels[0].len()),
            "one slice per input channel ({}), equal lengths",
            self.in_channels
        );
        let n = channels[0].len();
        let mut out = Vec::new();
        let mut start = 0;
        while start < n {
            let end = (start + CHUNK).min(n);
            let piece: Vec<&[f32]> = channels.iter().map(|c| &c[start..end]).collect();
            self.append(&piece);
            self.encode_frames();
            out.extend(self.drain());
            start = end;
        }
        out
    }

    /// Encodes the rest (incl. the pipeline lag, padded with zeros) and returns the last bytes.
    ///
    /// # Panics
    /// When called twice.
    pub fn finish(&mut self) -> Vec<u8> {
        assert!(!self.finished, "finish called twice");
        if !self.resamplers.is_empty() {
            let tail: Vec<Vec<f32>> = self.resamplers.iter_mut().map(|r| r.finish().into_iter().map(|s| s as f32).collect()).collect();
            self.append_coded(&tail);
        }
        self.finished = true;
        self.n_frames = Some((self.avail + TOTAL_LAG).div_ceil(576 * self.ngr));
        self.encode_frames();
        self.drain()
    }

    /// The Xing/Info frame with LAME extension to write over the first `len` bytes of the
    /// stream (the empty placeholder frame of the same size); None before `finish` or without
    /// `write_tag`.
    pub fn tag_frame(&self) -> Option<Vec<u8>> {
        let (ti, n_frames) = (self.tag_index?, self.n_frames?);
        let spf = 576 * self.ngr;
        let start_pad = TOTAL_LAG - DECODER_DELAY;
        let end_pad = n_frames * spf - start_pad - self.avail;
        let total = self.emitted;
        let mut frame = vec![0u8; self.tag_len];
        frame[..4].copy_from_slice(&bitstream::header(ti, self.sr, false, self.mode, 0));
        let info = TagInfo {
            vbr: self.cbr_index.is_none(),
            frames: n_frames as u32,
            bytes: total as u32,
            toc: xing::toc(&self.writer.frame_offsets, total),
            quality: match self.cfg.rate {
                RateMode::Vbr(v) => v * 10,
                RateMode::Cbr(_) => 0,
            },
            lowpass_hz: self.lowpass,
            bitrate: match self.cfg.rate {
                RateMode::Cbr(kbps) => kbps,
                RateMode::Vbr(_) => self.min_kbps.min(320),
            },
            enc_delay: start_pad as u32,
            padding: end_pad as u32,
            sample_rate: self.fs,
            music_crc: self.music_crc,
        };
        xing::write_tag(&mut frame, self.side_bytes, &info);
        Some(frame)
    }

    // Input.

    fn append(&mut self, channels: &[&[f32]]) {
        // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer.
        let clamped = channels.iter().map(|c| c.iter().map(|&s| if s.is_nan() { 0.0 } else { s.clamp(-SAMPLE_LIMIT, SAMPLE_LIMIT) }));
        if self.resamplers.is_empty() {
            let x: Vec<Vec<f32>> = clamped.map(|c| c.collect()).collect();
            self.append_coded(&x);
        } else {
            let x: Vec<Vec<f32>> = clamped
                .zip(self.resamplers.iter_mut())
                .map(|(c, r)| {
                    let x: Vec<f64> = c.map(|s| s as f64).collect();
                    r.process(&x).into_iter().map(|s| s as f32).collect()
                })
                .collect();
            self.append_coded(&x);
        }
    }

    /// Appends input-channel PCM at the coded rate (downmixed to mono if needed).
    fn append_coded(&mut self, x: &[Vec<f32>]) {
        if self.nch == 1 && x.len() == 2 {
            let (l, r) = (&x[0], &x[1]);
            self.buf[0].extend(l.iter().zip(r).map(|(&a, &b)| (a as f64 + b as f64) / 2.0));
        } else {
            for (b, c) in self.buf.iter_mut().zip(x) {
                b.extend(c.iter().map(|&s| s as f64));
            }
        }
        self.avail += x[0].len();
        self.stats.samples = self.avail;
    }

    /// Drops PCM and energies that no later frame reads.
    fn trim(&mut self) {
        let g = self.ngr * self.stats.frames;
        // Attack detection reads segments 3g−2 on; segment s starts at 192·s − 608 and its
        // high-pass looks two samples back.
        let first_seg = (3 * g).saturating_sub(2);
        if first_seg > self.e_base {
            let n = (first_seg - self.e_base).min(self.energies[0].len());
            for e in &mut self.energies {
                e.drain(..n);
            }
            self.e_base += n;
        }
        let next_seg = self.e_base + self.energies[0].len();
        let keep = self.avail.min(576 * g).min((192 * next_seg).saturating_sub(608 + 2));
        if keep.saturating_sub(self.buf_base) > TRIM_MIN {
            for b in &mut self.buf {
                b.drain(..keep - self.buf_base);
            }
            self.buf_base = keep;
        }
    }

    // Attack detection (DESIGN §3).

    /// Coded sample `i` (zero outside the signal).
    fn at(&self, ch: usize, i: i64) -> f64 {
        if i >= 0 && (i as usize) < self.avail {
            self.buf[ch][i as usize - self.buf_base]
        } else {
            0.0
        }
    }

    /// Computes the high-passed segment energies up to segment `last`. Segment s covers PCM
    /// `[192s − 608, 192s − 416)`; before `finish` it must be inside the input received.
    fn ensure_energies(&mut self, last: usize) {
        let len = self.avail as i64;
        while self.e_base + self.energies[0].len() <= last {
            let s = self.e_base + self.energies[0].len();
            let start = 192 * s as i64 - 608;
            debug_assert!(self.finished || start + 192 <= len);
            for ch in 0..self.nch {
                let mut sum = 0.0;
                if start < len + 2 {
                    for i in start.max(0)..(start + 192).min(len + 2) {
                        let h = self.at(ch, i) - 2.0 * self.at(ch, i - 1) + self.at(ch, i - 2);
                        sum += h * h;
                    }
                }
                self.energies[ch].push(sum);
            }
        }
    }

    fn energy(&self, ch: usize, s: i64) -> f64 {
        if s < 0 { 0.0 } else { self.energies[ch][s as usize - self.e_base] }
    }

    /// Attack in granule g (OR over channels): segments 3g..3g+3, overlapping the next
    /// granule's region by one.
    fn attack(&mut self, g: usize) -> bool {
        self.ensure_energies(3 * g + 3);
        let ratio = crate::tuning::get().attack_ratio;
        for ch in 0..self.nch {
            for k in 0..4 {
                let s = (3 * g + k) as i64;
                let ek = self.energy(ch, s);
                if ek > ATTACK_FLOOR && ek > ratio * self.energy(ch, s - 1).max(self.energy(ch, s - 2)) {
                    return true;
                }
            }
        }
        false
    }

    // Frames.

    /// Encodes every frame whose input (incl. the attack-detection look-ahead) is in, or,
    /// after `finish`, every remaining frame.
    fn encode_frames(&mut self) {
        let spf = 576 * self.ngr;
        loop {
            let k = self.stats.frames;
            match self.n_frames {
                Some(n) if k >= n => break,
                None if self.avail < spf * (k + 1) + 160 => break,
                _ => {}
            }
            self.encode_frame(k);
            self.stats.frames += 1;
            self.trim();
        }
    }

    /// Takes the final bytes from the writer and keeps the music CRC (everything after the tag frame).
    fn drain(&mut self) -> Vec<u8> {
        let out = self.writer.take(self.finished);
        let skip = self.tag_len.saturating_sub(self.emitted).min(out.len());
        self.music_crc = xing::crc16_arc_update(self.music_crc, &out[skip..]);
        self.emitted += out.len();
        self.stats.bytes = self.emitted;
        out
    }

    fn encode_frame(&mut self, k: usize) {
        let (nch, ngr, fs, lsf) = (self.nch, self.ngr, self.fs, self.lsf);
        let (rates, side_bytes) = (self.rates, self.side_bytes);

        // Block types (DESIGN §3).
        let mut bt = [0u8; 2];
        for (gr, t) in bt.iter_mut().enumerate().take(ngr) {
            let g = ngr * k + gr;
            let prev = self.prev_type;
            *t = if self.attack(g) {
                2
            } else if self.attack(g + 1) {
                if prev == 2 { 2 } else { 1 }
            } else if prev == 2 {
                3
            } else {
                0
            };
            self.prev_type = *t;
            if *t == 2 {
                self.stats.short_granules += 1;
            }
        }

        let layouts = &self.layouts;
        let scale = 1.0 / 32768.0;
        // Analysis and psychoacoustics for all granules of the frame.
        let mut xr = [[[0.0f64; 576]; 2]; 2]; // [gr][ch]
        let mut stats: [Vec<BandStats>; 2] = [Vec::new(), Vec::new()];
        for gr in 0..ngr {
            let g = ngr * k + gr;
            for (ch, st) in self.chans.iter_mut().enumerate() {
                let src = &self.buf[ch];
                for (i, v) in self.pcm_buf.iter_mut().enumerate() {
                    let n = 576 * g + i;
                    *v = if n < self.avail { src[n - self.buf_base] * scale } else { 0.0 };
                }
                let mut sb = [[0.0; 32]; 18];
                st.fb.granule(&self.pcm_buf, &mut sb);
                self.mdct.transform(&st.prev_sb, &sb, bt[gr], &mut xr[gr][ch]);
                st.prev_sb = sb;
                stats[gr].push(self.psy.analyze(&mut st.psy, layouts.for_block(bt[gr]), &xr[gr][ch]));
                if self.dbg_frame == Some(k) {
                    let s = stats[gr].last().unwrap();
                    let f = |v: &Vec<f64>| v.iter().map(|x| format!("{:.1}", 10.0 * (x + 1e-30).log10())).collect::<Vec<_>>().join(" ");
                    eprintln!("gr{gr} ch{ch} bt{:?}\n  en   {}\n  xmin {}", bt[gr], f(&s.en), f(&s.xmin));
                }
            }
        }

        // Stereo decision (per frame).
        let mut ms = false;
        if self.mode == Mode::Joint {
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
                self.stats.ms_frames += 1;
                xr = xr_ms;
                for (st, xm) in stats.iter_mut().zip(xmin_ms.iter()).take(ngr) {
                    for s in st.iter_mut() {
                        s.xmin = xm.clone();
                    }
                }
            }
        }

        // Rate control.
        let r = self.writer.available();
        let mut coded: Vec<Vec<Coded>> = vec![Vec::new(); ngr];
        let (bitrate_index, padding, slot);
        if let Some(cbr) = self.cbr.as_mut() {
            padding = cbr.next();
            bitrate_index = self.cbr_index.unwrap();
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
                let over = resv_bits + mean_gr - need - 8 * self.resv_max as i64;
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
                    if self.dbg_frame == Some(k) {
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
            self.min_kbps = self.min_kbps.min(rates[bitrate_index]);
        }

        let mode_ext = if ms { 2 } else { 0 };
        let mut head = bitstream::header(bitrate_index, self.sr, padding, self.mode, mode_ext).to_vec();
        head.extend(bitstream::side_info(r, &coded));
        let main = bitstream::main_data(&coded);
        self.writer.push_frame(&head, &main, slot);
    }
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
    use crate::encoder::encode;
    use crate::wav::Audio;

    /// Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes
    /// as one call: resampling, LSF, mono downmix, attacks across piece boundaries, no tag.
    #[test]
    fn streaming_matches_whole() {
        let fs = 44100u32;
        let n = fs as usize * 3 / 2;
        // Tones with clicks every 0.3 s (short blocks) and a silent stretch.
        let sig: Vec<Vec<f32>> = [440.0, 1250.0]
            .iter()
            .map(|&f| {
                (0..n)
                    .map(|i| {
                        if i > fs as usize / 2 && i < fs as usize {
                            return 0.0;
                        }
                        let click = if i % (fs as usize * 3 / 10) < 40 { 20000.0 } else { 0.0 };
                        (6000.0 * (2.0 * std::f64::consts::PI * f * i as f64 / fs as f64).sin() + click) as f32
                    })
                    .collect()
            })
            .collect();
        let cfg = |rate, channel_mode, write_tag| Config { rate, channel_mode, write_tag, ..Config::default() };
        let configs = [
            (cfg(RateMode::Vbr(2), ChannelMode::Joint, true), false),
            (cfg(RateMode::Cbr(128), ChannelMode::Joint, true), false), // resampled to 32 kHz
            (cfg(RateMode::Cbr(32), ChannelMode::Joint, true), false),  // LSF 16 kHz
            (cfg(RateMode::Vbr(7), ChannelMode::Mono, true), false),    // downmix + LSF
            (cfg(RateMode::Cbr(320), ChannelMode::Stereo, false), false),
            (Config::default(), true), // mono input
        ];
        let sizes = [0usize, 1, 575, 577, 1152, 4000, 30000];
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for (config, mono) in configs {
            let channels = if mono { vec![sig[0].clone()] } else { sig.clone() };
            let whole = encode(&Audio { sample_rate: fs, channels: channels.clone() }, &config).unwrap();

            let mut stream = StreamEncoder::new(fs, channels.len(), &config).unwrap();
            let (mut out, mut pos) = (Vec::new(), 0);
            while pos < n {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let len = sizes[(seed % sizes.len() as u64) as usize].min(n - pos);
                let piece: Vec<&[f32]> = channels.iter().map(|c| &c[pos..pos + len]).collect();
                out.extend(stream.encode(&piece));
                pos += len;
            }
            out.extend(stream.finish());
            let tag = stream.tag_frame();
            assert_eq!(tag.is_none(), !config.write_tag);
            if let Some(tag) = tag {
                assert_eq!(out[..4], tag[..4], "placeholder header");
                out[..tag.len()].copy_from_slice(&tag);
            }
            assert_eq!(out.len(), whole.bytes.len(), "{config:?}");
            assert!(out == whole.bytes, "{config:?}");
            assert_eq!(stream.stats().frames, whole.frames);
            assert_eq!(stream.stats().bytes, whole.bytes.len());
            assert_eq!(stream.sample_rate(), whole.sample_rate);
        }
    }

    /// Bytes come out while encoding, not only at the end.
    #[test]
    fn streaming_emits_early() {
        let config = Config { rate: RateMode::Cbr(64), ..Config::default() };
        let mut stream = StreamEncoder::new(22050, 1, &config).unwrap();
        let second: Vec<f32> = (0..22050).map(|i| (8000.0 * (i as f64 * 0.1).sin()) as f32).collect();
        let mut early = 0;
        for _ in 0..5 {
            early += stream.encode(&[&second]).len();
        }
        assert!(stream.tag_frame().is_none(), "no tag before finish");
        let rest = stream.finish().len();
        assert!(early > 4 * 8000 * 4 / 5, "early {early}"); // ≈ 64 kbps × 5 s, minus what is still held
        assert_eq!(early + rest, stream.stats().bytes);
    }

    #[test]
    fn errors_match_batch() {
        let a = |fs, ch| Audio { sample_rate: fs, channels: vec![vec![0.0f32; 10]; ch] };
        for (fs, ch, cfg) in [
            (11000, 1, Config::default()),
            (44100, 3, Config::default()),
            (44100, 0, Config::default()),
            (44100, 2, Config { rate: RateMode::Cbr(100), ..Config::default() }),
            (44100, 2, Config { rate: RateMode::Vbr(10), ..Config::default() }),
            (44100, 2, Config { out_rate: Some(48000), ..Config::default() }),
        ] {
            let e = StreamEncoder::new(fs, ch, &cfg).err().expect("error");
            assert_eq!(Some(e), encode(&a(fs, ch), &cfg).err());
        }
    }
}
