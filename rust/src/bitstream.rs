//! Bit writer, frame header, side information and main data (DESIGN §8).

use crate::huffman;
use crate::quantize::{lsf_slen, Coded, SCFSI_GROUPS, SLEN1, SLEN2};

pub const BITRATES: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
/// MPEG-2 LSF (16 / 22.05 / 24 kHz) bitrates.
pub const BITRATES_LSF: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// Bitrate table of the MPEG version.
pub fn bitrates(lsf: bool) -> &'static [u32; 15] {
    if lsf { &BITRATES_LSF } else { &BITRATES }
}

/// MSB-first bit writer.
#[derive(Default)]
pub struct BitWriter {
    buf: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append the low `bits` bits of `value` (bits ≤ 32).
    pub fn put(&mut self, value: u32, bits: u32) {
        debug_assert!(bits <= 32);
        if bits == 0 {
            return;
        }
        debug_assert!(bits == 32 || value >> bits == 0, "value {value} does not fit {bits} bits");
        self.acc = (self.acc << bits) | (value as u64 & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.buf.push((self.acc >> self.n) as u8);
        }
    }

    pub fn bit_len(&self) -> usize {
        self.buf.len() * 8 + self.n as usize
    }

    /// Bytes written so far, the last one zero-padded.
    pub fn into_bytes(mut self) -> Vec<u8> {
        if self.n > 0 {
            let pad = 8 - self.n;
            self.put(0, pad);
        }
        self.buf
    }
}

/// Channel mode field of the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Stereo = 0,
    Joint = 1,
    Mono = 3,
}

pub fn side_info_bytes(nch: usize, lsf: bool) -> usize {
    match (lsf, nch) {
        (false, 1) => 17,
        (false, _) => 32,
        (true, 1) => 9,
        (true, _) => 17,
    }
}

/// Frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or 72000·kbps/fs (LSF, 576).
pub fn frame_bytes(kbps: u32, fs: u32, padding: bool, lsf: bool) -> usize {
    let k = if lsf { 72_000 } else { 144_000 };
    (k * kbps / fs) as usize + padding as usize
}

/// `sr_index` is the table index from `bands::sample_rate_index` (0..2 MPEG-1, 3..5 MPEG-2 LSF,
/// 6..8 MPEG-2.5).
pub fn header(bitrate_index: usize, sr_index: usize, padding: bool, mode: Mode, mode_ext: u32) -> [u8; 4] {
    let mut bw = BitWriter::new();
    bw.put(0x7FF, 11); // sync
    // Version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
    bw.put([3, 2, 0][sr_index / 3], 2);
    bw.put(1, 2); // layer III
    bw.put(1, 1); // no CRC
    bw.put(bitrate_index as u32, 4);
    bw.put((sr_index % 3) as u32, 2);
    bw.put(padding as u32, 1);
    bw.put(0, 1); // private
    bw.put(mode as u32, 2);
    bw.put(mode_ext, 2);
    bw.put(0, 1); // copyright
    bw.put(1, 1); // original
    bw.put(0, 2); // emphasis
    let b = bw.into_bytes();
    [b[0], b[1], b[2], b[3]]
}

/// Side information for one frame; `gr[g][ch]` (2 granules MPEG-1, 1 granule LSF).
pub fn side_info(main_data_begin: usize, gr: &[Vec<Coded>]) -> Vec<u8> {
    let nch = gr[0].len();
    let lsf = gr.len() == 1;
    let mut bw = BitWriter::new();
    if lsf {
        bw.put(main_data_begin as u32, 8);
        bw.put(0, if nch == 1 { 1 } else { 2 });
    } else {
        bw.put(main_data_begin as u32, 9);
        bw.put(0, if nch == 1 { 5 } else { 3 });
        for c in &gr[1] {
            for &s in &c.scfsi {
                bw.put(s as u32, 1);
            }
        }
    }
    for granule in gr {
        for c in granule {
            let h = &c.huff;
            bw.put(c.part2_3_length(), 12);
            bw.put(h.big_values as u32, 9);
            bw.put(c.params.gg as u32, 8);
            bw.put(c.scalefac_compress as u32, if lsf { 9 } else { 4 });
            if c.block_type != 0 {
                bw.put(1, 1);
                bw.put(c.block_type as u32, 2);
                bw.put(0, 1); // mixed_block_flag
                bw.put(h.table_select[0] as u32, 5);
                bw.put(h.table_select[1] as u32, 5);
                bw.put(0, 9); // subblock_gain[3]
            } else {
                bw.put(0, 1);
                for &t in &h.table_select {
                    bw.put(t as u32, 5);
                }
                bw.put(h.region0_count as u32, 4);
                bw.put(h.region1_count as u32, 3);
            }
            if !lsf {
                bw.put(c.params.preflag as u32, 1); // LSF: implied by scalefac_compress >= 500
            }
            bw.put(c.params.scalefac_scale as u32, 1);
            bw.put(h.count1_table as u32, 1);
        }
    }
    let out = bw.into_bytes();
    debug_assert_eq!(out.len(), side_info_bytes(nch, lsf));
    out
}

