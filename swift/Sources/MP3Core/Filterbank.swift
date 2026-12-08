import Foundation

/// ISO 11172-3 polyphase analysis filterbank (§C.1.3): 32 PCM samples in, 32 subband samples out.
struct PolyphaseAnalyzer {
    private static let window = Tables.enwindow
    /// cos((2k+1)(i-16)π/64), 32 rows × 64 columns.
    private static let matrix: [Double] = {
        var m = [Double](repeating: 0, count: 32 * 64)
        for k in 0..<32 {
            for i in 0..<64 { m[k * 64 + i] = cos(Double((2 * k + 1) * (i - 16)) * .pi / 64) }
        }
        return m
    }()

    private var ring = [Double](repeating: 0, count: 512)
    private var pos = 0
    private var y = [Double](repeating: 0, count: 64)

    /// Feeds pcm[start ..< start+32] (int16 units, rescaled so full scale = 1.0 as decoders expect) (zero outside the array) and writes 32 subband samples to out[o ..< o+32].
    mutating func process(_ pcm: [Float], from start: Int, into out: inout [Double], at o: Int) {
        pos = (pos - 32) & 511
        // X[j] = newest-first history: X[31-i] = in[i].
        for j in 0..<32 {
            let n = start + 31 - j
            ring[(pos + j) & 511] = n >= 0 && n < pcm.count ? Double(pcm[n]) * (1.0 / 32768) : 0
        }
        let c = Self.window, m = Self.matrix
        for i in 0..<64 {
            var s = 0.0
            for j in 0..<8 {
                let idx = i + 64 * j
                s += c[idx] * ring[(pos + idx) & 511]
            }
            y[i] = s
        }
        for k in 0..<32 {
            var s = 0.0
            let row = k * 64
            for i in 0..<64 { s += m[row + i] * y[i] }
            out[o + k] = s
        }
    }

    /// One granule: 18 slots × 32 subbands (index t*32 + k), with the odd-subband/odd-slot
    /// sign inversion the MDCT expects already applied.
    mutating func granule(_ pcm: [Float], from start: Int, into out: inout [Double]) {
        for t in 0..<18 {
            process(pcm, from: start + 32 * t, into: &out, at: t * 32)
            if t & 1 == 1 {
                for k in stride(from: 1, to: 32, by: 2) { out[t * 32 + k] = -out[t * 32 + k] }
            }
        }
    }
}
