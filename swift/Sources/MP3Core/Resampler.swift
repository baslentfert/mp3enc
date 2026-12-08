import Foundation

/// Sample-rate conversion for low bitrates (DESIGN.md §0): at CBR rates whose lowpass is
/// ≤ ~15.5 kHz the encoder works at 32 kHz (finer resolution, less overhead; LAME does the same).
/// Polyphase windowed sinc (Kaiser), centred kernel: no net delay, so gapless timing holds.
enum Resampler {
    static let half = 32
    static let kaiserBeta = 8.0

    private static func besselI0(_ x: Double) -> Double {
        var sum = 1.0, term = 1.0, k = 1.0
        while term > 1e-12 * sum {
            term *= pow(x / (2 * k), 2)
            sum += term
            k += 1
        }
        return sum
    }

    private static func gcd(_ a: Int, _ b: Int) -> Int { b == 0 ? a : gcd(b, a % b) }

    /// Resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
    static func resample(_ x: [Float], from: Int, to: Int, cutoff: Double) -> [Float] {
        let g = gcd(from, to)
        let up = to / g, down = from / g
        let fc = cutoff / Double(from)
        let norm = besselI0(kaiserBeta)
        let kernels: [[Double]] = (0..<up).map { p in
            let frac = Double(p) / Double(up)
            let taps: [Double] = (0..<2 * half).map { j in
                let d = Double(j) - Double(half - 1) - frac
                let sinc = abs(d) < 1e-12 ? 2 * fc : sin(2 * .pi * fc * d) / (.pi * d)
                let r = d / Double(half)
                let w = abs(r) >= 1 ? 0 : besselI0(kaiserBeta * (1 - r * r).squareRoot()) / norm
                return sinc * w
            }
            let s = taps.reduce(0, +)
            return taps.map { $0 / s }
        }
        let nOut = (x.count * up + down - 1) / down
        var y = [Float](repeating: 0, count: nOut)
        x.withUnsafeBufferPointer { src in
            for m in 0..<nOut {
                let pos = m * down
                let i0 = pos / up, k = kernels[pos % up]
                var acc = 0.0
                for j in 0..<2 * half {
                    let idx = i0 + j - (half - 1)
                    if idx >= 0 && idx < src.count { acc += Double(src[idx]) * k[j] }
                }
                y[m] = Float(acc)
            }
        }
        return y
    }
}
