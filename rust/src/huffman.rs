//! Huffman coding of the quantized spectrum (part3), with an optimal region split.

use crate::bitstream::BitWriter;
use crate::tables::HUFFMAN;
use std::sync::OnceLock;

/// Tables without linbits that may code values up to xlen − 1.
const SMALL: [usize; 13] = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15];
const INF: u32 = 1 << 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HuffInfo {
    /// Number of big-value pairs.
    pub big_values: usize,
    /// Line index after the last count1 quadruple.
    pub count1_end: usize,
    pub table_select: [usize; 3],
    pub region0_count: usize,
    pub region1_count: usize,
    /// Region boundaries in lines (as the decoder derives them, clipped to 2·big_values).
    pub region1_start: usize,
    pub region2_start: usize,
    /// 0 → table 32 (A), 1 → table 33 (B).
    pub count1_table: usize,
    /// Total part3 bits.
    pub bits: u32,
}

/// `[t][x'·16 + y']` = codeword length + sign bits for clamped values x', y' ≤ 15.
fn pair_bits() -> &'static [[u8; 256]; 32] {
    static T: OnceLock<[[u8; 256]; 32]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[255u8; 256]; 32];
        for (tab, row) in t.iter_mut().enumerate().skip(1) {
            let h = &HUFFMAN[tab];
            for x in 0..h.xlen {
                for y in 0..h.xlen {
                    row[x * 16 + y] = h.lens[x * h.xlen + y] + (x > 0) as u8 + (y > 0) as u8;
                }
            }
        }
        t
    })
}

/// Cost of lines [a, b) with every table (INF where the table cannot code them).
/// Returns the maximum value in the range.
fn segment_costs(ix: &[u32], a: usize, b: usize, out: &mut [u32; 32]) -> u32 {
    if a >= b {
        *out = [0; 32];
        return 0;
    }
    *out = [INF; 32];
    let seg = &ix[a..b];
    let max = seg.iter().copied().max().unwrap_or(0);
    if max == 0 {
        out[0] = 0;
    }
    let pb = pair_bits();
    if max <= 15 {
        for &t in SMALL.iter() {
            if max as usize >= HUFFMAN[t].xlen {
                continue;
            }
            let row = &pb[t];
            out[t] = seg.chunks_exact(2).map(|p| row[(p[0] * 16 + p[1]) as usize] as u32).sum();
        }
    }
    let (mut b16, mut b24, mut n15) = (0u32, 0u32, 0u32);
    for p in seg.chunks_exact(2) {
        let (x, y) = (p[0].min(15), p[1].min(15));
        let i = (x * 16 + y) as usize;
        b16 += pb[16][i] as u32;
        b24 += pb[24][i] as u32;
        n15 += (p[0] >= 15) as u32 + (p[1] >= 15) as u32;
    }
    for (t, cost) in out.iter_mut().enumerate().skip(16) {
        let lb = HUFFMAN[t].linbits;
        if max < 15 + (1u32 << lb) {
            *cost = if t < 24 { b16 } else { b24 } + lb * n15;
        }
    }
    max
}

/// Cheapest table for a region with maximum value `max`, given per-table costs.
fn best_table(max: u32, cost: impl Fn(usize) -> u32) -> (usize, u32) {
    if max == 0 {
        return (0, 0);
    }
    let mut best = (0, INF);
    let mut consider = |t: usize| {
        let c = cost(t);
        if c < best.1 {
            best = (t, c);
        }
    };
    // Escape tables (16..31) may also be cheapest for values ≤ 15; INF costs rule out tables
    // that cannot code `max`.
    if max <= 15 {
        SMALL.iter().for_each(|&t| consider(t));
    }
    (16..32).for_each(&mut consider);
    debug_assert!(best.1 < INF);
    best
}

