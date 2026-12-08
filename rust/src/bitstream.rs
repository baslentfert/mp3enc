//! Bit writer, frame header, side information and main data (DESIGN §8).

use crate::huffman;
use crate::quantize::{Coded, SCFSI_GROUPS, SLEN1, SLEN2};

pub const BITRATES: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];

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

pub fn side_info_bytes(nch: usize) -> usize {
    if nch == 1 { 17 } else { 32 }
}

pub fn frame_bytes(kbps: u32, fs: u32, padding: bool) -> usize {
    (144_000 * kbps / fs) as usize + padding as usize
}

pub fn header(bitrate_index: usize, sr_index: usize, padding: bool, mode: Mode, mode_ext: u32) -> [u8; 4] {
    let mut bw = BitWriter::new();
    bw.put(0xFFF, 12); // sync
    bw.put(1, 1); // ID: MPEG-1
    bw.put(1, 2); // layer III
    bw.put(1, 1); // no CRC
    bw.put(bitrate_index as u32, 4);
    bw.put(sr_index as u32, 2);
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

/// Side information for one frame; `gr[g][ch]`.
pub fn side_info(main_data_begin: usize, gr: &[Vec<Coded>; 2]) -> Vec<u8> {
    let nch = gr[0].len();
    let mut bw = BitWriter::new();
    bw.put(main_data_begin as u32, 9);
    bw.put(0, if nch == 1 { 5 } else { 3 });
    for c in &gr[1] {
        for &s in &c.scfsi {
            bw.put(s as u32, 1);
        }
    }
    for granule in gr {
        for c in granule {
            let h = &c.huff;
            bw.put(c.part2_3_length(), 12);
            bw.put(h.big_values as u32, 9);
            bw.put(c.params.gg as u32, 8);
            bw.put(c.scalefac_compress as u32, 4);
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
            bw.put(c.params.preflag as u32, 1);
            bw.put(c.params.scalefac_scale as u32, 1);
            bw.put(h.count1_table as u32, 1);
        }
    }
    let out = bw.into_bytes();
    debug_assert_eq!(out.len(), side_info_bytes(nch));
    out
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
pub fn main_data(gr: &[Vec<Coded>; 2]) -> Vec<u8> {
    let mut bw = BitWriter::new();
    for (g, granule) in gr.iter().enumerate() {
        for c in granule {
            let start = bw.bit_len();
            let scfsi = if g == 1 { c.scfsi } else { [false; 4] };
            write_scalefactors(&mut bw, c, &scfsi);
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
    }
}
