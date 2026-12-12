//! Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
//! to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0.

use crate::bands::{Band, Layout, PRETAB};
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

/// LSF scalefactor partitions (number of scalefactor slots per slen group), ISO 13818-3
/// Table B.6 without intensity stereo: `[table][long = 0 | short = 1]`.
const LSF_NR: [[[usize; 4]; 2]; 3] = [
    [[6, 5, 5, 5], [9, 9, 9, 9]],
    [[6, 5, 7, 3], [9, 9, 12, 6]],
    [[11, 10, 0, 0], [18, 18, 0, 0]],
];
/// Largest slen per partition that each LSF table can signal.
const LSF_MAX_SLEN: [[u32; 4]; 3] = [[4, 4, 3, 3], [4, 4, 3, 0], [3, 2, 0, 0]];

/// Decode an LSF scalefac_compress (0..511, no intensity stereo) into
/// (slen per partition, slots per partition, preflag).
pub fn lsf_slen(c: usize, short: bool) -> ([u32; 4], [usize; 4], bool) {
    let c = c as u32;
    let (t, slen, preflag) = if c < 400 {
        (0, [(c >> 4) / 5, (c >> 4) % 5, (c & 15) >> 2, c & 3], false)
    } else if c < 500 {
        let c = c - 400;
        (1, [(c >> 2) / 5, (c >> 2) % 5, c & 3, 0], false)
    } else {
        let c = c - 500;
        (2, [c / 3, c % 3, 0, 0], true)
    };
    (slen, LSF_NR[t][short as usize], preflag)
}

