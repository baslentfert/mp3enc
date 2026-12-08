//! Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
//! to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0.

use crate::bands::{Band, Layout};
use crate::huffman::{self, HuffInfo};
use std::sync::OnceLock;

/// *(tune)* how much noisier (in q steps) the tail band may be than the gain allows.
pub const TAIL_SLACK: i32 = 8;
pub const MAX_IX: u32 = 8191;
const Q_LO: i32 = -210;
const Q_HI: i32 = 45;
/// Lowest q reachable: gg 0 − 210 − 4·(15 + 3).
const Q_TABLE_MIN: i32 = -290;

pub const SLEN1: [u32; 16] = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];
pub const SLEN2: [u32; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3];
/// scfsi groups of long-block scalefactor bands.
pub const SCFSI_GROUPS: [(usize, usize); 4] = [(0, 6), (6, 11), (11, 16), (16, 21)];

struct Pow {
    /// ix^(4/3).
    pow43: Vec<f64>,
    /// 2^(q/4) and 2^(−3q/16), indexed by q − Q_TABLE_MIN.
    step: Vec<f64>,
    inv34: Vec<f64>,
}

fn pow_tables() -> &'static Pow {
    static T: OnceLock<Pow> = OnceLock::new();
    T.get_or_init(|| {
        let pow43 = (0..=MAX_IX).map(|i| (i as f64).powf(4.0 / 3.0)).collect();
        let qs = Q_TABLE_MIN..=Q_HI;
        let step = qs.clone().map(|q| 2f64.powf(q as f64 / 4.0)).collect();
        let inv34 = qs.map(|q| 2f64.powf(-0.1875 * q as f64)).collect();
        Pow { pow43, step, inv34 }
    })
}

/// Quantizer parameters of one granule/channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub gg: i32,
    /// Scalefactors by slot (long: sfb 0..20, short: 3·sfb + window).
    pub sf: [i32; 39],
    pub scalefac_scale: bool,
    pub preflag: bool,
}

impl Params {
    fn m(&self) -> i32 {
        if self.scalefac_scale { 4 } else { 2 }
    }

    /// Quantizer step exponent of a band.
    pub fn q(&self, b: &Band) -> i32 {
        match b.sf {
            Some(s) => self.gg - 210 - self.m() * (self.sf[s] + self.preflag as i32 * b.pretab),
            None => self.gg - 210,
        }
    }
}

/// A fully coded granule/channel.
#[derive(Clone)]
pub struct Coded {
    pub block_type: u8,
    pub params: Params,
    pub ix: [u32; 576],
    pub neg: [bool; 576],
    pub huff: HuffInfo,
    pub scalefac_compress: usize,
    pub part2_bits: u32,
    /// Only meaningful for granule 1.
    pub scfsi: [bool; 4],
}

impl Coded {
    pub fn part2_3_length(&self) -> u32 {
        self.part2_bits + self.huff.bits
    }

    /// Apply scfsi against granule 0 of the same channel (both must be non-short).
    pub fn apply_scfsi(&mut self, gr0: &Coded) {
        if self.block_type == 2 || gr0.block_type == 2 {
            return;
        }
        for (g, &(a, b)) in SCFSI_GROUPS.iter().enumerate() {
            self.scfsi[g] = self.params.sf[a..b] == gr0.params.sf[a..b];
        }
        let (c, bits) = scalefactor_compress(&self.params.sf, false, &self.scfsi);
        self.scalefac_compress = c;
        self.part2_bits = bits;
    }
}

fn bits_needed(v: i32) -> u32 {
    32 - (v.max(0) as u32).leading_zeros()
}

