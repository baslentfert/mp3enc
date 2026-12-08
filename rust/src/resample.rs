//! Sample-rate conversion for low bitrates (DESIGN §0): at CBR rates whose lowpass is
//! ≤ ~15 kHz, encoding at 32 kHz gives finer frequency resolution and less overhead per second
//! (LAME does the same). Polyphase windowed-sinc (Kaiser) with a centred kernel: no net delay,
//! so gapless timing is preserved.

/// Taps on each side of the centre (input samples).
const HALF: usize = 32;
const KAISER_BETA: f64 = 8.0;

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Modified Bessel function of the first kind, order 0 (series).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

/// Resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
pub fn resample(x: &[f64], from: u32, to: u32, cutoff: f64) -> Vec<f64> {
    let g = gcd(from, to);
    let (up, down) = ((to / g) as usize, (from / g) as usize);
    let fc = cutoff / from as f64; // normalized to the input rate
    let norm = bessel_i0(KAISER_BETA);
    // Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
    let kernels: Vec<Vec<f64>> = (0..up)
        .map(|p| {
            let frac = p as f64 / up as f64;
            let taps: Vec<f64> = (0..2 * HALF)
                .map(|j| {
                    let d = j as f64 - (HALF as f64 - 1.0) - frac; // distance to the output instant
                    let sinc = if d.abs() < 1e-12 { 1.0 } else { (2.0 * std::f64::consts::PI * fc * d).sin() / (std::f64::consts::PI * d) };
                    let sinc = if d.abs() < 1e-12 { 2.0 * fc } else { sinc };
                    let r = d / HALF as f64;
                    let w = if r.abs() >= 1.0 { 0.0 } else { bessel_i0(KAISER_BETA * (1.0 - r * r).sqrt()) / norm };
                    sinc * w
                })
                .collect();
            // Unity DC gain per phase.
            let s: f64 = taps.iter().sum();
            taps.into_iter().map(|t| t / s).collect()
        })
        .collect();
    let n_out = (x.len() * up).div_ceil(down);
    (0..n_out)
        .map(|m| {
            let pos = m * down; // in units of 1/up input samples
            let (i0, p) = (pos / up, pos % up);
            let k = &kernels[p];
            let mut acc = 0.0;
            for (j, &h) in k.iter().enumerate() {
                let idx = i0 as isize + j as isize - (HALF as isize - 1);
                if idx >= 0 && (idx as usize) < x.len() {
                    acc += x[idx as usize] * h;
                }
            }
            acc
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_passband_tone_in_place() {
        let (from, to, f) = (44100u32, 32000u32, 1000.0);
        let x: Vec<f64> = (0..44100).map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / from as f64).sin()).collect();
        let y = resample(&x, from, to, 15000.0);
        assert_eq!(y.len(), 32000);
        for m in 1000..31000 {
            let want = (2.0 * std::f64::consts::PI * f * m as f64 / to as f64).sin();
            assert!((y[m] - want).abs() < 1e-3, "m={m} got {} want {want}", y[m]);
        }
    }
}
