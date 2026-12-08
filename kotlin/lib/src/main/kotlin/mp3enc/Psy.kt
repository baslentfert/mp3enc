package mp3enc

/* MDCT-domain psychoacoustic model (DESIGN §5). Spectrum units: full scale = 1.0. */

/** Rust `f64::max`: ignores a NaN operand (Math.max would propagate it). */
internal fun fmax(a: Double, b: Double): Double = if (a.isNaN()) b else if (b.isNaN()) a else Math.max(a, b)

/** Rust `f64::min`: ignores a NaN operand. */
internal fun fmin(a: Double, b: Double): Double = if (a.isNaN()) b else if (b.isNaN()) a else Math.min(a, b)

/** Rust `f64::clamp` (NaN stays NaN). */
internal fun fclamp(x: Double, lo: Double, hi: Double): Double = if (x < lo) lo else if (x > hi) hi else x

/** Rust `f64::powi` (compiler-rt `__powidf2`: binary exponentiation). */
internal fun powi(x: Double, n: Int): Double {
    var a = x
    var b = n
    val recip = b < 0
    var r = 1.0
    while (true) {
        if (b and 1 != 0) r *= a
        b /= 2
        if (b == 0) break
        a *= a
    }
    return if (recip) 1.0 / r else r
}

/** Band energies and allowed noise, indexed like `Layout.bands`. */
public class BandStats(@JvmField public val en: DoubleArray, @JvmField public var xmin: DoubleArray)

/** Per-channel model state: thresholds (pre-ATH, after pre-echo limiting) of the previous granule. */
public class PsyState {
    /** 0 = none, 1 = long (22 values), 2 = short (limited thresholds of the last window, 13 values). */
    internal var kind = 0
    internal val long = DoubleArray(22)
    internal val short = DoubleArray(13)
}

public object PsyMath {
    /** Small energy added in the tonality measure (full-scale units). */
    internal const val TONALITY_EPS = 1e-14

    public fun bark(f: Double): Double = 13.0 * LibM.atan(0.00076 * f) + 3.5 * LibM.atan(powi(f / 7500.0, 2))

    /** Absolute threshold of hearing in dB SPL (Terhardt), f in Hz. */
    public fun athDb(fHz: Double): Double {
        val f = fmax(fHz / 1000.0, 0.02)
        return 3.64 * LibM.pow(f, -0.8) - 6.5 * LibM.exp(-0.6 * powi(f - 3.3, 2)) + 0.001 * powi(f, 4)
    }

    /** Schroeder spreading function in dB, dz = maskee − masker (bark). */
    internal fun spreadingDb(dz: Double): Double {
        val t = dz + 0.474
        return 15.81 + 7.5 * t - 17.5 * Math.sqrt(1.0 + t * t)
    }

    /** Perceptual entropy estimate: Σ W_b · ½·log2(max(1, en_b / xmin_b)). */
    public fun perceptualEntropy(layout: Layout, en: DoubleArray, xmin: DoubleArray): Double {
        var s = -0.0 // Rust's f64 Sum starts at -0.0
        for (i in layout.bands.indices) {
            s += layout.bands[i].width.toDouble() * 0.5 * LibM.log2(fmax(en[i] / xmin[i], 1.0))
        }
        return s
    }

    /** Band energies of a spectrum. */
    public fun bandEnergies(layout: Layout, xr: DoubleArray, off: Int = 0): DoubleArray {
        val out = DoubleArray(layout.bands.size)
        for ((k, b) in layout.bands.withIndex()) {
            var s = -0.0
            for (i in b.start until b.end) s += xr[off + i] * xr[off + i]
            out[k] = s
        }
        return out
    }
}

/** Precomputed per-part tables for one layout. */
private class PartTables(layout: Layout, athOff: Double) {
    val parts = layout.parts

    /** Linear spreading factor, `[maskee * parts + masker]`. */
    val spread = DoubleArray(parts * parts)

    /** 1 / Σ_j spread[b][j] (model-2 style renormalization). */
    val norm = DoubleArray(parts)

    /** ATH energy per part (band width × min line ATH). */
    val ath = DoubleArray(parts)

    /** Tonal masking offset in dB per part: max(tmn, tmn_bark + z). */
    val tmnDb = DoubleArray(parts)

    /** Spectral tilt of the allowed noise: 10^(tilt·(z − 10)/10). */
    val tilt = DoubleArray(parts)

    init {
        val z = DoubleArray(parts)
        for (b in layout.bands) {
            if (b.window != 0) continue
            val center = (b.lo + b.hi).toDouble() / 2.0 * layout.lineHz
            z[b.part] = PsyMath.bark(center)
            var minLine = Double.POSITIVE_INFINITY
            for (i in b.lo until b.hi) {
                minLine = fmin(minLine, LibM.pow(10.0, (PsyMath.athDb((i.toDouble() + 0.5) * layout.lineHz) + athOff) / 10.0))
            }
            ath[b.part] = (b.hi - b.lo).toDouble() * minLine
        }
        for (b in 0 until parts) {
            for (j in 0 until parts) {
                val sf = PsyMath.spreadingDb(z[b] - z[j])
                spread[b * parts + j] = if (sf < -60.0) 0.0 else LibM.pow(10.0, sf / 10.0)
            }
        }
        for (b in 0 until parts) {
            var s = -0.0
            for (j in 0 until parts) s += spread[b * parts + j]
            norm[b] = 1.0 / s
        }
        val tn = Tuning.current
        for (b in 0 until parts) {
            tmnDb[b] = fmax(tn.tmnBark + z[b], tn.tmn)
            tilt[b] = LibM.pow(10.0, tn.tilt * (z[b] - 10.0) / 10.0)
        }
    }
}

