//! Scalefactor-band layouts shared by the psychoacoustic model and the quantizer.
//!
//! Long blocks: 22 bands (sfb 0..20 plus the tail band 21 without a scalefactor).
//! Short blocks: 13 bands × 3 windows, indexed `3·s + w`, each a contiguous range of
//! the spectrum in bitstream order (band s, window w).

use crate::tables::{SFB_LONG, SFB_SHORT};

pub const PRETAB: [i32; 21] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2];

#[derive(Clone, Copy, Debug)]
pub struct Band {
    /// Line range in `xr` (bitstream order).
    pub start: usize,
    pub end: usize,
    /// Scalefactor slot (long: sfb, short: 3·sfb + window); `None` for the tail band.
    pub sf: Option<usize>,
    pub sfmax: i32,
    pub pretab: i32,
    pub window: usize,
    /// sfb index (long 0..21, short 0..12).
    pub part: usize,
    /// Line range within one window's spectrum (for frequencies).
    pub lo: usize,
    pub hi: usize,
}

impl Band {
    pub fn width(&self) -> usize {
        self.end - self.start
    }
}

pub struct Layout {
    pub short: bool,
    /// MPEG-2 LSF sample rate (scalefactors coded with the 9-bit scalefac_compress).
    pub lsf: bool,
    pub bands: Vec<Band>,
    /// Frequency spacing of the lines in Hz.
    pub line_hz: f64,
    /// Number of distinct sfb parts (22 long, 13 short).
    pub parts: usize,
}

/// Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
/// (22.05 / 24 / 16 kHz). The header field is `index % 3`, the ID bit `index < 3`.
pub fn sample_rate_index(fs: u32) -> Option<usize> {
    match fs {
        44100 => Some(0),
        48000 => Some(1),
        32000 => Some(2),
        22050 => Some(3),
        24000 => Some(4),
        16000 => Some(5),
        11025 => Some(6),
        12000 => Some(7),
        8000 => Some(8),
        _ => None,
    }
}

impl Layout {
    pub fn long(sr: usize, fs: u32) -> Layout {
        let t = &SFB_LONG[sr];
        let bands = (0..22)
            .map(|b| Band {
                start: t[b],
                end: t[b + 1],
                sf: (b < 21).then_some(b),
                sfmax: if b < 11 { 15 } else { 7 },
                pretab: if b < 21 { PRETAB[b] } else { 0 },
                window: 0,
                part: b,
                lo: t[b],
                hi: t[b + 1],
            })
            .collect();
        Layout { short: false, lsf: sr >= 3, bands, line_hz: fs as f64 / 2.0 / 576.0, parts: 22 }
    }

    pub fn short(sr: usize, fs: u32) -> Layout {
        let t = &SFB_SHORT[sr];
        let mut bands = Vec::with_capacity(39);
        for s in 0..13 {
            let (b0, b1) = (t[s], t[s + 1]);
            let width = b1 - b0;
            for w in 0..3 {
                let start = 3 * b0 + w * width;
                bands.push(Band {
                    start,
                    end: start + width,
                    sf: (s < 12).then_some(3 * s + w),
                    sfmax: if s < 6 { 15 } else { 7 },
                    pretab: 0,
                    window: w,
                    part: s,
                    lo: b0,
                    hi: b1,
                });
            }
        }
        Layout { short: true, lsf: sr >= 3, bands, line_hz: fs as f64 / 2.0 / 192.0, parts: 13 }
    }
}

/// Both layouts for one sample rate.
pub struct Layouts {
    pub long: Layout,
    pub short: Layout,
    pub sfb_long: [usize; 23],
    pub sfb_short: [usize; 14],
}

impl Layouts {
    pub fn new(sr: usize, fs: u32) -> Layouts {
        Layouts {
            long: Layout::long(sr, fs),
            short: Layout::short(sr, fs),
            sfb_long: SFB_LONG[sr],
            sfb_short: SFB_SHORT[sr],
        }
    }

    pub fn for_block(&self, block_type: u8) -> &Layout {
        if block_type == 2 {
            &self.short
        } else {
            &self.long
        }
    }
}
