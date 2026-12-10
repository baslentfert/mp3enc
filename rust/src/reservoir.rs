//! Bit-reservoir stream writer (DESIGN §8): each frame's main data first fills the free bytes
//! left in earlier frames' main-data slots. Bytes stay in `out` until `take` hands them out;
//! offsets are absolute (counted from the start of the stream).

use std::collections::VecDeque;

/// Maximum main_data_begin (9 bits, MPEG-1).
pub const RESV_MAX: usize = 511;
/// Maximum main_data_begin in MPEG-2 LSF (8 bits).
pub const RESV_MAX_LSF: usize = 255;

#[derive(Default)]
pub struct StreamWriter {
    /// Bytes not yet taken, starting at stream offset `base`.
    pub out: Vec<u8>,
    pub base: usize,
    /// Free main-data byte positions (stream offsets), oldest first.
    free: VecDeque<usize>,
    /// Stream offset of every audio frame.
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
        self.frame_offsets.push(self.base + self.out.len());
        self.out.extend_from_slice(head);
        let slot_start = self.out.len();
        self.out.resize(slot_start + slot, 0);

        let in_resv = main.len().min(self.free.len());
        for &b in &main[..in_resv] {
            let p = self.free.pop_front().unwrap();
            self.out[p - self.base] = b;
        }
        let rest = &main[in_resv..];
        self.out[slot_start..slot_start + rest.len()].copy_from_slice(rest);
        let abs = self.base + slot_start;
        self.free.extend(abs + rest.len()..abs + slot);
        while self.free.len() > self.max {
            self.free.pop_front(); // stays zero (ancillary data)
        }
    }

    /// Removes and returns the bytes that are final: everything before the oldest reservoir
    /// byte a later frame may still fill (`all`: everything, at the end of the stream).
    pub fn take(&mut self, all: bool) -> Vec<u8> {
        let end = if all { self.out.len() } else { self.free.front().map_or(self.out.len(), |&p| p - self.base) };
        self.base += end;
        let rest = self.out.split_off(end);
        std::mem::replace(&mut self.out, rest)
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
        // Byte 9 (offset 4 in the second slot) may still be filled: only 0..9 are final.
        assert_eq!(w.take(false), vec![0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7]);
        w.push_frame(&[0xCC], &[8, 9], 2);
        assert_eq!(w.frame_offsets, vec![0, 5, 10]);
        assert_eq!(w.take(true), vec![8, 0xCC, 9, 0]);
        assert!(w.take(true).is_empty());
    }
}