public class Psy(layouts: Layouts, qDb: Double, athOff: Double) {
    private val long = PartTables(layouts.long, athOff)
    private val short = PartTables(layouts.short, athOff)

    /** 10^(Q_DB/10). */
    private val qGain = LibM.pow(10.0, qDb / 10.0)

    /** Long band line ranges (to map a long threshold onto short bands). */
    private val longStart = IntArray(layouts.long.bands.size) { layouts.long.bands[it].start }
    private val longEnd = IntArray(layouts.long.bands.size) { layouts.long.bands[it].end }
    private val tn = Tuning.current

    private val cp = DoubleArray(577)
    private val cl = DoubleArray(577)

    /** Analyze `xr[off until off + 576]`. */
    public fun analyze(state: PsyState, layout: Layout, xr: DoubleArray, off: Int = 0): BandStats {
        val tabs = if (layout.short) short else long
        val bands = layout.bands
        val nb = bands.size
        val en = DoubleArray(nb)
        for (k in 0 until nb) {
            val band = bands[k]
            var s = -0.0 // Rust's f64 Sum starts at -0.0
            for (i in band.start until band.end) s += xr[off + i] * xr[off + i]
            en[k] = s
        }

        // Tonality (long blocks only): flatness over the band widened by max(8, W) lines
        // on each side, via prefix sums of p and ln p.
        val tonality = DoubleArray(nb)
        if (!layout.short) {
            cp[0] = 0.0
            cl[0] = 0.0
            for (i in 0 until 576) {
                val p = xr[off + i] * xr[off + i] + PsyMath.TONALITY_EPS
                cp[i + 1] = cp[i] + p
                cl[i + 1] = cl[i] + LibM.ln(p)
            }
            for (k in 0 until nb) {
                val band = bands[k]
                val ext = maxOf(band.width, tn.tonExt)
                val lo = maxOf(band.start - ext, 0)
                val hi = minOf(band.end + ext, 576)
                val n = (hi - lo).toDouble()
                val geoOverMean = LibM.exp((cl[hi] - cl[lo]) / n) / ((cp[hi] - cp[lo]) / n)
                val sfm = 10.0 * LibM.log10(geoOverMean)
                tonality[k] = fclamp((-sfm - tn.tonLo) / tn.tonRange, 0.0, 1.0)
            }
        }
        // Masker energy after the tonality-dependent offset: en · 10^(−o/10).
        val src = DoubleArray(nb)
        for (k in 0 until nb) {
            val t = tonality[k]
            val o = t * tabs.tmnDb[bands[k].part] + (1.0 - t) * tn.nmt
            src[k] = en[k] * LibM.pow(10.0, -o / 10.0)
        }

        // Spreading within each window (long blocks: one window), renormalized.
        val thr = DoubleArray(nb)
        for (b in 0 until nb) {
            val band = bands[b]
            val row = band.part * tabs.parts
            var s = -0.0
            for (m in 0 until nb) {
                if (bands[m].window == band.window) s += src[m] * tabs.spread[row + bands[m].part]
            }
            thr[b] = s * tabs.norm[band.part]
        }

        // Pre-echo control.
        if (layout.short) {
            // Per short band across windows: thr ≤ rise·(previous window's limited thr),
            // floored at en·10^(−SHORT_SNR/10). Window 0 looks at the previous granule.
            val before = DoubleArray(13) { Double.POSITIVE_INFINITY }
            when (state.kind) {
                2 -> System.arraycopy(state.short, 0, before, 0, 13)
                1 -> {
                    for (band in bands) {
                        if (band.window != 0) continue
                        // Short lines carry 3× the energy of long lines.
                        val line = 3 * (band.lo + band.hi) / 2
                        for (l in longStart.indices) {
                            val a = longStart[l]
                            val e = longEnd[l]
                            if (line >= a && line < e) {
                                before[band.part] = 3.0 * state.long[l] / (e - a).toDouble() * band.width.toDouble()
                                break
                            }
                        }
                    }
                }
            }
            val floor = LibM.pow(10.0, -tn.shortSnr / 10.0)
            val rise = tn.shortEcho
            for (w in 0 until 3) {
                for (sb in 0 until 13) {
                    val b = 3 * sb + w
                    thr[b] = fmax(fmin(thr[b], rise * before[sb]), en[b] * floor)
                    before[sb] = thr[b]
                }
            }
            System.arraycopy(before, 0, state.short, 0, 13)
            state.kind = 2
        } else {
            if (state.kind == 1) {
                for (b in 0 until 22) {
                    // Floor the previous threshold (digital silence would otherwise pin it at 0).
                    val p = if (tn.echoAth > 0.0) fmax(state.long[b], tabs.ath[bands[b].part]) else state.long[b]
                    thr[b] = fmin(thr[b], tn.longEcho * p)
                }
            }
            System.arraycopy(thr, 0, state.long, 0, 22)
            state.kind = 1
        }

        val xmin = DoubleArray(nb)
        for (k in 0 until nb) {
            val part = bands[k].part
            xmin[k] = fmax(thr[k] * tabs.tilt[part], tabs.ath[part]) * qGain
        }
        return BandStats(en, xmin)
    }
}
