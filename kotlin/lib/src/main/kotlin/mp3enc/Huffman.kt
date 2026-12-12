package mp3enc

/** Result of the Huffman analysis of one granule/channel. */
public class HuffInfo {
    /** Number of big-value pairs. */
    @JvmField public var bigValues: Int = 0

    /** Line index after the last count1 quadruple. */
    @JvmField public var count1End: Int = 0
    @JvmField public val tableSelect: IntArray = IntArray(3)
    @JvmField public var region0Count: Int = 0
    @JvmField public var region1Count: Int = 0

    /** Region boundaries in lines (as the decoder derives them, clipped to 2·big_values). */
    @JvmField public var region1Start: Int = 0
    @JvmField public var region2Start: Int = 0

    /** 0 → table 32 (A), 1 → table 33 (B). */
    @JvmField public var count1Table: Int = 0

    /** Total part3 bits. */
    @JvmField public var bits: Int = 0
}

/** Huffman coding of the quantized spectrum (part3), with an optimal region split. */
public object Huffman {
    /** Tables without linbits that may code values up to xlen − 1. */
    internal val SMALL: IntArray = intArrayOf(1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15)
    internal const val INF: Int = 1 shl 24

    /** `[t·256 + x'·16 + y']` = codeword length + sign bits for clamped values x', y' ≤ 15. */
    private val pairBits: IntArray = IntArray(32 * 256) { 255 }.also { t ->
        for (tab in 1 until 32) {
            val h = Tables.huffman[tab]
            for (x in 0 until h.xlen) for (y in 0 until h.xlen) {
                t[tab * 256 + x * 16 + y] = h.lens[x * h.xlen + y] + (if (x > 0) 1 else 0) + (if (y > 0) 1 else 0)
            }
        }
    }
    private val xlen = IntArray(34) { Tables.huffman[it].xlen }
    private val linbits = IntArray(34) { Tables.huffman[it].linbits }

    /**
     * Cost of lines [a, b) with every table (INF where the table cannot code them).
     * Returns the maximum value in the range.
     */
    internal fun segmentCosts(ix: IntArray, a: Int, b: Int, out: IntArray, pairs: IntArray): Int {
        if (a >= b) {
            out.fill(0)
            return 0
        }
        out.fill(INF)
        val pb = pairBits
        // One pass: maximum, clamped pair indices and the escape-table sums.
        var max = 0
        var b16 = 0
        var b24 = 0
        var n15 = 0
        var np = 0
        var i = a
        while (i + 1 < b) {
            val p0 = ix[i]
            val p1 = ix[i + 1]
            if (p0 > max) max = p0
            if (p1 > max) max = p1
            val idx = minOf(p0, 15) * 16 + minOf(p1, 15)
            pairs[np++] = idx
            b16 += pb[16 * 256 + idx]
            b24 += pb[24 * 256 + idx]
            n15 += (if (p0 >= 15) 1 else 0) + (if (p1 >= 15) 1 else 0)
            i += 2
        }
        if (i < b && ix[i] > max) max = ix[i] // odd length: the last line only counts for the maximum
        if (max == 0) out[0] = 0
        if (max <= 15) {
            for (t in SMALL) {
                if (max >= xlen[t]) continue
                val base = t * 256
                var c = 0
                for (k in 0 until np) c += pb[base + pairs[k]]
                out[t] = c
            }
        }
        for (t in 16 until 32) {
            val lb = linbits[t]
            if (max.toLong() < 15L + (1L shl lb)) {
                out[t] = (if (t < 24) b16 else b24) + lb * n15
            }
        }
        return max
    }

    /** Cheapest table for a region with maximum value `max`: returns table · 2^32 + cost. */
    internal inline fun bestTable(max: Int, cost: (Int) -> Int): Long {
        if (max == 0) return 0L
        var bt = 0
        var bc = INF
        // Escape tables (16..31) may also be cheapest for values ≤ 15; INF costs rule out tables
        // that cannot code `max`.
        if (max <= 15) {
            for (t in SMALL) {
                val c = cost(t)
                if (c < bc) {
                    bt = t; bc = c
                }
            }
        }
        for (t in 16 until 32) {
            val c = cost(t)
            if (c < bc) {
                bt = t; bc = c
            }
        }
        return (bt.toLong() shl 32) or bc.toLong()
    }