/// Choose big_values / count1 split, region split and tables; count the part3 bits.
/// `short_region0`: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
pub fn analyze(ix: &[u32; 576], block_type: u8, sfb_long: &[usize; 23], short_region0: usize) -> HuffInfo {
    let mut i = 576;
    while i > 1 && ix[i - 1] == 0 && ix[i - 2] == 0 {
        i -= 2;
    }
    let count1_end = i;
    while i > 3 && ix[i - 1] <= 1 && ix[i - 2] <= 1 && ix[i - 3] <= 1 && ix[i - 4] <= 1 {
        i -= 4;
    }
    let big_end = i;

    // count1 region: table A vs table B (fixed 4 bits).
    let (mut ca, mut cb) = (0u32, 0u32);
    let hl32 = HUFFMAN[32].lens;
    for q in ix[big_end..count1_end].chunks_exact(4) {
        let idx = (8 * q[0] + 4 * q[1] + 2 * q[2] + q[3]) as usize;
        let signs = q.iter().sum::<u32>();
        ca += hl32[idx] as u32 + signs;
        cb += 4 + signs;
    }
    let count1_table = (cb < ca) as usize;

    let mut info = HuffInfo {
        big_values: big_end / 2,
        count1_end,
        count1_table,
        ..Default::default()
    };
    let mut costs = [0u32; 32];
    let big_bits;
    if block_type != 0 {
        // Window switching: region0 = lines 0..sfbShort[3]·3 (short) or 0..sfbLong[8]
        // (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
        let r1 = if block_type == 2 { short_region0 } else { sfb_long[8] }.min(big_end);
        let m0 = segment_costs(ix, 0, r1, &mut costs);
        let (t0, c0) = best_table(m0, |t| costs[t]);
        let m1 = segment_costs(ix, r1, big_end, &mut costs);
        let (t1, c1) = best_table(m1, |t| costs[t]);
        info.table_select = [t0, t1, 0];
        info.region1_start = r1;
        info.region2_start = big_end;
        big_bits = c0 + c1;
    } else {
        // Segments = scalefactor bands clipped to the big-values region.
        let nseg = (0..22).take_while(|&s| sfb_long[s] < big_end).count();
        let mut prefix = [[0u32; 23]; 32];
        let mut seg_max = [0u32; 22];
        for s in 0..nseg {
            seg_max[s] = segment_costs(ix, sfb_long[s], sfb_long[s + 1].min(big_end), &mut costs);
            for t in 0..32 {
                prefix[t][s + 1] = prefix[t][s] + costs[t];
            }
        }
        let mut memo = [[None::<(usize, u32)>; 23]; 23];
        let mut region = |a: usize, b: usize| -> (usize, u32) {
            if a >= b {
                return (0, 0);
            }
            *memo[a][b].get_or_insert_with(|| {
                let max = seg_max[a..b].iter().copied().max().unwrap_or(0);
                best_table(max, |t| prefix[t][b] - prefix[t][a])
            })
        };
        let mut best = (u32::MAX, 0, 0, [0usize; 3]);
        for r0 in 0..16 {
            for r1 in 0..8 {
                if r0 + r1 + 2 > 22 {
                    continue;
                }
                let a1 = (r0 + 1).min(nseg);
                let a2 = (r0 + r1 + 2).min(nseg);
                let (t0, c0) = region(0, a1);
                let (t1, c1) = region(a1, a2);
                let (t2, c2) = region(a2, nseg);
                let c = c0 + c1 + c2;
                if c < best.0 {
                    best = (c, r0, r1, [t0, t1, t2]);
                }
            }
        }
        let (c, r0, r1, ts) = best;
        info.table_select = ts;
        info.region0_count = r0;
        info.region1_count = r1;
        info.region1_start = sfb_long[r0 + 1].min(big_end);
        info.region2_start = sfb_long[r0 + r1 + 2].min(big_end);
        big_bits = c;
    }
    info.bits = big_bits + ca.min(cb);
    info
}

fn write_value_extra(bw: &mut BitWriter, v: u32, neg: bool, linbits: u32) {
    if linbits > 0 && v >= 15 {
        bw.put(v - 15, linbits);
    }
    if v != 0 {
        bw.put(neg as u32, 1);
    }
}

