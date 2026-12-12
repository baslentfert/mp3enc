package mp3enc

/* Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
 * to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0. */

/** Quantizer parameters of one granule/channel. */
public class Params(
    @JvmField public var gg: Int,
    /** Scalefactors by slot (long: sfb 0..20, short: 3·sfb + window). */
    @JvmField public val sf: IntArray,
    @JvmField public var scalefacScale: Boolean,
    @JvmField public var preflag: Boolean,
) {
    public fun m(): Int = if (scalefacScale) 4 else 2

    /** Quantizer step exponent of a band. */
    public fun q(b: Band): Int =
        if (b.sf >= 0) gg - 210 - m() * (sf[b.sf] + (if (preflag) b.pretab else 0)) else gg - 210

    public fun copy(): Params = Params(gg, sf.copyOf(), scalefacScale, preflag)

    override fun equals(other: Any?): Boolean = other is Params && gg == other.gg &&
        sf.contentEquals(other.sf) && scalefacScale == other.scalefacScale && preflag == other.preflag

    override fun hashCode(): Int = gg * 31 + sf.contentHashCode()
}

/** A fully coded granule/channel. */
public class Coded(
    @JvmField public val blockType: Int,
    @JvmField public val params: Params,
    @JvmField public val ix: IntArray,
    @JvmField public val neg: BooleanArray,
    @JvmField public val huff: HuffInfo,
    @JvmField public var scalefacCompress: Int,
    @JvmField public var part2Bits: Int,
) {
    /** Only meaningful for granule 1. */
    @JvmField public val scfsi: BooleanArray = BooleanArray(4)

    public fun part2_3Length(): Int = part2Bits + huff.bits

    /** Apply scfsi against granule 0 of the same channel (both must be non-short). */
    public fun applyScfsi(gr0: Coded) {
        if (blockType == 2 || gr0.blockType == 2) return
        for (g in 0 until 4) {
            var eq = true
            for (i in Quantize.SCFSI_START[g] until Quantize.SCFSI_END[g]) if (params.sf[i] != gr0.params.sf[i]) eq = false
            scfsi[g] = eq
        }
        val r = Quantize.scalefactorCompress(params.sf, false, scfsi)
        scalefacCompress = (r ushr 32).toInt()
        part2Bits = r.toInt()
    }
}

/** Decoded LSF scalefac_compress: slen and slots per partition, preflag. */
public class LsfSlen(public val slen: IntArray, public val nr: IntArray, public val preflag: Boolean)

public object Quantize {
    public const val MAX_IX: Int = 8191
    public const val Q_LO: Int = -210
    public const val Q_HI: Int = 45

    /** Lowest q reachable: gg 0 − 210 − 4·(15 + 3). */
    public const val Q_TABLE_MIN: Int = -290

    public val SLEN1: IntArray = intArrayOf(0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4)
    public val SLEN2: IntArray = intArrayOf(0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3)

    /** scfsi groups of long-block scalefactor bands: [start, end). */
    public val SCFSI_START: IntArray = intArrayOf(0, 6, 11, 16)
    public val SCFSI_END: IntArray = intArrayOf(6, 11, 16, 21)

    /** ix^(4/3). */
    @JvmField public val pow43: DoubleArray = DoubleArray(MAX_IX + 1) { LibM.pow(it.toDouble(), 4.0 / 3.0) }

    /** 2^(q/4) and 2^(−3q/16), indexed by q − Q_TABLE_MIN. */
    @JvmField public val step: DoubleArray = DoubleArray(Q_HI - Q_TABLE_MIN + 1) { LibM.pow(2.0, (it + Q_TABLE_MIN).toDouble() / 4.0) }
    @JvmField public val inv34: DoubleArray = DoubleArray(Q_HI - Q_TABLE_MIN + 1) { LibM.pow(2.0, -0.1875 * (it + Q_TABLE_MIN).toDouble()) }

    public fun bitsNeeded(v: Int): Int = 32 - Integer.numberOfLeadingZeros(maxOf(v, 0))