/// LSF scalefactors: slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2).
fn write_scalefactors_lsf(bw: &mut BitWriter, c: &Coded) {
    let (slen, nr, _) = lsf_slen(c.scalefac_compress, c.block_type == 2);
    let mut slot = 0;
    for (&n, &bits) in nr.iter().zip(slen.iter()) {
        for _ in 0..n {
            bw.put(c.params.sf[slot] as u32, bits);
            slot += 1;
        }
    }
}

/// Scalefactors (part2) of one granule/channel. `scfsi` is all-false for granule 0.
fn write_scalefactors(bw: &mut BitWriter, c: &Coded, scfsi: &[bool; 4]) {
    let (s1, s2) = (SLEN1[c.scalefac_compress], SLEN2[c.scalefac_compress]);
    let sf = &c.params.sf;
    if c.block_type == 2 {
        for (slot, &v) in sf[..36].iter().enumerate() {
            bw.put(v as u32, if slot < 18 { s1 } else { s2 });
        }
    } else {
        for (g, &(a, b)) in SCFSI_GROUPS.iter().enumerate() {
            if scfsi[g] {
                continue;
            }
            for &v in &sf[a..b] {
                bw.put(v as u32, if g < 2 { s1 } else { s2 });
            }
        }
    }
}

/// Main data of one frame (part2 + part3 for each granule and channel), byte-padded.
pub fn main_data(gr: &[Vec<Coded>]) -> Vec<u8> {
    let lsf = gr.len() == 1;
    let mut bw = BitWriter::new();
    for (g, granule) in gr.iter().enumerate() {
        for c in granule {
            let start = bw.bit_len();
            if lsf {
                write_scalefactors_lsf(&mut bw, c);
            } else {
                let scfsi = if g == 1 { c.scfsi } else { [false; 4] };
                write_scalefactors(&mut bw, c, &scfsi);
            }
            debug_assert_eq!(bw.bit_len() - start, c.part2_bits as usize);
            huffman::write(&mut bw, &c.ix, &c.neg, &c.huff);
            debug_assert_eq!(bw.bit_len() - start, c.part2_3_length() as usize);
        }
    }
    bw.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_writer() {
        let mut bw = BitWriter::new();
        bw.put(1, 1);
        bw.put(0, 2);
        bw.put(0b10101, 5);
        bw.put(0xABCD, 16);
        bw.put(0xFFFF_FFFF, 32);
        bw.put(0b11, 3);
        assert_eq!(bw.bit_len(), 59);
        assert_eq!(bw.into_bytes(), vec![0x95, 0xAB, 0xCD, 0xFF, 0xFF, 0xFF, 0xFF, 0x60]);
    }

    #[test]
    fn header_bits() {
        // 128 kbps, 44.1 kHz, joint stereo, MS.
        assert_eq!(header(9, 0, false, Mode::Joint, 2), [0xFF, 0xFB, 0x90, 0x64]);
        // LSF: 32 kbps (index 4), 22.05 kHz (table 3 -> field 0), padding, joint stereo, MS.
        assert_eq!(header(4, 3, true, Mode::Joint, 2), [0xFF, 0xF3, 0x42, 0x64]);
        // 64 kbps at 24 kHz (field 1), mono; 8 kbps at 16 kHz (field 2).
        assert_eq!(header(8, 4, false, Mode::Mono, 0)[1..3], [0xF3, 0x84]);
        assert_eq!(header(1, 5, false, Mode::Mono, 0)[2], 0x18);
    }

    #[test]
    fn frame_sizes() {
        assert_eq!(side_info_bytes(1, true), 9);
        assert_eq!(side_info_bytes(2, true), 17);
        assert_eq!(side_info_bytes(1, false), 17);
        assert_eq!(side_info_bytes(2, false), 32);
        assert_eq!(frame_bytes(32, 22050, false, true), 104);
        assert_eq!(frame_bytes(160, 24000, false, true), 480);
        assert_eq!(frame_bytes(8, 16000, false, true), 36);
        assert_eq!(frame_bytes(128, 44100, true, false), 418);
    }
}
