import Foundation

enum BlockType: Int {
    case normal = 0, start = 1, short = 2, stop = 3
}

/// Hybrid filterbank second stage: per-subband MDCT with window switching, alias reduction and
/// an MDCT-domain lowpass. Produces xr[576]; short blocks come out in bitstream order
/// (band, window, line) so the Huffman coder can walk xr linearly.
struct MDCT {
    /// cos(π/72·(2n+19)(2k+1)) / 9, 18 × 36.
    private static let cosLong: [Double] = {
        var t = [Double](repeating: 0, count: 18 * 36)
        for k in 0..<18 {
            for n in 0..<36 { t[k * 36 + n] = cos(.pi / 72 * Double((2 * n + 19) * (2 * k + 1))) / 9 }
        }
        return t
    }()

    /// sin(π/12·(n+½))·cos(π/24·(2n+7)(2k+1)) / 3, 6 × 12.
    private static let cosShort: [Double] = {
        var t = [Double](repeating: 0, count: 6 * 12)
        for k in 0..<6 {
            for n in 0..<12 {
                t[k * 12 + n] = sin(.pi / 12 * (Double(n) + 0.5)) * cos(.pi / 24 * Double((2 * n + 7) * (2 * k + 1))) / 3
            }
        }
        return t
    }()

    /// Long-block windows for block types 0, 1, (2 unused), 3.
    private static let windows: [[Double]] = (0..<4).map { type in
        (0..<36).map { n -> Double in
            let normal = sin(.pi / 36 * (Double(n) + 0.5))
            switch type {
            case 1:
                if n < 18 { return normal }
                if n < 24 { return 1 }
                if n < 30 { return sin(.pi / 12 * (Double(n - 18) + 0.5)) }
                return 0
            case 3:
                if n < 6 { return 0 }
                if n < 12 { return sin(.pi / 12 * (Double(n - 6) + 0.5)) }
                if n < 18 { return 1 }
                return normal
            default:
                return normal
            }
        }
    }

    private static let aliasCS: [Double] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037].map { 1 / (1 + $0 * $0).squareRoot() }
    private static let aliasCA: [Double] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037].map { $0 / (1 + $0 * $0).squareRoot() }

    let sfbShort: [Int]
    let lowpassLong: [Double]
    let lowpassShort: [Double]
    private var z = [Double](repeating: 0, count: 36)
    private var xs = [Double](repeating: 0, count: 3 * 192)

    init(sampleRate: Int, sfbShort: [Int], cutoff: Double) {
        self.sfbShort = sfbShort
        func gains(_ lines: Int) -> [Double] {
            (0..<lines).map { i in
                let f = (Double(i) + 0.5) * Double(sampleRate) / 2 / Double(lines)
                let edge = 0.94 * cutoff
                if f >= cutoff { return 0 }
                if f <= edge { return 1 }
                return 0.5 + 0.5 * cos(.pi * (f - edge) / (cutoff - edge))
            }
        }
        lowpassLong = gains(576)
        lowpassShort = gains(192)
    }

    /// prev/cur: subband samples of granules g-1 and g (t*32 + k).
    mutating func transform(prev: [Double], cur: [Double], type: BlockType, into xr: inout [Double]) {
        if type == .short {
            for sb in 0..<32 {
                for n in 0..<18 { z[n] = prev[n * 32 + sb]; z[n + 18] = cur[n * 32 + sb] }
                for w in 0..<3 {
                    for k in 0..<6 {
                        var s = 0.0
                        for n in 0..<12 { s += Self.cosShort[k * 12 + n] * z[6 + 6 * w + n] }
                        xs[w * 192 + sb * 6 + k] = s * lowpassShort[sb * 6 + k]
                    }
                }
            }
            // Reorder into bitstream order: band b, window w, line.
            for b in 0..<13 {
                let b0 = sfbShort[b], width = sfbShort[b + 1] - b0
                for w in 0..<3 {
                    let dst = 3 * b0 + w * width
                    for j in 0..<width { xr[dst + j] = xs[w * 192 + b0 + j] }
                }
            }
            return
        }

        let win = Self.windows[type.rawValue]
        for sb in 0..<32 {
            for n in 0..<18 { z[n] = prev[n * 32 + sb] * win[n]; z[n + 18] = cur[n * 32 + sb] * win[n + 18] }
            for k in 0..<18 {
                var s = 0.0
                let row = k * 36
                for n in 0..<36 { s += Self.cosLong[row + n] * z[n] }
                xr[sb * 18 + k] = s
            }
        }
        for sb in 1..<32 {
            for i in 0..<8 {
                let u = xr[18 * sb - 1 - i], d = xr[18 * sb + i]
                xr[18 * sb - 1 - i] = u * Self.aliasCS[i] + d * Self.aliasCA[i]
                xr[18 * sb + i] = d * Self.aliasCS[i] - u * Self.aliasCA[i]
            }
        }
        for i in 0..<576 { xr[i] *= lowpassLong[i] }
    }
}