    /**
     * Choose big_values / count1 split, region split and tables; count the part3 bits.
     * `shortRegion0`: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
     */
    public fun analyze(ix: IntArray, blockType: Int, sfbLong: IntArray, shortRegion0: Int): HuffInfo {
        val info = HuffInfo()
        HuffAnalyzer().analyze(ix, blockType, sfbLong, shortRegion0, info)
        return info
    }

    private fun writeValueExtra(bw: BitWriter, v: Int, neg: Boolean, linbits: Int) {
        if (linbits > 0 && v >= 15) bw.put(v - 15, linbits)
        if (v != 0) bw.put(if (neg) 1 else 0, 1)
    }

    /** Write part3 for one granule/channel. `neg[i]` is the sign of line i. */
    public fun write(bw: BitWriter, ix: IntArray, neg: BooleanArray, info: HuffInfo) {
        val bigEnd = 2 * info.bigValues
        var i = 0
        while (i < bigEnd) {
            val t = when {
                i < info.region1Start -> info.tableSelect[0]
                i < info.region2Start -> info.tableSelect[1]
                else -> info.tableSelect[2]
            }
            if (t != 0) {
                val h = Tables.huffman[t]
                val x = ix[i]
                val y = ix[i + 1]
                val xc = if (h.linbits > 0) minOf(x, 15) else x
                val yc = if (h.linbits > 0) minOf(y, 15) else y
                val idx = xc * h.xlen + yc
                bw.put(h.codes[idx], h.lens[idx])
                writeValueExtra(bw, x, neg[i], h.linbits)
                writeValueExtra(bw, y, neg[i + 1], h.linbits)
            }
            i += 2
        }
        val h = Tables.huffman[32 + info.count1Table]
        i = bigEnd
        while (i < info.count1End) {
            val idx = 8 * ix[i] + 4 * ix[i + 1] + 2 * ix[i + 2] + ix[i + 3]
            bw.put(h.codes[idx], h.lens[idx])
            for (k in 0 until 4) if (ix[i + k] != 0) bw.put(if (neg[i + k]) 1 else 0, 1)
            i += 4
        }
    }
}

/** Huffman analysis with reusable scratch buffers (one per quantizer; not thread-safe). */
public class HuffAnalyzer {
    private companion object {
        val SMALL_TABLES = intArrayOf(1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15)
    }

    private val costs = IntArray(32)
    private val pairs = IntArray(288)
    private val prefix = IntArray(23 * 32) // [s·32 + t]
    private val segMax = IntArray(22)
    private val memo = LongArray(23 * 23)
    private val memoGen = IntArray(23 * 23)
    private var gen = 0