    /** Choose scalefac_compress with minimal part2 bits; returns index · 2^32 + bits. */
    public fun scalefactorCompress(sf: IntArray, short: Boolean, scfsi: BooleanArray): Long {
        var max1 = 0
        var max2 = 0
        var n1 = 0
        var n2 = 0
        if (short) {
            for (i in 0 until 18) max1 = maxOf(max1, sf[i])
            for (i in 18 until 36) max2 = maxOf(max2, sf[i])
            n1 = 18; n2 = 18
        } else {
            for (g in 0 until 4) {
                if (scfsi[g]) continue
                val a = SCFSI_START[g]
                val b = SCFSI_END[g]
                var m = sf[a]
                for (i in a + 1 until b) m = maxOf(m, sf[i])
                if (g < 2) {
                    max1 = maxOf(max1, m); n1 += b - a
                } else {
                    max2 = maxOf(max2, m); n2 += b - a
                }
            }
        }
        val need1 = bitsNeeded(max1)
        val need2 = bitsNeeded(max2)
        var best = -1
        var bestBits = Int.MAX_VALUE
        for (c in 0 until 16) {
            if (SLEN1[c] >= need1 && SLEN2[c] >= need2) {
                val bits = n1 * SLEN1[c] + n2 * SLEN2[c]
                if (bits < bestBits) {
                    best = c; bestBits = bits
                }
            }
        }
        check(best >= 0) { "scalefactors exceed their limits" }
        return (best.toLong() shl 32) or bestBits.toLong()
    }

    /**
     * LSF scalefactor partitions (number of scalefactor slots per slen group), ISO 13818-3
     * Table B.6 without intensity stereo: `[table][long = 0 | short = 1]`.
     */
    private val LSF_NR = arrayOf(
        arrayOf(intArrayOf(6, 5, 5, 5), intArrayOf(9, 9, 9, 9)),
        arrayOf(intArrayOf(6, 5, 7, 3), intArrayOf(9, 9, 12, 6)),
        arrayOf(intArrayOf(11, 10, 0, 0), intArrayOf(18, 18, 0, 0)),
    )

    /** Largest slen per partition that each LSF table can signal. */
    private val LSF_MAX_SLEN = arrayOf(intArrayOf(4, 4, 3, 3), intArrayOf(4, 4, 3, 0), intArrayOf(3, 2, 0, 0))

    /** Decode an LSF scalefac_compress (0..511, no intensity stereo). */
    public fun lsfSlen(c: Int, short: Boolean): LsfSlen {
        val t: Int
        val slen: IntArray
        val preflag: Boolean
        if (c < 400) {
            t = 0; slen = intArrayOf((c shr 4) / 5, (c shr 4) % 5, (c and 15) shr 2, c and 3); preflag = false
        } else if (c < 500) {
            val d = c - 400
            t = 1; slen = intArrayOf((d shr 2) / 5, (d shr 2) % 5, d and 3, 0); preflag = false
        } else {
            val d = c - 500
            t = 2; slen = intArrayOf(d / 3, d % 3, 0, 0); preflag = true
        }
        return LsfSlen(slen, LSF_NR[t][if (short) 1 else 0], preflag)
    }

    /** Result of [lsfScalefactorCompress]. */
    public class LsfCompress(public val compress: Int, public val bits: Int, public val preflag: Boolean) {
        override fun equals(other: Any?): Boolean =
            other is LsfCompress && compress == other.compress && bits == other.bits && preflag == other.preflag
        override fun hashCode(): Int = compress * 31 + bits
        override fun toString(): String = "($compress, $bits, $preflag)"
    }