/// Cheapest LSF scalefactor encoding for the canonical scalefactors `sf` (preflag not applied).
/// Table 2 (which implies preflag) is only tried for long blocks, with pretab subtracted.
/// Returns (scalefac_compress, part2 bits, preflag).
pub fn lsf_scalefactor_compress(sf: &[i32; 39], short: bool) -> (usize, u32, bool) {
    let mut best: Option<(usize, u32, bool)> = None;
    for t in 0..3 {
        if t == 2 && short {
            continue;
        }
        let mut v = *sf;
        if t == 2 {
            if (11..21).any(|b| v[b] < PRETAB[b]) {
                continue;
            }
            for b in 11..21 {
                v[b] -= PRETAB[b];
            }
        }
        let nr = LSF_NR[t][short as usize];
        let mut slen = [0u32; 4];
        let mut slot = 0;
        let mut ok = true;
        for i in 0..4 {
            let m = v[slot..slot + nr[i]].iter().copied().max().unwrap_or(0);
            slot += nr[i];
            slen[i] = bits_needed(m);
            ok &= slen[i] <= LSF_MAX_SLEN[t][i];
        }
        if !ok {
            continue;
        }
        let bits: u32 = (0..4).map(|i| nr[i] as u32 * slen[i]).sum();
        let c = match t {
            0 => (((slen[0] * 5 + slen[1]) << 4) + (slen[2] << 2) + slen[3]) as usize,
            1 => 400 + (((slen[0] * 5 + slen[1]) << 2) + slen[2]) as usize,
            _ => 500 + (slen[0] * 3 + slen[1]) as usize,
        };
        if best.map_or(true, |b| bits < b.1) {
            best = Some((c, bits, t == 2));
        }
    }
    best.expect("scalefactors exceed their limits")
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
    /// End of Huffman region0 in short blocks: 3 · sfbShort[3] (band 3 of window 0).
    fn short_region0(&self) -> usize {
        if self.layout.short { 3 * self.layout.bands[9].lo } else { 36 }
    }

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
        if self.layout.lsf {
            lsf_scalefactor_compress(&p.sf, self.layout.short).1
        } else {
            scalefactor_compress(&p.sf, self.layout.short, &[false; 4]).1
        }
    }

    /// Total bits (part2 + part3) for parameters, or None on overflow.
    pub fn bits(&mut self, p: &Params) -> Option<u32> {
        if !self.quantize(p) {
            return None;
        }
        Some(self.part2_bits(p) + huffman::analyze(&self.ix, self.block_type, self.sfb_long, self.short_region0()).bits)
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

        // Every scalefac_scale / preflag combination meets the mask (rounding only makes steps
        // finer); take the cheapest. Preflag widens the range of bands 11–20 by pretab, which
        // often keeps the finer scalefac_scale = 0 usable.
        let preflags: &[bool] = if self.layout.short || self.layout.lsf { &[false] } else { &[false, true] };
        let mut best: Option<(u32, Params)> = None;
        for scale in [false, true] {
            for &pre in preflags {
                let mut p = self.candidate(&qb, maxq, tail, scale, pre);
                while !self.quantize(&p) && p.gg < 255 {
                    p.gg += 1;
                }
                let bits = self.bits(&p).unwrap_or(u32::MAX);
                if best.as_ref().is_none_or(|(b, _)| bits < *b) {
                    best = Some((bits, p));
                }
            }
        }
        best.unwrap().1
    }

    /// Ideal parameters for one scalefac_scale / preflag choice: gain pinned by the coarsest
    /// band (or lowered until every band's step fits the scalefactor range).
    fn candidate(&self, qb: &[i32], maxq: i32, tail: i32, scale: bool, pre: bool) -> Params {
        let bands = &self.layout.bands;
        let m = if scale { 4 } else { 2 };
        let pt = |b: &crate::bands::Band| if pre { b.pretab } else { 0 };
        let lim = bands
            .iter()
            .zip(qb.iter())
            .filter(|(b, _)| b.sf.is_some())
            .map(|(b, &q)| q + 210 + m * (b.sfmax + pt(b)))
            .min()
            .unwrap_or(i32::MAX);
        let gg = (maxq + 210).min(lim).min(tail).clamp(0, 255);
        let mut p = Params { gg, sf: [0; 39], scalefac_scale: scale, preflag: pre };
        for (b, &q) in bands.iter().zip(qb.iter()) {
            if let Some(s) = b.sf {
                p.sf[s] = (ceil_div(gg - 210 - q, m) - pt(b)).clamp(0, b.sfmax);
            }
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
        let huff = huffman::analyze(&self.ix, self.block_type, self.sfb_long, self.short_region0());
        let mut params = p.clone();
        let (scalefac_compress, part2_bits) = if self.layout.lsf {
            let (c, bits, preflag) = lsf_scalefactor_compress(&p.sf, self.layout.short);
            if preflag {
                // Same step sizes, signalled through pretab.
                debug_assert!(!p.preflag);
                for b in 11..21 {
                    params.sf[b] -= PRETAB[b];
                }
                params.preflag = true;
            }
            (c, bits)
        } else {
            scalefactor_compress(&p.sf, self.layout.short, &[false; 4])
        };
        Coded {
            block_type: self.block_type,
            params,
            ix: self.ix,
            neg: self.neg,
            huff,
            scalefac_compress,
            part2_bits,
            scfsi: [false; 4],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every LSF scalefac_compress value decodes into slens within the table limits, and
    /// re-encoding scalefactors that use exactly those slens yields the same (or a cheaper) code.
    #[test]
    fn lsf_scalefac_compress_round_trip() {
        for short in [false, true] {
            for c in 0..512usize {
                let (slen, nr, preflag) = lsf_slen(c, short);
                assert_eq!(nr.iter().sum::<usize>(), if short { 36 } else { 21 });
                assert_eq!(preflag, c >= 500);
                if preflag && short {
                    continue;
                }
                // Scalefactors at the maximum of each partition (canonical form: pretab added back).
                let mut sf = [0i32; 39];
                let mut slot = 0;
                for i in 0..4 {
                    for _ in 0..nr[i] {
                        sf[slot] = (1 << slen[i]) - 1;
                        if preflag {
                            sf[slot] += PRETAB[slot.min(20)];
                        }
                        slot += 1;
                    }
                }
                let want: u32 = (0..4).map(|i| nr[i] as u32 * slen[i]).sum();
                let (c2, bits, pf2) = lsf_scalefactor_compress(&sf, short);
                assert!(bits <= want, "c={c} short={short}: {bits} > {want}");
                let (slen2, nr2, pf3) = lsf_slen(c2, short);
                assert_eq!(pf2, pf3);
                assert_eq!((0..4).map(|i| nr2[i] as u32 * slen2[i]).sum::<u32>(), bits);
                // The chosen code holds every scalefactor.
                let mut slot = 0;
                for i in 0..4 {
                    for _ in 0..nr2[i] {
                        let v = sf[slot] - if pf2 { PRETAB[slot] } else { 0 };
                        assert!(v >= 0 && v < (1 << slen2[i]), "c={c} -> {c2} slot {slot}");
                        slot += 1;
                    }
                }
                if want == bits && c < 400 {
                    // Table 0 codes are unique for their slens.
                    assert!(c2 == c || c2 >= 400, "c={c} -> {c2}");
                }
            }
        }
    }

    #[test]
    fn lsf_limits_match_mpeg1() {
        // Table 0 holds every scalefactor within the MPEG-1 limits (sfb 0..10 <= 15, 11..20 <= 7).
        let mut sf = [0i32; 39];
        for b in 0..21 {
            sf[b] = if b < 11 { 15 } else { 7 };
        }
        assert_eq!(lsf_scalefactor_compress(&sf, false), (399, 6 * 4 + 5 * 4 + 5 * 3 + 5 * 3, false));
        let mut sf = [0i32; 39];
        for slot in 0..36 {
            sf[slot] = if slot < 18 { 15 } else { 7 };
        }
        assert_eq!(lsf_scalefactor_compress(&sf, true).0, 399);
        // Pretab pattern alone: preflag via table 2 costs nothing.
        let mut sf = [0i32; 39];
        sf[11..21].copy_from_slice(&PRETAB[11..21]);
        assert_eq!(lsf_scalefactor_compress(&sf, false), (500, 0, true));
    }
}