    /**
     * Choose big_values / count1 split, region split and tables; count the part3 bits into `info`.
     * `shortRegion0`: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
     */
    public fun analyze(ix: IntArray, blockType: Int, sfbLong: IntArray, shortRegion0: Int, info: HuffInfo) {
        var i = 576
        while (i > 1 && ix[i - 1] == 0 && ix[i - 2] == 0) i -= 2
        val count1End = i
        while (i > 3 && ix[i - 1] <= 1 && ix[i - 2] <= 1 && ix[i - 3] <= 1 && ix[i - 4] <= 1) i -= 4
        val bigEnd = i

        // count1 region: table A vs table B (fixed 4 bits).
        var ca = 0
        var cb = 0
        val hl32 = Tables.huffman[32].lens
        var q = bigEnd
        while (q + 3 < count1End) {
            val idx = 8 * ix[q] + 4 * ix[q + 1] + 2 * ix[q + 2] + ix[q + 3]
            val signs = ix[q] + ix[q + 1] + ix[q + 2] + ix[q + 3]
            ca += hl32[idx] + signs
            cb += 4 + signs
            q += 4
        }
        info.bigValues = bigEnd / 2
        info.count1End = count1End
        info.count1Table = if (cb < ca) 1 else 0
        info.region0Count = 0
        info.region1Count = 0
        val costs = costs
        val bigBits: Int
        if (blockType != 0) {
            // Window switching: region0 = lines 0..sfbShort[3]·3 (short) or 0..sfbLong[8]
            // (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
            val r1 = minOf(if (blockType == 2) shortRegion0 else sfbLong[8], bigEnd)
            val m0 = Huffman.segmentCosts(ix, 0, r1, costs, pairs)
            val b0 = Huffman.bestTable(m0) { costs[it] }
            val m1 = Huffman.segmentCosts(ix, r1, bigEnd, costs, pairs)
            val b1 = Huffman.bestTable(m1) { costs[it] }
            info.tableSelect[0] = (b0 ushr 32).toInt()
            info.tableSelect[1] = (b1 ushr 32).toInt()
            info.tableSelect[2] = 0
            info.region1Start = r1
            info.region2Start = bigEnd
            bigBits = b0.toInt() + b1.toInt()
        } else {
            // Segments = scalefactor bands clipped to the big-values region.
            var nseg = 0
            while (nseg < 22 && sfbLong[nseg] < bigEnd) nseg++
            for (t in 0 until 32) prefix[t] = 0
            for (s in 0 until nseg) {
                segMax[s] = Huffman.segmentCosts(ix, sfbLong[s], minOf(sfbLong[s + 1], bigEnd), costs, pairs)
                for (t in 0 until 32) prefix[(s + 1) * 32 + t] = prefix[s * 32 + t] + costs[t]
            }
            gen++
            var bestC = Int.MAX_VALUE
            var bestR0 = 0
            var bestR1 = 0
            var bt0 = 0
            var bt1 = 0
            var bt2 = 0
            for (r0 in 0 until 16) {
                for (r1 in 0 until 8) {
                    if (r0 + r1 + 2 > 22) continue
                    val a1 = minOf(r0 + 1, nseg)
                    val a2 = minOf(r0 + r1 + 2, nseg)
                    val x0 = region(0, a1)
                    val x1 = region(a1, a2)
                    val x2 = region(a2, nseg)
                    val c = x0.toInt() + x1.toInt() + x2.toInt()
                    if (c < bestC) {
                        bestC = c; bestR0 = r0; bestR1 = r1
                        bt0 = (x0 ushr 32).toInt(); bt1 = (x1 ushr 32).toInt(); bt2 = (x2 ushr 32).toInt()
                    }
                }
            }
            info.tableSelect[0] = bt0
            info.tableSelect[1] = bt1
            info.tableSelect[2] = bt2
            info.region0Count = bestR0
            info.region1Count = bestR1
            info.region1Start = minOf(sfbLong[bestR0 + 1], bigEnd)
            info.region2Start = minOf(sfbLong[bestR0 + bestR1 + 2], bigEnd)
            bigBits = bestC
        }
        info.bits = bigBits + minOf(ca, cb)
    }

    /** Cheapest table and cost (table · 2^32 + cost) for segments [a, b), memoized. */
    private fun region(a: Int, b: Int): Long {
        if (a >= b) return 0L
        val k = a * 23 + b
        if (memoGen[k] != gen) {
            var max = 0
            for (s in a until b) if (segMax[s] > max) max = segMax[s]
            memo[k] = if (max == 0) 0L else {
                // Same candidate order and strict '<' as Huffman.bestTable.
                val p = prefix
                val ob = b * 32
                val oa = a * 32
                var bt = 0
                var bc = Huffman.INF
                if (max <= 15) {
                    for (t in SMALL_TABLES) {
                        val c = p[ob + t] - p[oa + t]
                        if (c < bc) {
                            bt = t; bc = c
                        }
                    }
                }
                for (t in 16 until 32) {
                    val c = p[ob + t] - p[oa + t]
                    if (c < bc) {
                        bt = t; bc = c
                    }
                }
                (bt.toLong() shl 32) or bc.toLong()
            }
            memoGen[k] = gen
        }
        return memo[k]
    }
}