/// Choose scalefac_compress with minimal part2 bits; returns (index, bits).
pub fn scalefactor_compress(sf: &[i32; 39], short: bool, scfsi: &[bool; 4]) -> (usize, u32) {
    let (max1, max2, n1, n2) = if short {
        (sf[..18].iter().max().copied().unwrap_or(0), sf[18..36].iter().max().copied().unwrap_or(0), 18, 18)
    } else {
        let (mut max1, mut max2, mut n1, mut n2) = (0, 0, 0, 0);
        for (g, &(a, b)) in SCFSI_GROUPS.iter().enumerate() {
            if scfsi[g] {
                continue;
            }
            let m = sf[a..b].iter().max().copied().unwrap_or(0);
            if g < 2 {
                max1 = max1.max(m);
                n1 += (b - a) as u32;
            } else {
                max2 = max2.max(m);
                n2 += (b - a) as u32;
            }
        }
        (max1, max2, n1, n2)
    };
    let (need1, need2) = (bits_needed(max1), bits_needed(max2));
    (0..16)
        .filter(|&c| SLEN1[c] >= need1 && SLEN2[c] >= need2)
        .map(|c| (c, n1 * SLEN1[c] + n2 * SLEN2[c]))
        .min_by_key(|&(_, bits)| bits)
        .expect("scalefactors exceed their limits")
}

fn ceil_div(a: i32, m: i32) -> i32 {
    -((-a).div_euclid(m))
}

/// Quantization of one granule/channel spectrum.
pub struct Quantizer<'a> {
    layout: &'a Layout,
    block_type: u8,
    sfb_long: &'a [usize; 23],
    xmin: &'a [f64],
    xabs: [f64; 576],
    x34: [f64; 576],
    neg: [bool; 576],
    ix: [u32; 576],
}

impl<'a> Quantizer<'a> {
    pub fn new(
        layout: &'a Layout,
        block_type: u8,
        sfb_long: &'a [usize; 23],
        xr: &[f64; 576],
        xmin: &'a [f64],
    ) -> Self {
        let mut q = Quantizer {
            layout,
            block_type,
            sfb_long,
            xmin,
            xabs: [0.0; 576],
            x34: [0.0; 576],
            neg: [false; 576],
            ix: [0; 576],
        };
        for i in 0..576 {
            let a = xr[i].abs();
            q.xabs[i] = a;
            q.x34[i] = a.sqrt() * a.sqrt().sqrt(); // |x|^0.75
            q.neg[i] = xr[i] < 0.0;
        }
        q
    }

    /// Quantization noise of a band at step q, or None if some ix > 8191.
    fn band_noise(&self, b: &Band, q: i32) -> Option<f64> {
        let p = pow_tables();
        let k = (q - Q_TABLE_MIN) as usize;
        let (inv, step) = (p.inv34[k], p.step[k]);
        let mut noise = 0.0;
        for i in b.start..b.end {
            let v = self.x34[i] * inv + 0.4054;
            if v >= (MAX_IX + 1) as f64 {
                return None;
            }
            let d = self.xabs[i] - p.pow43[v as usize] * step;
            noise += d * d;
        }
        Some(noise)
    }