/// Write part3 for one granule/channel. `neg[i]` is the sign of line i.
pub fn write(bw: &mut BitWriter, ix: &[u32; 576], neg: &[bool; 576], info: &HuffInfo) {
    let big_end = 2 * info.big_values;
    for i in (0..big_end).step_by(2) {
        let t = if i < info.region1_start {
            info.table_select[0]
        } else if i < info.region2_start {
            info.table_select[1]
        } else {
            info.table_select[2]
        };
        if t == 0 {
            continue;
        }
        let h = &HUFFMAN[t];
        let (x, y) = (ix[i], ix[i + 1]);
        let (xc, yc) = if h.linbits > 0 { (x.min(15), y.min(15)) } else { (x, y) };
        let idx = xc as usize * h.xlen + yc as usize;
        bw.put(h.codes[idx], h.lens[idx] as u32);
        write_value_extra(bw, x, neg[i], h.linbits);
        write_value_extra(bw, y, neg[i + 1], h.linbits);
    }
    let h = &HUFFMAN[32 + info.count1_table];
    for i in (big_end..info.count1_end).step_by(4) {
        let q = &ix[i..i + 4];
        let idx = (8 * q[0] + 4 * q[1] + 2 * q[2] + q[3]) as usize;
        bw.put(h.codes[idx], h.lens[idx] as u32);
        for k in 0..4 {
            if q[k] != 0 {
                bw.put(neg[i + k] as u32, 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::{SFB_LONG, SFB_SHORT};

    /// Tiny deterministic PRNG (xorshift64*).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545F4914F6CDD1D)
        }
        fn below(&mut self, n: u64) -> u32 {
            (self.next() % n) as u32
        }
    }

    struct Reader<'a> {
        data: &'a [u8],
        pos: usize,
    }
    impl Reader<'_> {
        fn bit(&mut self) -> u32 {
            let b = (self.data[self.pos / 8] >> (7 - self.pos % 8)) & 1;
            self.pos += 1;
            b as u32
        }
        fn bits(&mut self, n: u32) -> u32 {
            (0..n).fold(0, |acc, _| (acc << 1) | self.bit())
        }
        /// Brute-force prefix-code decode.
        fn code(&mut self, t: usize) -> usize {
            let h = &HUFFMAN[t];
            let (mut v, mut len) = (0u32, 0u8);
            loop {
                v = (v << 1) | self.bit();
                len += 1;
                if let Some(i) = (0..h.codes.len()).find(|&i| h.lens[i] == len && h.codes[i] == v) {
                    return i;
                }
                assert!(len < 32, "no codeword");
            }
        }
        fn value(&mut self, v: u32, linbits: u32) -> (u32, bool) {
            let mut v = v;
            if linbits > 0 && v == 15 {
                v += self.bits(linbits);
            }
            let neg = v != 0 && self.bit() == 1;
            (v, neg)
        }
    }

    fn decode(data: &[u8], info: &HuffInfo) -> ([u32; 576], [bool; 576]) {
        let mut r = Reader { data, pos: 0 };
        let mut ix = [0u32; 576];
        let mut neg = [false; 576];
        for i in (0..2 * info.big_values).step_by(2) {
            let t = if i < info.region1_start {
                info.table_select[0]
            } else if i < info.region2_start {
                info.table_select[1]
            } else {
                info.table_select[2]
            };
            if t == 0 {
                continue;
            }
            let h = &HUFFMAN[t];
            let idx = r.code(t);
            let (x, y) = ((idx / h.xlen) as u32, (idx % h.xlen) as u32);
            (ix[i], neg[i]) = r.value(x, h.linbits);
            (ix[i + 1], neg[i + 1]) = r.value(y, h.linbits);
        }
        for i in (2 * info.big_values..info.count1_end).step_by(4) {
            let idx = r.code(32 + info.count1_table);
            for k in 0..4 {
                let v = ((idx >> (3 - k)) & 1) as u32;
                ix[i + k] = v;
                neg[i + k] = v != 0 && r.bit() == 1;
            }
        }
        assert_eq!(r.pos as u32, info.bits);
        (ix, neg)
    }

    #[test]
    fn count_matches_written_bits() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        for iter in 0..400 {
            let block_type = (iter % 4) as u8;
            let mut ix = [0u32; 576];
            let mut neg = [false; 576];
            let nz = rng.below(577) as usize;
            let big = [1u64, 2, 4, 16, 40, 300, 8192][rng.below(7) as usize];
            for i in 0..nz {
                // Decaying magnitude with frequency, occasional large values.
                let lim = if i < nz / 2 { big } else { 2 };
                ix[i] = rng.below(lim);
                neg[i] = rng.below(2) == 1;
            }
            let sr = (iter % 9) as usize;
            let info = analyze(&ix, block_type, &SFB_LONG[sr], 3 * SFB_SHORT[sr][3]);
            let mut bw = BitWriter::new();
            write(&mut bw, &ix, &neg, &info);
            assert_eq!(bw.bit_len() as u32, info.bits, "iter {iter}");
            let bytes = bw.into_bytes();
            let (dix, dneg) = decode(&bytes, &info);
            assert_eq!(dix, ix);
            for i in 0..576 {
                if ix[i] != 0 {
                    assert_eq!(dneg[i], neg[i]);
                }
            }
        }
    }
}
