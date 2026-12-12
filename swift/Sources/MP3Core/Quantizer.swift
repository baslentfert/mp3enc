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
    /// 2^(q/4) and 2^(-3q/16) for q = qMin...45 at index q - qMin. With gain 0 and scalefactors
    /// the decoder's step goes below -210 (down to -210 - 4·(15+3)).
    static let qMin = -290
    static let stepAmp: [Double] = (qMin...45).map { pow(2, Double($0) / 4) }
    static let stepInv34: [Double] = (qMin...45).map { pow(2, -0.75 * Double($0) / 4) }
    static let pretab = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0]
    static let slen1 = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4]
    static let slen2 = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3]

    let long: BandLayout
    let short: BandLayout
    let sfbLong: [Int]
    /// MPEG-2 LSF: scalefactors coded with the 9-bit scalefac_compress (DESIGN.md §12).
    let lsf: Bool
    /// End of Huffman region0 in short blocks: 3 · sfbShort[3] (36; 72 at 8 kHz).
    let shortRegion0: Int

    init(long: BandLayout, short: BandLayout, sfbLong: [Int], lsf: Bool = false, shortRegion0: Int = 36) {
        self.long = long
        self.short = short
        self.sfbLong = sfbLong
        self.lsf = lsf
        self.shortRegion0 = shortRegion0
    }

    // MARK: band helpers

    /// Noise energy of band [a, b) quantized with step q; +inf if a value overflows 8191.
    private func noise(_ gc: GranuleChannel, _ a: Int, _ b: Int, _ q: Int) -> Double {
        let x34 = gc.x34, xabs = gc.xabs
        let inv = Self.stepInv34[q - Self.qMin], amp = Self.stepAmp[q - Self.qMin]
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
                let inv = Self.stepInv34[min(max(q, Self.qMin), 45) - Self.qMin]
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

    // MARK: MPEG-2 LSF scalefactors

    /// LSF scalefactor partitions (scalefactor slots per slen group), ISO 13818-3 Table B.6
    /// without intensity stereo: `[table][long = 0 | short = 1]`.
    static let lsfNr: [[[Int]]] = [
        [[6, 5, 5, 5], [9, 9, 9, 9]],
        [[6, 5, 7, 3], [9, 9, 12, 6]],
        [[11, 10, 0, 0], [18, 18, 0, 0]],
    ]
    /// Largest slen per partition that each LSF table can signal.
    static let lsfMaxSlen = [[4, 4, 3, 3], [4, 4, 3, 0], [3, 2, 0, 0]]

    /// Decodes an LSF scalefac_compress (0..511, no intensity stereo) into
    /// (slen per partition, slots per partition, preflag).
    static func lsfSlen(_ c: Int, short: Bool) -> (slen: [Int], nr: [Int], preflag: Bool) {
        let t: Int, slen: [Int]
        if c < 400 {
            t = 0; slen = [(c >> 4) / 5, (c >> 4) % 5, (c & 15) >> 2, c & 3]
        } else if c < 500 {
            let c = c - 400
            t = 1; slen = [(c >> 2) / 5, (c >> 2) % 5, c & 3, 0]
        } else {
            let c = c - 500
            t = 2; slen = [c / 3, c % 3, 0, 0]
        }
        return (slen, lsfNr[t][short ? 1 : 0], t == 2)
    }

    /// Cheapest LSF scalefactor encoding for the canonical scalefactors (preflag not applied).
    /// Table 2 (which implies preflag) is only tried for long blocks, with pretab subtracted.
    static func lsfCompress(_ sf: [Int], short: Bool) -> (c: Int, bits: Int, preflag: Bool) {
        func need(_ v: Int) -> Int { v <= 0 ? 0 : Int.bitWidth - v.leadingZeroBitCount }
        var best: (c: Int, bits: Int, preflag: Bool)?
        for t in 0..<3 {
            if t == 2 && short { continue }
            var v = sf
            if t == 2 {
                if (11..<21).contains(where: { v[$0] < pretab[$0] }) { continue }
                for b in 11..<21 { v[b] -= pretab[b] }
            }
            let nr = lsfNr[t][short ? 1 : 0]
            var slen = [0, 0, 0, 0]
            var slot = 0, ok = true
            for i in 0..<4 {
                var m = 0
                for k in slot..<slot + nr[i] { m = max(m, v[k]) }
                slot += nr[i]
                slen[i] = need(m)
                if slen[i] > lsfMaxSlen[t][i] { ok = false }
            }
            if !ok { continue }
            let bits = (0..<4).reduce(0) { $0 + nr[$1] * slen[$1] }
            let c: Int
            switch t {
            case 0: c = ((slen[0] * 5 + slen[1]) << 4) + (slen[2] << 2) + slen[3]
            case 1: c = 400 + ((slen[0] * 5 + slen[1]) << 2) + slen[2]
            default: c = 500 + slen[0] * 3 + slen[1]
            }
            if best == nil || bits < best!.bits { best = (c, bits, t == 2) }
        }
        guard let best else { preconditionFailure("scalefactors exceed their limits") }
        return best
    }

    /// LSF: picks scalefac_compress and returns the part2 bit count (canonical scalefactors).
    static func part2LSF(_ gc: inout GranuleChannel) -> Int {
        let r = lsfCompress(gc.sf, short: gc.type == .short)
        gc.scalefacCompress = r.c
        return r.bits
    }

    /// LSF, once the granule is final: if table 2 is the cheapest encoding, signal preflag
    /// through it (scalefactors minus pretab, same step sizes, same bits).
    static func applyLSFPreflag(_ gc: inout GranuleChannel) {
        let r = lsfCompress(gc.sf, short: gc.type == .short)
        precondition(gc.preflag == 0 && r.c == gc.scalefacCompress && r.bits == gc.part2Bits)
        if r.preflag {
            for b in 11..<21 { gc.sf[b] -= pretab[b] }
            gc.preflag = 1
        }
    }

    /// Quantize + count. Returns total bits, or nil if a value overflowed.
    @discardableResult
    func evaluate(_ gc: inout GranuleChannel) -> Int? {
        guard quantize(&gc) else { return nil }
        gc.part2Bits = lsf ? Self.part2LSF(&gc) : Self.part2(&gc)
        gc.huff = Huffman.analyze(gc.ix, type: gc.type, sfbLong: sfbLong, shortRegion0: shortRegion0)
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

        // The gain is set by the coarsest scalefactor band that actually needs coding; bands
        // already below their allowed noise (q = 45) and the tail band (no scalefactor) do not
        // raise it. The tail band only caps it (with TAIL_SLACK).
        let sfQ = (0..<n).filter(hasSF).map { q[$0] }
        let maxQ = sfQ.filter { $0 < 45 }.max() ?? sfQ.max() ?? 45
        var tail = Int.max
        for b in 0..<n where !hasSF(b) { tail = min(tail, q[b] + 210 + Tuning.tailSlack) }
        // Every scalefac_scale / preflag combination meets the mask (rounding only makes steps
        // finer); take the cheapest. Preflag widens the range of bands 11–20 by pretab, which
        // often keeps the finer scalefac_scale = 0 usable.
        let preflags = isShort || lsf ? [0] : [0, 1]
        var best: (bits: Int, gg: Int, sf: [Int], scs: Int, pre: Int)?
        for scs in 0...1 {
            for pre in preflags {
                let mult = scs == 0 ? 2 : 4
                func pt(_ b: Int) -> Int { pre == 1 ? Self.pretab[b] : 0 }
                var limit = Int.max
                for b in 0..<n where hasSF(b) { limit = min(limit, q[b] + 210 + mult * (Self.sfMax(b, short: isShort) + pt(b))) }
                gc.globalGain = min(max(min(maxQ + 210, limit, tail), 0), 255)
                gc.scalefacScale = scs
                gc.preflag = pre
                for i in 0..<39 { gc.sf[i] = 0 }
                for b in 0..<n where hasSF(b) {
                    let need = gc.globalGain - 210 - q[b]
                    let steps = need <= 0 ? 0 : (need + mult - 1) / mult
                    gc.sf[b] = min(max(steps - pt(b), 0), Self.sfMax(b, short: isShort))
                }
                var bits = evaluate(&gc)
                while bits == nil && gc.globalGain < 255 { gc.globalGain += 1; bits = evaluate(&gc) }
                let cost = bits ?? Int.max
                if best == nil || cost < best!.bits { best = (cost, gc.globalGain, gc.sf, scs, pre) }
            }
        }
        gc.globalGain = best!.gg
        gc.sf = best!.sf
        gc.scalefacScale = best!.scs
        gc.preflag = best!.pre
        _ = evaluate(&gc)
    }

    /// Over-noise of the current quantization: Σ over bands of max(0, 10·log10(noise / xmin)) dB,
    /// and the worst band that can still be amplified (scalefactor below its maximum).
    private func overNoise(_ gc: GranuleChannel, xmin: [Double]) -> (Double, Int?) {
        let isShort = gc.type == .short
        let layout = isShort ? short : long
        let mult = gc.scalefacScale == 0 ? 2 : 4
        var sum = 0.0
        var worst: (band: Int, db: Double)?
        for b in 0..<layout.count {
            let hasSF = isShort ? b / 3 < 12 : b < 21
            var q = gc.globalGain - 210
            if hasSF { q -= mult * (gc.sf[b] + (isShort ? 0 : gc.preflag * Self.pretab[b])) }
            let n = noise(gc, layout.start[b], layout.end[b], min(max(q, Self.qMin), 45))
            guard n != .infinity else { continue }
            let ratio = n / max(xmin[b], 1e-30)
            guard ratio > 1 else { continue }
            let db = 10 * log10(ratio)
            sum += db
            if hasSF && gc.sf[b] < Self.sfMax(b, short: isShort) && (worst == nil || db > worst!.db) {
                worst = (b, db)
            }
        }
        return (sum, worst?.band)
    }

    /// Smallest global gain in [lo, 255] whose bits fit `maxBits` (gain 255 must fit).
    private func searchGain(_ gc: inout GranuleChannel, from lo: Int, maxBits: Int) {
        var probe = gc
        probe.globalGain = lo
        if let bits = evaluate(&probe), bits <= maxBits { gc = probe; return }
        var lo = lo, hi = 255
        var fitted: GranuleChannel?
        while hi - lo > 1 {
            let mid = (lo + hi) / 2
            probe.globalGain = mid
            if let bits = evaluate(&probe), bits <= maxBits { hi = mid; fitted = probe } else { lo = mid }
        }
        if fitted == nil { probe.globalGain = 255; evaluate(&probe); fitted = probe }
        gc = fitted!
    }

    /// Outer loop (as in ISO/LAME), DESIGN.md §7: after a budget fit, amplify the band furthest
    /// above its allowed noise by one scalefactor step, refit the gain to the budget, and keep
    /// the variant with the least total over-noise.
    func outerLoop(_ gc: inout GranuleChannel, xmin: [Double], maxBits: Int) {
        var (bestOver, worst) = overNoise(gc, xmin: xmin)
        var best = gc, cur = gc
        for _ in 0..<Tuning.outerIterations {
            guard let s = worst, bestOver > 0 else { break }
            cur.sf[s] += 1
            var probe = cur
            probe.globalGain = 255
            guard let bits = evaluate(&probe), bits <= maxBits else { break }
            searchGain(&cur, from: cur.globalGain, maxBits: maxBits)
            let (over, w) = overNoise(cur, xmin: xmin)
            worst = w
            if over < bestOver { bestOver = over; best = cur }
        }
        gc = best
        evaluate(&gc)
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
                // Scalefactors too costly: fall back to flat quantization over the whole gain range.
                for i in 0..<39 { probe.sf[i] = 0 }
                probe.preflag = 0
                probe.scalefacScale = 0
                evaluate(&probe)
                lo = -1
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
