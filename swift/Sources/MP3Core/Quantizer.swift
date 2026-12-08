import Foundation

/// Everything coded for one granule of one channel.
struct GranuleChannel {
    var type: BlockType = .normal
    var globalGain = 210
    var scalefacScale = 0
    var preflag = 0
    /// Long: index = sfb (0..20). Short: index = 3·sfb + window (sfb 0..11).
    var sf = [Int](repeating: 0, count: 39)
    var scalefacCompress = 0
    var part2Bits = 0
    var ix = [Int32](repeating: 0, count: 576)
    var sign = [Bool](repeating: false, count: 576)
    /// |xr| and |xr|^0.75 of the spectrum being coded.
    var xabs = [Double](repeating: 0, count: 576)
    var x34 = [Double](repeating: 0, count: 576)
    var huff = HuffInfo()

    var bits: Int { part2Bits + huff.bits }
}

/// Noise-shaped quantization and bit counting for one granule/channel (DESIGN.md §7).
struct Quantizer {
    static let pow43: [Double] = (0...8206).map { pow(Double($0), 4.0 / 3.0) }
    /// 2^(q/4) and 2^(-3q/16) for q = -210...45 at index q+210.
    static let stepAmp: [Double] = (0..<256).map { pow(2, Double($0 - 210) / 4) }
    static let stepInv34: [Double] = (0..<256).map { pow(2, -0.75 * Double($0 - 210) / 4) }
    static let pretab = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0]
    static let slen1 = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4]
    static let slen2 = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3]

    let long: BandLayout
    let short: BandLayout
    let sfbLong: [Int]

    init(long: BandLayout, short: BandLayout, sfbLong: [Int]) {
        self.long = long
        self.short = short
        self.sfbLong = sfbLong
    }

    // MARK: band helpers

    /// Noise energy of band [a, b) quantized with step q; +inf if a value overflows 8191.
    private func noise(_ gc: GranuleChannel, _ a: Int, _ b: Int, _ q: Int) -> Double {
        let x34 = gc.x34, xabs = gc.xabs
        let inv = Self.stepInv34[q + 210], amp = Self.stepAmp[q + 210]
        var n = 0.0
        for i in a..<b {
            let v = x34[i] * inv + 0.4054
            if v >= 8192 { return .infinity }
            let d = xabs[i] - Self.pow43[Int(v)] * amp
            n += d * d
        }
        return n
    }

    /// Largest q whose quantization noise stays within xmin (DESIGN.md §7 step 1).
    private func bandStep(_ gc: GranuleChannel, _ a: Int, _ b: Int, _ xmin: Double) -> Int {
        func noise(_ a: Int, _ b: Int, _ q: Int) -> Double { self.noise(gc, a, b, q) }
        if noise(a, b, 45) <= xmin { return 45 }
        var peak = 0.0
        for i in a..<b { peak = max(peak, gc.x34[i]) }
        // Smallest q without overflow: peak·2^(-3q/16) + 0.4054 < 8192.
        var lo = peak > 0 ? Int((-16.0 / 3.0 * log2(8191.5 / peak)).rounded(.up)) : -210
        lo = min(max(lo, -210), 45)
        while lo < 45 && noise(a, b, lo) == .infinity { lo += 1 }
        if noise(a, b, lo) > xmin { return lo }
        var hi = 45
        while hi - lo > 1 {
            let mid = (lo + hi) / 2
            if noise(a, b, mid) <= xmin { lo = mid } else { hi = mid }
        }
        return lo
    }

    private static func sfMax(_ band: Int, short: Bool) -> Int {
        short ? (band / 3 < 6 ? 15 : 7) : (band < 11 ? 15 : 7)
    }

    // MARK: quantize + count

    /// Loads |xr| and |xr|^0.75 for this granule.
    func load(_ xr: [Double], into gc: inout GranuleChannel) {
        for i in 0..<576 {
            let a = abs(xr[i])
            gc.xabs[i] = a
            gc.x34[i] = pow(a, 0.75)
            gc.sign[i] = xr[i] < 0
        }
    }

    /// Quantizes all lines with gc's gain/scalefactors. Returns false on overflow.
    func quantize(_ gc: inout GranuleChannel) -> Bool {
        let layout = gc.type == .short ? short : long
        let mult = gc.scalefacScale == 0 ? 2 : 4
        var ok = true
        let x34 = gc.x34
        gc.ix.withUnsafeMutableBufferPointer { ix in
            for b in 0..<layout.count {
                var q = gc.globalGain - 210
                if gc.type == .short {
                    if b / 3 < 12 { q -= mult * gc.sf[b] }
                } else if b < 21 {
                    q -= mult * (gc.sf[b] + gc.preflag * Self.pretab[b])
                }
                q = max(q, -210)  // cannot go finer than gain 0
                let inv = Self.stepInv34[min(q, 45) + 210]
                for i in layout.start[b]..<layout.end[b] {
                    let v = x34[i] * inv + 0.4054
                    if v >= 8192 { ok = false; ix[i] = 8191 } else { ix[i] = Int32(v) }
                }
            }
        }
        return ok
    }

    /// Picks scalefac_compress and returns the part2 bit count (scfsi: groups not transmitted).
    static func part2(_ gc: inout GranuleChannel, scfsi: [Bool] = [false, false, false, false]) -> Int {
        var max1 = 0, max2 = 0
        if gc.type == .short {
            for i in 0..<36 { if i / 3 < 6 { max1 = max(max1, gc.sf[i]) } else { max2 = max(max2, gc.sf[i]) } }
        } else {
            let groups = [0..<6, 6..<11, 11..<16, 16..<21]
            for (g, r) in groups.enumerated() where !scfsi[g] {
                for b in r { if b < 11 { max1 = max(max1, gc.sf[b]) } else { max2 = max(max2, gc.sf[b]) } }
            }
        }
        func need(_ v: Int) -> Int { v == 0 ? 0 : Int.bitWidth - v.leadingZeroBitCount }
        let n1 = need(max1), n2 = need(max2)
        var best = (c: 0, bits: Int.max)
        for c in 0..<16 where slen1[c] >= n1 && slen2[c] >= n2 {
            let bits: Int
            if gc.type == .short {
                bits = 18 * slen1[c] + 18 * slen2[c]
            } else {
                bits = (scfsi[0] ? 0 : 6 * slen1[c]) + (scfsi[1] ? 0 : 5 * slen1[c])
                    + (scfsi[2] ? 0 : 5 * slen2[c]) + (scfsi[3] ? 0 : 5 * slen2[c])
            }
            if bits < best.bits { best = (c, bits) }
        }
        gc.scalefacCompress = best.c
        return best.bits
    }

    /// Quantize + count. Returns total bits, or nil if a value overflowed.
    @discardableResult
    func evaluate(_ gc: inout GranuleChannel) -> Int? {
        guard quantize(&gc) else { return nil }
        gc.part2Bits = Self.part2(&gc)
        gc.huff = Huffman.analyze(gc.ix, type: gc.type, sfbLong: sfbLong)
        return gc.bits
    }

    // MARK: ideal quantization

    /// Noise-shaped quantization meeting xmin per band with the coarsest global gain (DESIGN.md §7).
    func ideal(_ xr: [Double], xmin: [Double], gc: inout GranuleChannel) {
        load(xr, into: &gc)
        let isShort = gc.type == .short
        let layout = isShort ? short : long
        let n = layout.count
        var q = [Int](repeating: 45, count: n)
        for b in 0..<n { q[b] = bandStep(gc, layout.start[b], layout.end[b], xmin[b]) }
        func hasSF(_ b: Int) -> Bool { isShort ? b / 3 < 12 : b < 21 }

        var best: (gg: Int, scs: Int)?
        for scs in 0...1 {
            let mult = scs == 0 ? 2 : 4
            // Bands already below their allowed noise (q = 45, coded as zeros) do not set the gain.
            var gg = (q.filter { $0 < 45 }.max() ?? 45) + 210
            for b in 0..<n {
                if hasSF(b) {
                    gg = min(gg, q[b] + 210 + mult * Self.sfMax(b, short: isShort))
                } else {
                    gg = min(gg, q[b] + 210 + Tuning.tailSlack)
                }
            }
            gg = min(max(gg, 0), 255)
            if best == nil || gg > best!.gg { best = (gg, scs) }
        }
        gc.globalGain = best!.gg
        gc.scalefacScale = best!.scs
        gc.preflag = 0
        let mult = gc.scalefacScale == 0 ? 2 : 4
        for i in 0..<39 { gc.sf[i] = 0 }
        for b in 0..<n where hasSF(b) {
            let need = gc.globalGain - 210 - q[b]
            gc.sf[b] = min(max((need + mult - 1) / mult, 0), Self.sfMax(b, short: isShort))
            if need <= 0 { gc.sf[b] = 0 }
        }
        if !isShort && (11..<21).allSatisfy({ gc.sf[$0] >= Self.pretab[$0] }) {
            for b in 11..<21 { gc.sf[b] -= Self.pretab[b] }
            gc.preflag = 1
        }
        while evaluate(&gc) == nil && gc.globalGain < 255 { gc.globalGain += 1 }
    }

    /// Moves only the global gain so the granule fits `maxBits` (coarser) or uses up to
    /// `fillTarget` bits (finer). Scalefactors stay fixed so noise shaping is preserved.
    func fit(_ gc: inout GranuleChannel, maxBits: Int, fillTarget: Int) {
        let idealGain = gc.globalGain
        if gc.bits > maxBits {
            var lo = idealGain, hi = 255  // lo fails, find smallest gain that fits
            var probe = gc
            probe.globalGain = hi
            if (evaluate(&probe) ?? Int.max) > maxBits {
                // Even silence-level quantization does not fit: drop the scalefactors too.
                for i in 0..<39 { probe.sf[i] = 0 }
                probe.preflag = 0
                evaluate(&probe)
                gc = probe
                return
            }
            var fitted = probe
            while hi - lo > 1 {
                let mid = (lo + hi) / 2
                probe.globalGain = mid
                if let bits = evaluate(&probe), bits <= maxBits { hi = mid; fitted = probe } else { lo = mid }
            }
            gc = fitted
        } else if fillTarget > gc.bits {
            // Smallest gain in [ideal-60, ideal] whose bits stay within fillTarget.
            var lo = max(0, idealGain - 60), hi = idealGain  // hi fits
            var probe = gc
            var fitted = gc
            while hi - lo > 0 {
                let mid = (lo + hi) / 2
                probe.globalGain = mid
                if let bits = evaluate(&probe), bits <= min(fillTarget, maxBits) { hi = mid; fitted = probe } else { lo = mid + 1 }
            }
            gc = fitted
        }
    }
}
