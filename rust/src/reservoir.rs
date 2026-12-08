//! Bit-reservoir stream writer (DESIGN §8): the whole stream is kept in memory and each
//! frame's main data first fills the free bytes left in earlier frames' main-data slots.

use std::collections::VecDeque;

/// Maximum main_data_begin (9 bits, MPEG-1).
pub const RESV_MAX: usize = 511;
/// Maximum main_data_begin in MPEG-2 LSF (8 bits).
pub const RESV_MAX_LSF: usize = 255;

#[derive(Default)]
pub struct StreamWriter {
    pub out: Vec<u8>,
    /// Free main-data byte positions in `out`, oldest first.
    free: VecDeque<usize>,
    /// Start offset of every audio frame in `out`.
    pub frame_offsets: Vec<usize>,
    /// Reservoir cap (largest main_data_begin).
    max: usize,
}

impl StreamWriter {
    /// Start a stream with `prefix` bytes reserved (e.g. for the Xing/Info frame).
    pub fn new(prefix: usize) -> Self {
        Self::with_max(prefix, RESV_MAX)
    }

    /// Same with a given reservoir cap (RESV_MAX_LSF for MPEG-2 LSF).
    pub fn with_max(prefix: usize, max: usize) -> Self {
        StreamWriter { out: vec![0; prefix], max, ..Default::default() }
    }

    /// Reservoir bytes available to the next frame (= its main_data_begin).
    pub fn available(&self) -> usize {
        self.free.len()
    }

    /// Append a frame: `head` = header + side info, then a main-data slot of `slot` bytes.
    pub fn push_frame(&mut self, head: &[u8], main: &[u8], slot: usize) {
        assert!(
            main.len() <= self.free.len() + slot,
            "main data {} exceeds reservoir {} + slot {}",
            main.len(),
            self.free.len(),
            slot
        );
        self.frame_offsets.push(self.out.len());
        self.out.extend_from_slice(head);
        let slot_start = self.out.len();
        self.out.resize(slot_start + slot, 0);

        let in_resv = main.len().min(self.free.len());
        for &b in &main[..in_resv] {
            let p = self.free.pop_front().unwrap();
            self.out[p] = b;
        }
        let rest = &main[in_resv..];
        self.out[slot_start..slot_start + rest.len()].copy_from_slice(rest);
        self.free.extend(slot_start + rest.len()..slot_start + slot);
        while self.free.len() > self.max {
            self.free.pop_front(); // stays zero (ancillary data)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservoir_fills_previous_slots() {
        let mut w = StreamWriter::new(0);
        w.push_frame(&[0xAA], &[1, 2], 4);
        assert_eq!(w.available(), 2);
        w.push_frame(&[0xBB], &[3, 4, 5, 6, 7], 4);
        assert_eq!(w.out, vec![0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7, 0]);
        assert_eq!(w.available(), 1);
    }
}
