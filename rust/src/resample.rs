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

/// Streaming resampler for one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff`
/// Hz. `process` returns every output sample whose kernel lies inside the input seen so far,
/// `finish` the rest (input beyond the end counts as zero); the result is bit-identical to
/// resampling the whole signal at once.
pub struct Resampler {
    up: usize,
    down: usize,
    /// Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
    kernels: Vec<Vec<f64>>,
    /// Input still needed, starting at absolute index `in_base`.
    input: Vec<f64>,
    in_base: usize,
    in_count: usize,
    /// Next output sample.
    next: usize,
}

impl Resampler {
    pub fn new(from: u32, to: u32, cutoff: f64) -> Resampler {
        let g = gcd(from, to);
        let (up, down) = ((to / g) as usize, (from / g) as usize);
        let fc = cutoff / from as f64; // normalized to the input rate
        let norm = bessel_i0(KAISER_BETA);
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
        Resampler { up, down, kernels, input: Vec::new(), in_base: 0, in_count: 0, next: 0 }
    }

    /// First input index of output `m` (u64: m·down overflows a 32-bit usize within minutes).
    fn first_tap(&self, m: usize) -> u64 {
        m as u64 * self.down as u64 / self.up as u64
    }

    /// Adds input and returns the output samples that are now complete.
    pub fn process(&mut self, x: &[f64]) -> Vec<f64> {
        self.input.extend_from_slice(x);
        self.in_count += x.len();
        // Output m is complete once its last tap ⌊m·down/up⌋ + HALF is inside the input.
        let end = if self.in_count > HALF {
            let k = (self.in_count - 1 - HALF) as u64;
            ((k + 1) * self.up as u64).div_ceil(self.down as u64) as usize
        } else {
            0
        };
        self.produce(end)
    }

    /// Returns the remaining output (input beyond the end is zero).
    pub fn finish(&mut self) -> Vec<f64> {
        self.produce((self.in_count as u64 * self.up as u64).div_ceil(self.down as u64) as usize)
    }

    fn produce(&mut self, end: usize) -> Vec<f64> {
        if end <= self.next {
            return Vec::new();
        }
        let (up, base, count) = (self.up as u64, self.in_base, self.in_count);
        let y = (self.next..end)
            .map(|m| {
                let pos = m as u64 * self.down as u64; // in units of 1/up input samples
                let (i0, p) = ((pos / up) as usize, (pos % up) as usize);
                let k = &self.kernels[p];
                let mut acc = 0.0;
                for (j, &h) in k.iter().enumerate() {
                    let idx = i0 as isize + j as isize - (HALF as isize - 1);
                    if idx >= 0 && (idx as usize) < count {
                        acc += self.input[idx as usize - base] * h;
                    }
                }
                acc
            })
            .collect();
        self.next = end;
        // Drop input no later output reaches.
        let keep = (self.first_tap(end) as usize).saturating_sub(HALF - 1);
        if keep - self.in_base > 16384 {
            self.input.drain(..keep - self.in_base);
            self.in_base = keep;
        }
        y
    }
}

/// Resamples one whole channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
pub fn resample(x: &[f64], from: u32, to: u32, cutoff: f64) -> Vec<f64> {
    let mut r = Resampler::new(from, to, cutoff);
    let mut y = r.process(x);
    y.extend(r.finish());
    y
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

    #[test]
    fn streaming_matches_whole_signal() {
        let x: Vec<f64> = (0..50_000).map(|i| ((i * 7919) % 2003) as f64 - 1000.0).collect();
        let whole = resample(&x, 44100, 32000, 15000.0);
        let mut r = Resampler::new(44100, 32000, 15000.0);
        let mut y = Vec::new();
        let mut i = 0;
        for &len in [0usize, 1, 31, 33, 575, 20_000].iter().cycle() {
            if i >= x.len() {
                break;
            }
            let e = (i + len).min(x.len());
            y.extend(r.process(&x[i..e]));
            i = e;
        }
        y.extend(r.finish());
        assert_eq!(y.len(), whole.len());
        assert!(y.iter().zip(&whole).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}
