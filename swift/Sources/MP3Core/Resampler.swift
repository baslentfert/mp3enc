import Foundation

/// Sample-rate conversion for low bitrates (DESIGN.md §0): at CBR rates whose lowpass is
/// ≤ ~15.5 kHz the encoder works at 32 kHz (finer resolution, less overhead; LAME does the same).
/// Polyphase windowed sinc (Kaiser), centred kernel: no net delay, so gapless timing holds.
/// Streaming: `process` returns every output sample whose kernel lies inside the input seen so
/// far, `finish` the rest (input beyond the end counts as zero), bit-identical to `resample`.
struct Resampler {
    static let half = 32
    static let kaiserBeta = 8.0

    private let up: Int, down: Int
    private let kernels: [[Double]]
    /// Input still needed, starting at absolute index `inBase`.
    private var input: [Float] = []
    private var inBase = 0
    private var inCount = 0
    /// Next output sample.
    private var next = 0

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

    /// From `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
    init(from: Int, to: Int, cutoff: Double) {
        let g = Self.gcd(from, to)
        let up = to / g
        self.up = up
        down = from / g
        let fc = cutoff / Double(from)
        let norm = Self.besselI0(Self.kaiserBeta)
        kernels = (0..<up).map { p in
            let frac = Double(p) / Double(up)
            let taps: [Double] = (0..<2 * Self.half).map { j in
                let d = Double(j) - Double(Self.half - 1) - frac
                let sinc = abs(d) < 1e-12 ? 2 * fc : sin(2 * .pi * fc * d) / (.pi * d)
                let r = d / Double(Self.half)
                let w = abs(r) >= 1 ? 0 : Self.besselI0(Self.kaiserBeta * (1 - r * r).squareRoot()) / norm
                return sinc * w
            }
            let s = taps.reduce(0, +)
            return taps.map { $0 / s }
        }
    }

    mutating func process(_ x: [Float]) -> [Float] {
        input += x
        inCount += x.count
        // Output m is complete once its last tap m·down/up + half is inside the input.
        let k = inCount - 1 - Self.half
        return produce(until: k < 0 ? 0 : ((k + 1) * up - 1) / down + 1)
    }

    mutating func finish() -> [Float] {
        produce(until: (inCount * up + down - 1) / down)
    }

    private mutating func produce(until end: Int) -> [Float] {
        guard end > next else { return [] }
        var y = [Float](repeating: 0, count: end - next)
        let half = Self.half, base = inBase, count = inCount
        input.withUnsafeBufferPointer { src in
            for m in next..<end {
                let pos = m * down
                let i0 = pos / up, k = kernels[pos % up]
                var acc = 0.0
                for j in 0..<2 * half {
                    let idx = i0 + j - (half - 1)
                    if idx >= 0 && idx < count { acc += Double(src[idx - base]) * k[j] }
                }
                y[m - next] = Float(acc)
            }
        }
        next = end
        // Drop input no later output reaches.
        let keep = next * down / up - (half - 1)
        if keep - inBase > 16384 {
            input.removeFirst(keep - inBase)
            inBase = keep
        }
        return y
    }

    /// Resamples one whole channel.
    static func resample(_ x: [Float], from: Int, to: Int, cutoff: Double) -> [Float] {
        var r = Resampler(from: from, to: to, cutoff: cutoff)
        return r.process(x) + r.finish()
    }
}