    /**
     * Cheapest LSF scalefactor encoding for the canonical scalefactors `sf` (preflag not applied).
     * Table 2 (which implies preflag) is only tried for long blocks, with pretab subtracted.
     */
    public fun lsfScalefactorCompress(sf: IntArray, short: Boolean): LsfCompress {
        var bestC = -1
        var bestBits = 0
        var bestPre = false
        val v = IntArray(39)
        val slen = IntArray(4)
        for (t in 0 until 3) {
            if (t == 2 && short) continue
            System.arraycopy(sf, 0, v, 0, 39)
            if (t == 2) {
                var under = false
                for (b in 11 until 21) if (v[b] < PRETAB[b]) under = true
                if (under) continue
                for (b in 11 until 21) v[b] -= PRETAB[b]
            }
            val nr = LSF_NR[t][if (short) 1 else 0]
            var slot = 0
            var ok = true
            for (i in 0 until 4) {
                var m = 0
                if (nr[i] > 0) {
                    m = v[slot]
                    for (k in slot + 1 until slot + nr[i]) m = maxOf(m, v[k])
                }
                slot += nr[i]
                slen[i] = bitsNeeded(m)
                ok = ok and (slen[i] <= LSF_MAX_SLEN[t][i])
            }
            if (!ok) continue
            var bits = 0
            for (i in 0 until 4) bits += nr[i] * slen[i]
            val c = when (t) {
                0 -> ((slen[0] * 5 + slen[1]) shl 4) + (slen[2] shl 2) + slen[3]
                1 -> 400 + (((slen[0] * 5 + slen[1]) shl 2) + slen[2])
                else -> 500 + (slen[0] * 3 + slen[1])
            }
            if (bestC < 0 || bits < bestBits) {
                bestC = c; bestBits = bits; bestPre = t == 2
            }
        }
        check(bestC >= 0) { "scalefactors exceed their limits" }
        return LsfCompress(bestC, bestBits, bestPre)
    }

    internal fun ceilDiv(a: Int, m: Int): Int = -Math.floorDiv(-a, m)
}

