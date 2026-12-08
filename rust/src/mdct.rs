//! MDCT (long / start / short / stop windows), alias reduction and MDCT-domain lowpass.

use crate::filterbank::Subbands;
use std::f64::consts::PI;

const ALIAS_C: [f64; 8] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];

pub struct Mdct {
    /// cos(π/72·(2n+19)(2k+1)) / 9, [k][n].
    cos_long: [[f64; 36]; 18],
    /// cos(π/24·(2n+7)(2k+1)) / 3, [k][n].
    cos_short: [[f64; 12]; 6],
    /// Long windows indexed by block type (index 2 unused).
    win: [[f64; 36]; 4],
    win_short: [f64; 12],
    cs: [f64; 8],
    ca: [f64; 8],
    lp_long: [f64; 576],
    lp_short: [f64; 192],
    sfb_short: [usize; 14],
}

/// Cosine-tapered lowpass gain for a line at frequency `f`.
fn lowpass_gain(f: f64, cutoff: f64) -> f64 {
    let t0 = 0.94 * cutoff;
    if f >= cutoff {
        0.0
    } else if f >= t0 {
        0.5 * (1.0 + (PI * (f - t0) / (cutoff - t0)).cos())
    } else {
        1.0
    }
}

impl Mdct {
    pub fn new(fs: u32, cutoff: f64, sfb_short: [usize; 14]) -> Mdct {
        let mut cos_long = [[0.0; 36]; 18];
        for (k, row) in cos_long.iter_mut().enumerate() {
            for (n, v) in row.iter_mut().enumerate() {
                *v = (PI / 72.0 * (2 * n + 19) as f64 * (2 * k + 1) as f64).cos() / 9.0;
            }
        }
        let mut cos_short = [[0.0; 12]; 6];
        for (k, row) in cos_short.iter_mut().enumerate() {
            for (n, v) in row.iter_mut().enumerate() {
                *v = (PI / 24.0 * (2 * n + 7) as f64 * (2 * k + 1) as f64).cos() / 3.0;
            }
        }
        let long = |n: usize| (PI / 36.0 * (n as f64 + 0.5)).sin();
        let short = |n: usize| (PI / 12.0 * (n as f64 + 0.5)).sin();
        let mut win = [[0.0; 36]; 4];
        for n in 0..36 {
            win[0][n] = long(n);
            win[1][n] = match n {
                0..=17 => long(n),
                18..=23 => 1.0,
                24..=29 => short(n - 18),
                _ => 0.0,
            };
            win[3][n] = match n {
                0..=5 => 0.0,
                6..=11 => short(n - 6),
                12..=17 => 1.0,
                _ => long(n),
            };
        }
        let mut win_short = [0.0; 12];
        for (n, w) in win_short.iter_mut().enumerate() {
            *w = short(n);
        }
        let mut cs = [0.0; 8];
        let mut ca = [0.0; 8];
        for i in 0..8 {
            let d = (1.0 + ALIAS_C[i] * ALIAS_C[i]).sqrt();
            cs[i] = 1.0 / d;
            ca[i] = ALIAS_C[i] / d;
        }
        let half = fs as f64 / 2.0;
        let mut lp_long = [0.0; 576];
        for (i, g) in lp_long.iter_mut().enumerate() {
            *g = lowpass_gain((i as f64 + 0.5) * half / 576.0, cutoff);
        }
        let mut lp_short = [0.0; 192];
        for (j, g) in lp_short.iter_mut().enumerate() {
            *g = lowpass_gain((j as f64 + 0.5) * half / 192.0, cutoff);
        }
        Mdct { cos_long, cos_short, win, win_short, cs, ca, lp_long, lp_short, sfb_short }
    }

    /// Transform one granule of one channel. `prev`/`cur` are the subband samples of
    /// granules g−1 and g. Output `xr` is in bitstream order (short blocks reordered).
    pub fn transform(&self, prev: &Subbands, cur: &Subbands, block_type: u8, xr: &mut [f64; 576]) {
        let mut z = [0.0f64; 36];
        if block_type == 2 {
            let mut xs = [[0.0f64; 192]; 3];
            for sb in 0..32 {
                for n in 0..18 {
                    z[n] = prev[n][sb];
                    z[n + 18] = cur[n][sb];
                }
                for (w, xw) in xs.iter_mut().enumerate() {
                    let mut y = [0.0; 12];
                    for n in 0..12 {
                        y[n] = z[6 + 6 * w + n] * self.win_short[n];
                    }
                    for k in 0..6 {
                        let s: f64 = self.cos_short[k].iter().zip(y.iter()).map(|(c, v)| c * v).sum();
                        xw[6 * sb + k] = s * self.lp_short[6 * sb + k];
                    }
                }
            }
            // Reorder into bitstream order: band s, window w, frequency.
            for s in 0..13 {
                let (b0, b1) = (self.sfb_short[s], self.sfb_short[s + 1]);
                let width = b1 - b0;
                for (w, xw) in xs.iter().enumerate() {
                    let dst = 3 * b0 + w * width;
                    xr[dst..dst + width].copy_from_slice(&xw[b0..b1]);
                }
            }
        } else {
            let win = &self.win[block_type as usize];
            for sb in 0..32 {
                for n in 0..18 {
                    z[n] = prev[n][sb] * win[n];
                    z[n + 18] = cur[n][sb] * win[n + 18];
                }
                for k in 0..18 {
                    xr[18 * sb + k] = self.cos_long[k].iter().zip(z.iter()).map(|(c, v)| c * v).sum();
                }
            }
            // Alias reduction butterflies between adjacent subbands.
            for sb in 1..32 {
                for i in 0..8 {
                    let (iu, id) = (18 * sb - 1 - i, 18 * sb + i);
                    let (u, d) = (xr[iu], xr[id]);
                    xr[iu] = u * self.cs[i] + d * self.ca[i];
                    xr[id] = d * self.cs[i] - u * self.ca[i];
                }
            }
            for (x, g) in xr.iter_mut().zip(self.lp_long.iter()) {
                *x *= g;
            }
        }
    }
}