    /// Step 1: largest q with noise ≤ xmin and no overflow.
    fn band_q(&self, b: &Band, xmin: f64) -> i32 {
        let en: f64 = self.xabs[b.start..b.end].iter().map(|x| x * x).sum();
        if en <= xmin {
            return Q_HI;
        }
        let max34 = self.x34[b.start..b.end].iter().copied().fold(0.0, f64::max);
        // Smallest q without overflow: max34·2^(−3q/16) + 0.4054 < 8192.
        let mut qmin = ((-((MAX_IX as f64 + 0.5) / max34).log2()) / 0.1875).floor() as i32;
        qmin = qmin.clamp(Q_LO, Q_HI);
        while qmin < Q_HI && self.band_noise(b, qmin).is_none() {
            qmin += 1;
        }
        let ok = |q| self.band_noise(b, q).is_some_and(|n| n <= xmin);
        if !ok(qmin) {
            return qmin;
        }
        if ok(Q_HI) {
            return Q_HI;
        }
        let (mut lo, mut hi) = (qmin, Q_HI);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if ok(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Quantize all lines into `self.ix`; false on overflow.
    fn quantize(&mut self, p: &Params) -> bool {
        let pt = pow_tables();
        for b in &self.layout.bands {
            let q = p.q(b).max(Q_TABLE_MIN);
            let inv = pt.inv34[(q - Q_TABLE_MIN) as usize];
            for i in b.start..b.end {
                let v = self.x34[i] * inv + 0.4054;
                if v >= (MAX_IX + 1) as f64 {
                    return false;
                }
                self.ix[i] = v as u32;
            }
        }
        true
    }

    fn part2_bits(&self, p: &Params) -> u32 {
        scalefactor_compress(&p.sf, self.layout.short, &[false; 4]).1
    }

    /// Total bits (part2 + part3) for parameters, or None on overflow.
    pub fn bits(&mut self, p: &Params) -> Option<u32> {
        if !self.quantize(p) {
            return None;
        }
        Some(self.part2_bits(p) + huffman::analyze(&self.ix, self.block_type, self.sfb_long).bits)
    }

    /// Ideal (noise-shaped) parameters, DESIGN §7 steps 1–4.
    pub fn ideal(&mut self) -> Params {
        let bands = &self.layout.bands;
        let qb: Vec<i32> = bands.iter().zip(self.xmin.iter()).map(|(b, &x)| self.band_q(b, x)).collect();

        // Gain set by the coarsest band that actually needs coding (bands whose energy is
        // below the mask, q = 45, do not pin the gain).
        let mut maxq = i32::MIN;
        let mut tail = i32::MAX;
        let mut any_sf_band = i32::MIN;
        for (b, &q) in bands.iter().zip(qb.iter()) {
            if b.sf.is_some() {
                any_sf_band = any_sf_band.max(q);
                if q < Q_HI {
                    maxq = maxq.max(q);
                }
            } else {
                tail = tail.min(q + 210 + crate::tuning::get().tail_slack);
            }
        }
        if maxq == i32::MIN {
            maxq = any_sf_band;
        }

        let mut p = Params { gg: 0, sf: [0; 39], scalefac_scale: false, preflag: false };
        for scale in [false, true] {
            let m = if scale { 4 } else { 2 };
            let lim = bands
                .iter()
                .zip(qb.iter())
                .filter(|(b, _)| b.sf.is_some())
                .map(|(b, &q)| q + 210 + m * b.sfmax)
                .min()
                .unwrap_or(i32::MAX);
            let gg = (maxq + 210).min(lim).min(tail).clamp(0, 255);
            p = Params { gg, sf: [0; 39], scalefac_scale: scale, preflag: false };
            for (b, &q) in bands.iter().zip(qb.iter()) {
                if let Some(s) = b.sf {
                    p.sf[s] = ceil_div(gg - 210 - q, m).clamp(0, b.sfmax);
                }
            }
            if lim >= maxq + 210 {
                break; // no band needed clamping
            }
        }

        if !self.layout.short && bands[11..21].iter().all(|b| p.sf[b.part] >= b.pretab) {
            for b in &bands[11..21] {
                p.sf[b.part] -= b.pretab;
            }
            p.preflag = true;
        }

        while !self.quantize(&p) && p.gg < 255 {
            p.gg += 1;
        }
        p
    }

    fn feasible(&mut self, p: &Params, max_bits: u32) -> bool {
        self.bits(p).is_some_and(|b| b <= max_bits)
    }

    /// Smallest gg in [lo, hi] with bits ≤ max_bits, given that `hi` is feasible.
    fn search_gg(&mut self, p: &Params, lo: i32, hi: i32, max_bits: u32) -> Params {
        let mut t = p.clone();
        t.gg = lo;
        if self.feasible(&t, max_bits) {
            return t;
        }
        let (mut lo, mut hi) = (lo, hi);
        while hi - lo > 1 {
            t.gg = (lo + hi) / 2;
            if self.feasible(&t, max_bits) {
                hi = t.gg;
            } else {
                lo = t.gg;
            }
        }
        t.gg = hi;
        t
    }

    /// Raise the global gain (sf fixed) until the granule fits `max_bits`.
    pub fn fit(&mut self, p: &Params, max_bits: u32) -> Params {
        if self.feasible(p, max_bits) {
            return p.clone();
        }
        let mut t = p.clone();
        t.gg = 255;
        if !self.feasible(&t, max_bits) {
            // Scalefactors too costly: fall back to flat quantization.
            t = Params { gg: 255, sf: [0; 39], scalefac_scale: false, preflag: false };
            return self.search_gg(&t, 0, 255, max_bits);
        }
        self.search_gg(p, p.gg, 255, max_bits)
    }

    /// Over-noise of a quantization: Σ over bands of max(0, 10·log10(noise / xmin)) in dB,
    /// and the index of the worst band that can still be amplified (sf below its maximum).
    fn over_noise(&mut self, p: &Params) -> (f64, Option<usize>) {
        let mut sum = 0.0;
        let mut worst: Option<(usize, f64)> = None;
        for (i, b) in self.layout.bands.iter().enumerate() {
            let q = p.q(b).clamp(Q_TABLE_MIN, Q_HI);
            let Some(noise) = self.band_noise(b, q) else { continue };
            let ratio = noise / self.xmin[i].max(1e-30);
            if ratio <= 1.0 {
                continue;
            }
            let db = 10.0 * ratio.log10();
            sum += db;
            if let Some(s) = b.sf {
                if p.sf[s] < b.sfmax && worst.map_or(true, |(_, w)| db > w) {
                    worst = Some((s, db));
                }
            }
        }
        (sum, worst.map(|(s, _)| s))
    }

    /// Outer loop (as in ISO/LAME): after the budget fit, amplify the band furthest above its
    /// allowed noise by one scalefactor step, refit the global gain to the budget, and keep the
    /// variant with the least total over-noise. `p` must already fit `max_bits`.
    pub fn outer_loop(&mut self, p: &Params, max_bits: u32) -> Params {
        let iters = crate::tuning::get().outer_iter as usize;
        let mut best = p.clone();
        let (mut best_over, mut worst) = self.over_noise(p);
        let mut cur = p.clone();
        for _ in 0..iters {
            let Some(s) = worst else { break };
            if best_over <= 0.0 {
                break;
            }
            cur.sf[s] += 1;
            if !self.feasible(&{ let mut t = cur.clone(); t.gg = 255; t }, max_bits) {
                break;
            }
            cur = self.search_gg(&cur, cur.gg, 255, max_bits);
            let (over, w) = self.over_noise(&cur);
            worst = w;
            if over < best_over {
                best_over = over;
                best = cur.clone();
            }
        }
        best
    }

    /// Lower the global gain (sf fixed) to use up to `target` bits.
    pub fn fill(&mut self, p: &Params, target: u32) -> Params {
        if !self.feasible(p, target) {
            return self.fit(p, target);
        }
        self.search_gg(p, (p.gg - 60).max(0), p.gg, target)
    }

    /// Final quantization and Huffman analysis.
    pub fn finish(&mut self, p: &Params) -> Coded {
        let ok = self.quantize(p);
        assert!(ok, "finish() called with overflowing parameters");
        let huff = huffman::analyze(&self.ix, self.block_type, self.sfb_long);
        let (scalefac_compress, part2_bits) = scalefactor_compress(&p.sf, self.layout.short, &[false; 4]);
        Coded {
            block_type: self.block_type,
            params: p.clone(),
            ix: self.ix,
            neg: self.neg,
            huff,
            scalefac_compress,
            part2_bits,
            scfsi: [false; 4],
        }
    }
}