/** Quantization of one granule/channel spectrum. */
public class Quantizer(
    private val layout: Layout,
    private val blockType: Int,
    private val sfbLong: IntArray,
    xr: DoubleArray,
    private val xmin: DoubleArray,
) {
    private val xabs = DoubleArray(576)
    private val x34 = DoubleArray(576)
    private val neg = BooleanArray(576)
    private val ix = IntArray(576)
    private val tn = Tuning.current
    private val huff = HuffAnalyzer()
    private val info = HuffInfo()

    /** End of Huffman region0 in short blocks: 3 · sfbShort[3] (band 3 of window 0). */
    private val shortRegion0 = if (layout.short) 3 * layout.bands[9].lo else 36

    init {
        for (i in 0 until 576) {
            val a = Math.abs(xr[i])
            xabs[i] = a
            x34[i] = Math.sqrt(a) * Math.sqrt(Math.sqrt(a)) // |x|^0.75
            neg[i] = xr[i] < 0.0
        }
    }

    /** Quantization noise of a band at step q, or -1 if some ix > 8191. */
    private fun bandNoise(b: Band, q: Int): Double {
        val k = q - Quantize.Q_TABLE_MIN
        val inv = Quantize.inv34[k]
        val step = Quantize.step[k]
        val pow43 = Quantize.pow43
        var noise = 0.0
        for (i in b.start until b.end) {
            val v = x34[i] * inv + 0.4054
            if (v >= (Quantize.MAX_IX + 1).toDouble()) return -1.0
            val d = xabs[i] - pow43[v.toInt()] * step
            noise += d * d
        }
        return noise
    }

    private fun ok(b: Band, q: Int, xmin: Double): Boolean {
        val n = bandNoise(b, q)
        return n >= 0.0 && n <= xmin
    }

    /** Step 1: largest q with noise ≤ xmin and no overflow. */
    private fun bandQ(b: Band, xmin: Double): Int {
        var en = -0.0 // Rust's f64 Sum starts at -0.0
        for (i in b.start until b.end) en += xabs[i] * xabs[i]
        if (en <= xmin) return Quantize.Q_HI
        var max34 = 0.0
        for (i in b.start until b.end) max34 = fmax(max34, x34[i])
        // Smallest q without overflow: max34·2^(−3q/16) + 0.4054 < 8192.
        var qmin = Math.floor((-LibM.log2((Quantize.MAX_IX.toDouble() + 0.5) / max34)) / 0.1875).toInt()
        qmin = qmin.coerceIn(Quantize.Q_LO, Quantize.Q_HI)
        while (qmin < Quantize.Q_HI && bandNoise(b, qmin) < 0.0) qmin++
        if (!ok(b, qmin, xmin)) return qmin
        if (ok(b, Quantize.Q_HI, xmin)) return Quantize.Q_HI
        var lo = qmin
        var hi = Quantize.Q_HI
        while (hi - lo > 1) {
            val mid = (lo + hi) / 2
            if (ok(b, mid, xmin)) lo = mid else hi = mid
        }
        return lo
    }

    /** Quantize all lines into `ix`; false on overflow. */
    private fun quantize(p: Params): Boolean {
        for (b in layout.bands) {
            val q = maxOf(p.q(b), Quantize.Q_TABLE_MIN)
            val inv = Quantize.inv34[q - Quantize.Q_TABLE_MIN]
            for (i in b.start until b.end) {
                val v = x34[i] * inv + 0.4054
                if (v >= (Quantize.MAX_IX + 1).toDouble()) return false
                ix[i] = v.toInt()
            }
        }
        return true
    }

    private fun part2Bits(p: Params): Int =
        if (layout.lsf) Quantize.lsfScalefactorCompress(p.sf, layout.short).bits
        else Quantize.scalefactorCompress(p.sf, layout.short, NO_SCFSI).toInt()

    /** Total bits (part2 + part3) for parameters, or -1 on overflow. */
    public fun bits(p: Params): Long {
        if (!quantize(p)) return -1
        huff.analyze(ix, blockType, sfbLong, shortRegion0, info)
        return (part2Bits(p) + info.bits).toLong()
    }

    /** Ideal (noise-shaped) parameters, DESIGN §7 steps 1–4. */
    public fun ideal(): Params {
        val bands = layout.bands
        val qb = IntArray(bands.size) { bandQ(bands[it], xmin[it]) }

        // Gain set by the coarsest band that actually needs coding (bands whose energy is
        // below the mask, q = 45, do not pin the gain).
        var maxq = Int.MIN_VALUE
        var tail = Int.MAX_VALUE
        var anySfBand = Int.MIN_VALUE
        for (i in bands.indices) {
            val q = qb[i]
            if (bands[i].hasSf) {
                anySfBand = maxOf(anySfBand, q)
                if (q < Quantize.Q_HI) maxq = maxOf(maxq, q)
            } else {
                tail = minOf(tail, q + 210 + tn.tailSlack)
            }
        }
        if (maxq == Int.MIN_VALUE) maxq = anySfBand

        // Every scalefac_scale / preflag combination meets the mask (rounding only makes steps
        // finer); take the cheapest. Preflag widens the range of bands 11–20 by pretab, which
        // often keeps the finer scalefac_scale = 0 usable.
        val preflags = if (layout.short || layout.lsf) NO_PRE else BOTH_PRE
        var best: Params? = null
        var bestBits = 0L
        for (scale in BOTH_PRE) {
            for (pre in preflags) {
                val p = candidate(qb, maxq, tail, scale, pre)
                while (!quantize(p) && p.gg < 255) p.gg++
                val r = bits(p)
                val bits = if (r < 0) 0xFFFFFFFFL else r
                if (best == null || bits < bestBits) {
                    best = p; bestBits = bits
                }
            }
        }
        return best!!
    }

    /**
     * Ideal parameters for one scalefac_scale / preflag choice: gain pinned by the coarsest
     * band (or lowered until every band's step fits the scalefactor range).
     */
    private fun candidate(qb: IntArray, maxq: Int, tail: Int, scale: Boolean, pre: Boolean): Params {
        val bands = layout.bands
        val m = if (scale) 4 else 2
        var lim = Int.MAX_VALUE
        for (i in bands.indices) {
            val b = bands[i]
            if (b.hasSf) lim = minOf(lim, qb[i] + 210 + m * (b.sfmax + (if (pre) b.pretab else 0)))
        }
        val gg = minOf(minOf(maxq + 210, lim), tail).coerceIn(0, 255)
        val p = Params(gg, IntArray(39), scale, pre)
        for (i in bands.indices) {
            val b = bands[i]
            if (b.hasSf) {
                p.sf[b.sf] = (Quantize.ceilDiv(gg - 210 - qb[i], m) - (if (pre) b.pretab else 0)).coerceIn(0, b.sfmax)
            }
        }
        return p
    }

    private fun feasible(p: Params, maxBits: Long): Boolean {
        val b = bits(p)
        return b >= 0 && b <= maxBits
    }

    /** Smallest gg in [lo, hi] with bits ≤ maxBits, given that `hi` is feasible. */
    private fun searchGg(p: Params, lo0: Int, hi0: Int, maxBits: Long): Params {
        val t = p.copy()
        t.gg = lo0
        if (feasible(t, maxBits)) return t
        var lo = lo0
        var hi = hi0
        while (hi - lo > 1) {
            t.gg = (lo + hi) / 2
            if (feasible(t, maxBits)) hi = t.gg else lo = t.gg
        }
        t.gg = hi
        return t
    }

    /** Raise the global gain (sf fixed) until the granule fits `maxBits` (an unsigned 32-bit budget). */
    public fun fit(p: Params, maxBits: Long): Params {
        if (feasible(p, maxBits)) return p.copy()
        var t = p.copy()
        t.gg = 255
        if (!feasible(t, maxBits)) {
            // Scalefactors too costly: fall back to flat quantization.
            t = Params(255, IntArray(39), false, false)
            return searchGg(t, 0, 255, maxBits)
        }
        return searchGg(p, p.gg, 255, maxBits)
    }

    private var worstSlot = -1

    /**
     * Over-noise of a quantization: Σ over bands of max(0, 10·log10(noise / xmin)) in dB;
     * [worstSlot] = scalefactor slot of the worst band that can still be amplified (or -1).
     */
    private fun overNoise(p: Params): Double {
        var sum = 0.0
        var worst = -1
        var worstDb = 0.0
        val bands = layout.bands
        for (i in bands.indices) {
            val b = bands[i]
            val q = p.q(b).coerceIn(Quantize.Q_TABLE_MIN, Quantize.Q_HI)
            val noise = bandNoise(b, q)
            if (noise < 0.0) continue
            val ratio = noise / fmax(xmin[i], 1e-30)
            if (ratio <= 1.0) continue
            val db = 10.0 * LibM.log10(ratio)
            sum += db
            if (b.hasSf && p.sf[b.sf] < b.sfmax && (worst < 0 || db > worstDb)) {
                worst = b.sf; worstDb = db
            }
        }
        worstSlot = worst
        return sum
    }

    /**
     * Outer loop (as in ISO/LAME): after the budget fit, amplify the band furthest above its
     * allowed noise by one scalefactor step, refit the global gain to the budget, and keep the
     * variant with the least total over-noise. `p` must already fit `maxBits`.
     */
    public fun outerLoop(p: Params, maxBits: Long): Params {
        val iters = tn.outerIter.let { if (it.isNaN() || it <= 0.0) 0 else if (it >= Int.MAX_VALUE) Int.MAX_VALUE else it.toInt() }
        var best = p.copy()
        var bestOver = overNoise(p)
        var worst = worstSlot
        var cur = p.copy()
        for (it in 0 until iters) {
            if (worst < 0) break
            if (bestOver <= 0.0) break
            cur.sf[worst] += 1
            val t = cur.copy()
            t.gg = 255
            if (!feasible(t, maxBits)) break
            cur = searchGg(cur, cur.gg, 255, maxBits)
            val over = overNoise(cur)
            worst = worstSlot
            if (over < bestOver) {
                bestOver = over
                best = cur.copy()
            }
        }
        return best
    }

    /** Lower the global gain (sf fixed) to use up to `target` bits. */
    public fun fill(p: Params, target: Long): Params {
        if (!feasible(p, target)) return fit(p, target)
        return searchGg(p, maxOf(p.gg - 60, 0), p.gg, target)
    }

    /** Final quantization and Huffman analysis. */
    public fun finish(p: Params): Coded {
        check(quantize(p)) { "finish() called with overflowing parameters" }
        val huff = HuffInfo()
        this.huff.analyze(ix, blockType, sfbLong, shortRegion0, huff)
        val params = p.copy()
        val compress: Int
        val part2: Int
        if (layout.lsf) {
            val r = Quantize.lsfScalefactorCompress(p.sf, layout.short)
            if (r.preflag) {
                // Same step sizes, signalled through pretab.
                for (b in 11 until 21) params.sf[b] -= PRETAB[b]
                params.preflag = true
            }
            compress = r.compress; part2 = r.bits
        } else {
            val r = Quantize.scalefactorCompress(p.sf, layout.short, NO_SCFSI)
            compress = (r ushr 32).toInt(); part2 = r.toInt()
        }
        return Coded(blockType, params, ix.copyOf(), neg.copyOf(), huff, compress, part2)
    }

    private companion object {
        val NO_SCFSI = BooleanArray(4)
        val NO_PRE = booleanArrayOf(false)
        val BOTH_PRE = booleanArrayOf(false, true)
    }
}
