//! Polyphase analysis filterbank (ISO 11172-3 §C.1.3).

use crate::tables::ENWINDOW_INT;
use std::sync::OnceLock;

struct Tables {
    /// Analysis window C[i].
    c: [f64; 512],
    /// Matrixing cos((2k+1)(i−16)π/64), [k][i].
    m: [[f64; 64]; 32],
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut c = [0.0; 512];
        for (ci, &w) in c.iter_mut().zip(ENWINDOW_INT.iter()) {
            *ci = w as f64 / (1u32 << 21) as f64;
        }
        let mut m = [[0.0; 64]; 32];
        for (k, row) in m.iter_mut().enumerate() {
            for (i, v) in row.iter_mut().enumerate() {
                *v = ((2 * k + 1) as f64 * (i as f64 - 16.0) * std::f64::consts::PI / 64.0).cos();
            }
        }
        Tables { c, m }
    })
}

/// Subband samples of one granule: 18 time slots × 32 subbands.
pub type Subbands = [[f64; 32]; 18];

/// Per-channel analysis state (512-sample FIFO, newest sample at index 0).
pub struct Analysis {
    x: [f64; 512],
}

impl Default for Analysis {
    fn default() -> Self {
        Self::new()
    }
}

impl Analysis {
    pub fn new() -> Self {
        Analysis { x: [0.0; 512] }
    }

    /// Filter 576 new PCM samples (full scale = 1.0) into 18×32 subband samples.
    /// Odd slots of odd subbands are negated (frequency inversion, undone by the decoder).
    pub fn granule(&mut self, pcm: &[f64], out: &mut Subbands) {
        let t = tables();
        for (slot, row) in out.iter_mut().enumerate() {
            self.x.copy_within(0..480, 32);
            for i in 0..32 {
                self.x[31 - i] = pcm[32 * slot + i];
            }
            let mut y = [0.0f64; 64];
            for (i, yi) in y.iter_mut().enumerate() {
                let mut s = 0.0;
                for j in 0..8 {
                    s += t.c[i + 64 * j] * self.x[i + 64 * j];
                }
                *yi = s;
            }
            for (k, v) in row.iter_mut().enumerate() {
                let mut s = 0.0;
                for (mi, yi) in t.m[k].iter().zip(y.iter()) {
                    s += mi * yi;
                }
                *v = if slot % 2 == 1 && k % 2 == 1 { -s } else { s };
            }
        }
    }
}
