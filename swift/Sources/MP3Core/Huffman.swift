/// Huffman layout of one granule/channel: region split, table choice and bit count.
struct HuffInfo {
    var bigValues = 0
    var count1End = 0
    var tableSelect = [0, 0, 0]
    var region0Count = 0
    var region1Count = 0
    var count1Table = 0
    var bits = 0
}

enum Huffman {
    static let smallTables = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15]
    static let candidates = [0] + smallTables + Array(16...31)  // 0: all-zero region, no bits
    /// Largest value each table can code (-1 for unusable tables).
    static let capacity: [Int] = (0..<34).map { t in
        let h = Tables.huffman[t]
        if h.xlen == 0 { return t == 0 ? 0 : -1 }
        return h.linbits > 0 ? 15 + (1 << h.linbits) - 1 : h.xlen - 1
    }

    @inline(__always)
    static func pairBits(_ h: HuffTable, _ x: Int, _ y: Int) -> Int {
        var bits = (x != 0 ? 1 : 0) + (y != 0 ? 1 : 0)
        if h.linbits > 0 {
            let xx = min(x, 15), yy = min(y, 15)
            if x >= 15 { bits += h.linbits }
            if y >= 15 { bits += h.linbits }
            return bits + Int(h.lens[xx * 16 + yy])
        }
        return bits + Int(h.lens[x * h.xlen + y])
    }

    static func rangeBits(_ ix: UnsafeBufferPointer<Int32>, _ a: Int, _ b: Int, table t: Int) -> Int {
        if t == 0 || a >= b { return 0 }
        let h = Tables.huffman[t]
        var bits = 0
        var i = a
        while i < b {
            bits += pairBits(h, Int(ix[i]), Int(ix[i + 1]))
            i += 2
        }
        return bits
    }

    static func maxValue(_ ix: UnsafeBufferPointer<Int32>, _ a: Int, _ b: Int) -> Int {
        var m: Int32 = 0
        for i in a..<b where ix[i] > m { m = ix[i] }
        return Int(m)
    }

    /// Tables worth trying for a region whose largest value is m.
    static func tablesFor(_ m: Int) -> [Int] {
        if m == 0 { return [0] }
        // Escape tables can be cheapest even for m ≤ 15; within a family the smallest fitting
        // linbits is always cheapest.
        var r = m <= 15 ? smallTables.filter { capacity[$0] >= m } : []
        if let t = (16...23).first(where: { capacity[$0] >= m }) { r.append(t) }
        if let t = (24...31).first(where: { capacity[$0] >= m }) { r.append(t) }
        return r
    }

    static func bestTable(_ ix: UnsafeBufferPointer<Int32>, _ a: Int, _ b: Int) -> (table: Int, bits: Int) {
        if a >= b { return (0, 0) }
        var best = (table: 0, bits: Int.max)
        for t in tablesFor(maxValue(ix, a, b)) {
            let bits = rangeBits(ix, a, b, table: t)
            if bits < best.bits { best = (t, bits) }
        }
        return best
    }

    /// `shortRegion0`: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
    static func analyze(_ ixArray: [Int32], type: BlockType, sfbLong: [Int], shortRegion0: Int) -> HuffInfo {
        ixArray.withUnsafeBufferPointer { ix in
            var info = HuffInfo()
            var i = 576
            while i > 1 && ix[i - 1] == 0 && ix[i - 2] == 0 { i -= 2 }
            info.count1End = i
            while i > 3 && ix[i - 1] <= 1 && ix[i - 2] <= 1 && ix[i - 3] <= 1 && ix[i - 4] <= 1 { i -= 4 }
            info.bigValues = i / 2
            let bvEnd = i

            // count1 region: table A (32) vs B (33, fixed 4 bits).
            var bitsA = 0, bitsB = 0
            let lensA = Tables.huffman[32].lens
            var q = bvEnd
            while q < info.count1End {
                let v = Int(ix[q]), w = Int(ix[q + 1]), x = Int(ix[q + 2]), y = Int(ix[q + 3])
                let signs = v + w + x + y
                bitsA += Int(lensA[v * 8 + w * 4 + x * 2 + y]) + signs
                bitsB += 4 + signs
                q += 4
            }
            info.count1Table = bitsB < bitsA ? 1 : 0
            let count1Bits = min(bitsA, bitsB)

            if type != .normal {
                // Window switching: region0 = lines 0..<sfbShort[3]·3 (short) or 0..<sfbLong[8]
                // (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
                let split = min(type == .short ? shortRegion0 : sfbLong[8], bvEnd)
                let r0 = bestTable(ix, 0, split), r1 = bestTable(ix, split, bvEnd)
                info.tableSelect = [r0.table, r1.table, 0]
                info.bits = r0.bits + r1.bits + count1Bits
                return info
            }

            // Long blocks: exhaustive search over (region0_count, region1_count).
            var k = 0
            while k < 22 && sfbLong[k] < bvEnd { k += 1 }
            let nt = candidates.count
            // prefix[t][s] = bits of sfb 0..<s with candidate t, counting only sfbs the table can
            // code; invalid[t][s] = number of sfbs in 0..<s it cannot code. A table is usable for a
            // region only if it can code every sfb in it (an unusable low sfb must not rule the
            // table out for higher regions).
            let inf = Int.max / 4
            var prefix = [[Int]](repeating: [Int](repeating: 0, count: k + 1), count: nt)
            var invalid = prefix
            for s in 0..<k {
                let a = sfbLong[s], b = min(sfbLong[s + 1], bvEnd)
                let m = maxValue(ix, a, b)
                for (ti, t) in candidates.enumerated() {
                    let ok = capacity[t] >= m
                    prefix[ti][s + 1] = prefix[ti][s] + (ok ? rangeBits(ix, a, b, table: t) : 0)
                    invalid[ti][s + 1] = invalid[ti][s] + (ok ? 0 : 1)
                }
            }
            func region(_ s: Int, _ e: Int) -> (table: Int, bits: Int) {
                if s >= e { return (0, 0) }
                var best = (table: 0, bits: inf)
                for ti in 0..<nt where invalid[ti][e] == invalid[ti][s] {
                    let bits = prefix[ti][e] - prefix[ti][s]
                    if bits < best.bits { best = (candidates[ti], bits) }
                }
                return best
            }
            var memo = [Int: (table: Int, bits: Int)]()
            func cachedRegion(_ s: Int, _ e: Int) -> (table: Int, bits: Int) {
                let key = s * 32 + e
                if let r = memo[key] { return r }
                let r = region(s, e)
                memo[key] = r
                return r
            }
            var bestBits = Int.max
            for r0 in 0..<16 {
                for r1 in 0..<8 where r0 + r1 + 2 <= 22 {
                    let a = min(r0 + 1, k), b = min(r0 + r1 + 2, k)
                    let x = cachedRegion(0, a), y = cachedRegion(a, b), z = cachedRegion(b, k)
                    let bits = x.bits + y.bits + z.bits
                    if bits < bestBits {
                        bestBits = bits
                        info.region0Count = r0
                        info.region1Count = r1
                        info.tableSelect = [x.table, y.table, z.table]
                    }
                    if b >= k { break }  // larger r1 gives the same split
                }
                if r0 + 1 >= k { break }
            }
            info.bits = bestBits + count1Bits
            return info
        }
    }

    static func write(_ ix: [Int32], _ sign: [Bool], _ info: HuffInfo, type: BlockType, sfbLong: [Int], shortRegion0: Int,
                      to w: inout BitWriter) {
        let bvEnd = info.bigValues * 2
        let r1Start: Int, r2Start: Int
        if type != .normal {
            r1Start = type == .short ? shortRegion0 : sfbLong[8]; r2Start = 576
        } else {
            r1Start = sfbLong[info.region0Count + 1]
            r2Start = sfbLong[info.region0Count + info.region1Count + 2]
        }
        var i = 0
        while i < bvEnd {
            let t = i < r1Start ? info.tableSelect[0] : (i < r2Start ? info.tableSelect[1] : info.tableSelect[2])
            if t != 0 {
                let h = Tables.huffman[t]
                let x = Int(ix[i]), y = Int(ix[i + 1])
                if h.linbits > 0 {
                    let xx = min(x, 15), yy = min(y, 15)
                    let idx = xx * 16 + yy
                    w.write(Int(h.codes[idx]), Int(h.lens[idx]))
                    if x >= 15 { w.write(x - 15, h.linbits) }
                    if x != 0 { w.write(sign[i] ? 1 : 0, 1) }
                    if y >= 15 { w.write(y - 15, h.linbits) }
                    if y != 0 { w.write(sign[i + 1] ? 1 : 0, 1) }
                } else {
                    let idx = x * h.xlen + y
                    w.write(Int(h.codes[idx]), Int(h.lens[idx]))
                    if x != 0 { w.write(sign[i] ? 1 : 0, 1) }
                    if y != 0 { w.write(sign[i + 1] ? 1 : 0, 1) }
                }
            }
            i += 2
        }
        let h = Tables.huffman[32 + info.count1Table]
        while i < info.count1End {
            let v = Int(ix[i]), x1 = Int(ix[i + 1]), x2 = Int(ix[i + 2]), x3 = Int(ix[i + 3])
            let idx = v * 8 + x1 * 4 + x2 * 2 + x3
            w.write(Int(h.codes[idx]), Int(h.lens[idx]))
            for j in 0..<4 where ix[i + j] != 0 { w.write(sign[i + j] ? 1 : 0, 1) }
            i += 4
        }
    }
}
