package mp3enc

/**
 * Correctly rounded (in all but astronomically rare cases) elementary functions; a port of
 * `go/mp3/xmath.go` and `go/mp3/xmathfast.go` that returns the same bits as the Go functions.
 *
 * Fast path: table-driven double-double evaluation with ~2^-64 relative error, accepted when a
 * rounding test proves the double result unambiguous. Otherwise (a fraction of a percent of
 * calls) the slow path: double-double (~2^-100) series, rounded once.
 *
 * No FMA (`Math.fma` needs Android API 33): exact products use Dekker/Veltkamp splitting, which
 * gives the same error term as an FMA whenever the product neither overflows nor underflows.
 * The polynomial tails are evaluated without FMA while Go fuses them on arm64; they only perturb
 * the low part of a double-double far below the rounding-test margin, so results are unchanged.
 *
 * Additions over Go (each returns the correctly rounded value where Go's does not, or is only
 * faster): logDD scales arguments outside [2^-1000, 2^1000]; xpow returns ±inf / 0 instead of NaN
 * when y·ln x overflows; pow(x, y) for x ≠ 10 has a fast path as well.
 */
internal object XMath {
    /** Unevaluated sum hi + lo with |lo| ≤ ulp(hi)/2. */
    private class DD(@JvmField val hi: Double, @JvmField val lo: Double)

    private fun hx(s: String): Double = java.lang.Double.parseDouble(s)

    private fun twoSum(a: Double, b: Double): DD {
        val s = a + b
        val bb = s - a
        return DD(s, (a - (s - bb)) + (b - bb))
    }

    private fun quickTwoSum(a: Double, b: Double): DD {
        val s = a + b
        return DD(s, b - (s - a))
    }

    private const val SPLITTER = 134217729.0 // 2^27 + 1
    private val BIG = Math.scalb(1.0, 995)
    private val DOWN = Math.scalb(1.0, -53)
    private val UP = Math.scalb(1.0, 53)

    /**
     * a·b − p for p = fl(a·b), by Dekker's algorithm: exact (like FMA(a, b, −p)) when a·b is
     * finite and its error term does not underflow. Operands above 2^995 are scaled by 2^-53 first
     * so that the Veltkamp split cannot overflow.
     */
    private fun prodErr(a0: Double, b0: Double, p0: Double): Double {
        var a = a0
        var b = b0
        var p = p0
        var scale = 1.0
        if (Math.abs(a) > BIG) { a *= DOWN; p *= DOWN; scale = UP }
        if (Math.abs(b) > BIG) { b *= DOWN; p *= DOWN; scale *= UP }
        val ta = SPLITTER * a
        val ah = ta - (ta - a)
        val al = a - ah
        val tb = SPLITTER * b
        val bh = tb - (tb - b)
        val bl = b - bh
        return (((((ah * bh) - p) + ah * bl) + al * bh) + al * bl) * scale
    }

    private fun twoProd(a: Double, b: Double): DD {
        val p = a * b
        return DD(p, prodErr(a, b, p))
    }

    private fun ddAdd(a: DD, b: DD): DD {
        val s = twoSum(a.hi, b.hi)
        val t = twoSum(a.lo, b.lo)
        val s1 = quickTwoSum(s.hi, s.lo + t.hi)
        return quickTwoSum(s1.hi, s1.lo + t.lo)
    }

    private fun ddNeg(a: DD): DD = DD(-a.hi, -a.lo)

    private fun ddMul(a: DD, b: DD): DD {
        val p = twoProd(a.hi, b.hi)
        return quickTwoSum(p.hi, p.lo + ((a.hi * b.lo) + (a.lo * b.hi)))
    }

    private fun ddMulF(a: DD, b: Double): DD {
        val p = twoProd(a.hi, b)
        return quickTwoSum(p.hi, p.lo + a.lo * b)
    }

    private fun ddDiv(a: DD, b: DD): DD {
        val q1 = a.hi / b.hi
        var r = ddAdd(a, ddNeg(ddMulF(b, q1)))
        val q2 = r.hi / b.hi
        r = ddAdd(r, ddNeg(ddMulF(b, q2)))
        val q3 = r.hi / b.hi
        val q = quickTwoSum(q1, q2)
        return ddAdd(q, DD(q3, 0.0))
    }

    /** Go's math.Round: half away from zero. */
    private fun round(x: Double): Double {
        val a = Math.abs(x)
        var t = Math.floor(a)
        if (a - t >= 0.5) t += 1.0 // a − t is exact
        return Math.copySign(t, x)
    }

    private val ONE = DD(1.0, 0.0)
    private val LN2 = DD(hx("0x1.62e42fefa39efp-1"), hx("0x1.abc9e3b39803fp-56"))
    private val LN2C = hx("0x1.7b57a079a1934p-111")
    private val LN10 = DD(hx("0x1.26bb1bbb55516p+1"), hx("-0x1.f48ad494ea3e9p-53"))
    private val INV_LN10 = DD(hx("0x1.bcb7b1526e50ep-2"), hx("0x1.95355baaafad3p-57"))
    private val INV_LN2 = DD(hx("0x1.71547652b82fep+0"), hx("0x1.777d0ffda0d24p-56"))
    private val PIO2A = hx("0x1.921fb54442d18p+0")
    private val PIO2B = hx("0x1.1a62633145c07p-54")
    private val PIO2C = hx("-0x1.f1976b7ed8fbcp-110")

    /** invFact[n] = 1/n! as double-double. */
    private val invFact: Array<DD> = run {
        var f = 1.0
        Array(32) { n ->
            if (n > 0) f *= n.toDouble() // exact up to 22!, close enough beyond (terms are tiny)
            ddDiv(ONE, DD(f, 0.0))
        }
    }

    /** e^a = v·2^k. */
    private class ExpK(@JvmField val v: DD, @JvmField val k: Int)

    // ---- slow path (~2^-100) ----

    /** e^a for a double-double argument. */
    private fun expDD(a: DD): ExpK {
        val k = round(a.hi / LN2.hi)
        // r = a − k·ln2, with k·ln2 to ~160 bits.
        var r = ddAdd(a, ddNeg(twoProd(k, LN2.hi)))
        r = ddAdd(r, ddNeg(twoProd(k, LN2.lo)))
        r = ddAdd(r, DD(-k * LN2C, 0.0))
        // e^r = (e^(r/1024))^1024, kept as expm1 to preserve precision.
        val s = DD(Math.scalb(r.hi, -10), Math.scalb(r.lo, -10))
        var pm = invFact[10]
        for (n in 9 downTo 1) pm = ddAdd(ddMul(pm, s), invFact[n])
        pm = ddMul(pm, s)
        // (1+p)² − 1 = 2p + p²
        repeat(10) { pm = ddAdd(DD(2 * pm.hi, 2 * pm.lo), ddMul(pm, pm)) }
        return ExpK(ddAdd(ONE, pm), k.toInt())
    }

    private fun ldexpDD(e: ExpK): Double = Math.scalb(e.v.hi + e.v.lo, e.k)

    private fun xexp(x: Double): Double = when {
        x.isNaN() -> x
        x > 709.8 -> Double.POSITIVE_INFINITY
        x < -745.2 -> 0.0
        else -> ldexpDD(expDD(DD(x, 0.0)))
    }

    private val FAST_MIN = Math.scalb(1.0, -1000)
    private val FAST_MAX = Math.scalb(1.0, 1000)
    private val SCALE_UP = Math.scalb(1.0, 200)
    private val SCALE_DOWN = Math.scalb(1.0, -200)
    private val LN2_200 = ddAdd(ddMulF(LN2, 200.0), DD(200 * LN2C, 0.0))

    /**
     * ln x for finite x > 0 as a double-double. Arguments outside [2^-1000, 2^1000] are scaled by
     * 2^∓200 first: x·e^-y0 below would underflow (subnormal x: Dekker's error term is then not
     * the exact one) or overflow (x near the largest double). Go's `logDD` has no such step; there
     * its results are not always correctly rounded.
     */
    private fun logDD(x: Double): DD = when {
        x < FAST_MIN -> ddAdd(logDDNormal(x * SCALE_UP), ddNeg(LN2_200))
        x > FAST_MAX -> ddAdd(logDDNormal(x * SCALE_DOWN), LN2_200)
        else -> logDDNormal(x)
    }

    private fun logDDNormal(x: Double): DD {
        val y0 = StrictMath.log(x)
        if (x == 1.0) return DD(0.0, 0.0)
        // ln x = y0 + ln(x·e^−y0) = y0 + ln(1+t), t tiny.
        val e = expDD(DD(-y0, 0.0))
        var t = ddMulF(e.v, x)
        t = DD(Math.scalb(t.hi, e.k), Math.scalb(t.lo, e.k))
        t = ddAdd(t, DD(-1.0, 0.0))
        // ln(1+t) ≈ t − t²/2 + t³/3
        val t2 = ddMul(t, t)
        var corr = ddAdd(t, ddNeg(DD(t2.hi / 2, t2.lo / 2)))
        corr = ddAdd(corr, DD((t2.hi * t.hi) / 3, 0.0))
        return ddAdd(DD(y0, 0.0), corr)
    }

    private fun xlog(x: Double): Double {
        if (!(x > 0.0) || x == Double.POSITIVE_INFINITY) return StrictMath.log(x)
        val l = logDD(x)
        return l.hi + l.lo
    }

    private fun xlog10(x: Double): Double {
        if (!(x > 0.0) || x == Double.POSITIVE_INFINITY) return StrictMath.log10(x)
        val l = ddMul(logDD(x), INV_LN10)
        return l.hi + l.lo
    }

    /** Exact log2 of x if x (> 0, finite) is a power of two, else NaN. */
    private fun log2Exact(x: Double): Double {
        val bits = x.toRawBits()
        val mant = bits and ((1L shl 52) - 1)
        return if (bits ushr 52 != 0L) {
            if (mant == 0L) Math.getExponent(x).toDouble() else Double.NaN
        } else {
            if (java.lang.Long.bitCount(mant) == 1) (java.lang.Long.numberOfTrailingZeros(mant) - 1074).toDouble() else Double.NaN
        }
    }

    private fun xlog2(x: Double): Double {
        if (!(x > 0.0) || x == Double.POSITIVE_INFINITY) {
            return if (x == 0.0) Double.NEGATIVE_INFINITY else StrictMath.log(x) // NaN, -x → NaN, +inf
        }
        val e = log2Exact(x)
        if (!e.isNaN()) return e
        val l = ddMul(logDD(x), INV_LN2)
        return l.hi + l.lo
    }

    /** x^y; correctly rounded for x ≥ 0 (the only case the encoder needs; others: StrictMath.pow). */
    private fun xpow(x: Double, y: Double): Double {
        if (y == 0.0 || x == 1.0) return 1.0
        if (x < 0.0 || x.isNaN() || y.isNaN() || x.isInfinite() || y.isInfinite() || x == 0.0) {
            // C99 / Go: pow(−1, ±inf) = 1 (Java: NaN).
            if (x == -1.0 && y.isInfinite()) return 1.0
            return StrictMath.pow(x, y)
        }
        val l = if (x == 10.0) LN10 else logDD(x)
        val a = ddMulF(l, y)
        return when {
            // y·ln x overflowed (the double-double is then NaN; Go's xpow returns NaN here).
            a.hi.isNaN() || a.hi.isInfinite() -> if ((l.hi > 0.0) == (y > 0.0)) Double.POSITIVE_INFINITY else 0.0
            a.hi > 709.8 -> Double.POSITIVE_INFINITY
            a.hi < -745.2 -> 0.0
            else -> ldexpDD(expDD(a))
        }
    }

    private class SinCos(@JvmField val s: DD, @JvmField val c: DD)

    /** sin and cos of the reduced argument r, |r| ≤ π/4. */
    private fun sinCosDD(r: DD): SinCos {
        val r2 = ddMul(r, r)
        // sin r = r·(1 − r²/3! + r⁴/5! − …), cos r = 1 − r²/2! + r⁴/4! − …
        var s = invFact[27]
        for (n in 25 downTo 1 step 2) s = ddAdd(ddNeg(ddMul(s, r2)), invFact[n])
        s = ddMul(s, r)
        var c = invFact[28]
        for (n in 26 downTo 0 step 2) c = ddAdd(ddNeg(ddMul(c, r2)), invFact[n])
        return SinCos(s, c)
    }

    /** sin and cos of x via r = x − k·π/2, or null if |k| > 2^26. */
    private fun sinCosX(x: Double): SinCos? {
        val k = round(x / PIO2A)
        if (Math.abs(k) > (1 shl 26).toDouble()) return null
        var r = ddAdd(DD(x, 0.0), ddNeg(twoProd(k, PIO2A)))
        r = ddAdd(r, ddNeg(twoProd(k, PIO2B)))
        r = ddAdd(r, DD(-k * PIO2C, 0.0))
        val sc = sinCosDD(r)
        return when ((k.toLong() and 3L).toInt()) {
            1 -> SinCos(sc.c, ddNeg(sc.s))
            2 -> SinCos(ddNeg(sc.s), ddNeg(sc.c))
            3 -> SinCos(ddNeg(sc.c), sc.s)
            else -> sc
        }
    }

    @JvmStatic fun sin(x: Double): Double {
        if (x == 0.0 || x.isNaN() || x.isInfinite()) return StrictMath.sin(x)
        val sc = sinCosX(x) ?: return StrictMath.sin(x)
        return sc.s.hi + sc.s.lo
    }

    @JvmStatic fun cos(x: Double): Double {
        if (x.isNaN() || x.isInfinite()) return StrictMath.cos(x)
        val sc = sinCosX(x) ?: return StrictMath.cos(x)
        return sc.c.hi + sc.c.lo
    }

    @JvmStatic fun atan(x: Double): Double {
        if (x == 0.0 || x.isNaN() || x.isInfinite()) return StrictMath.atan(x)
        val y0 = StrictMath.atan(x)
        val sc = sinCosX(y0)!!
        // Newton on f(y) = sin y − x·cos y.
        val f = ddAdd(sc.s, ddNeg(ddMulF(sc.c, x)))
        val fp = ddAdd(sc.c, ddMulF(sc.s, x))
        val y = ddAdd(DD(y0, 0.0), ddNeg(ddDiv(f, fp)))
        return y.hi + y.lo
    }

    // ---- fast path (~2^-64 plus rounding test) ----
    //
    // Same operations as the DD helpers above, written as inline functions that pass (hi, lo) to
    // a continuation, so that the hot path allocates nothing (C1 and the interpreter do no escape
    // analysis).

    private inline fun <R> add(ah: Double, al: Double, bh: Double, bl: Double, k: (Double, Double) -> R): R {
        val s = ah + bh
        val sb = s - ah
        var se = (ah - (s - sb)) + (bh - sb)
        val t = al + bl
        val tb = t - al
        val te = (al - (t - tb)) + (bl - tb)
        se += t
        val q = s + se
        var qe = se - (q - s)
        qe += te
        val h = q + qe
        return k(h, qe - (h - q))
    }

    private inline fun <R> mul(ah: Double, al: Double, bh: Double, bl: Double, k: (Double, Double) -> R): R {
        val p = ah * bh
        val e = prodErr(ah, bh, p) + ((ah * bl) + (al * bh))
        val h = p + e
        return k(h, e - (h - p))
    }

    private inline fun <R> mulF(ah: Double, al: Double, b: Double, k: (Double, Double) -> R): R {
        val p = ah * b
        val e = prodErr(ah, b, p) + al * b
        val h = p + e
        return k(h, e - (h - p))
    }

    /**
     * hi is the correctly rounded result if hi == hi + lo·ROUND_C, provided the relative error of
     * hi+lo is below 2^-61 (CRlibm-style rounding test, δ = 2^-7 ≥ ε·2^54).
     */
    private const val ROUND_C = 1.0 + 1.0 / 128

    /** hi if the rounding test passes, else NaN. */
    private fun accept(hi: Double, lo: Double): Double = if (hi == hi + lo * ROUND_C) hi else Double.NaN

    /** 2^(j/64) as double-double, j = 0..63 (via the slow path). */
    private val exp2Hi = DoubleArray(64)
    private val exp2Lo = DoubleArray(64)

    /** Cody–Waite split of ln2/64: high part with 32 significant bits (k·hi exact for |k| < 2^21). */
    private val LN2O64_HI = Double.fromBits((LN2.hi / 64).toRawBits() and ((1L shl 21) - 1).inv())
    private val LN2O64_LO = ddAdd(ddMulF(LN2, 1.0 / 64), DD(-LN2O64_HI, 0.0))
    private val INV_LN2O64 = 64 / LN2.hi

    /**
     * For mantissa m in [1, 2) with top 7 fraction bits j: c_j ≈ 1/(1 + (j+½)/128) with 8
     * significant bits, and −ln c_j as double-double.
     */
    private val logC = DoubleArray(128)
    private val negLnCHi = DoubleArray(128)
    private val negLnCLo = DoubleArray(128)

    init {
        for (j in 0 until 64) {
            val e = expDD(ddMulF(LN2, j.toDouble() / 64))
            val t = quickTwoSum(Math.scalb(e.v.hi, e.k), Math.scalb(e.v.lo, e.k))
            exp2Hi[j] = t.hi
            exp2Lo[j] = t.lo
        }
        for (j in 0 until 128) {
            var c = 1 / (1 + (j.toDouble() + 0.5) / 128)
            val ex = Math.getExponent(c) + 1 // frexp: c = frac·2^ex, frac in [0.5, 1)
            c = Math.scalb(round(Math.scalb(c, 8 - ex)), ex - 8)
            logC[j] = c
            val l = logDD(c)
            negLnCHi[j] = -l.hi
            negLnCLo[j] = -l.lo
        }
    }

    /**
     * e^(aHi + aLo) with relative error < 2^-64 if the fast path applies and passes the rounding
     * test (result's binary exponent within ±1000), else NaN.
     */
    private fun fastExp(aHi: Double, aLo: Double): Double {
        if (!(aHi > -700.0 && aHi < 700.0)) return Double.NaN
        val kf = round(aHi * INV_LN2O64)
        val k = kf.toInt()
        val j = k and 63
        val e = (k - j) / 64
        // r = a − k·ln2/64
        val rh = aHi - kf * LN2O64_HI // exact (Sterbenz, k·hi exact)
        val s = rh + aLo
        val sb = s - rh
        val se = (rh - (s - sb)) + (aLo - sb)
        return mulF(LN2O64_LO.hi, LN2O64_LO.lo, kf) { mh, ml ->
            add(s, se, -mh, -ml) { r, rl ->
                // e^r − 1 = r + r²/2 + r³/6 + … ; |r| ≤ 0.0055: r + r²/2 in double-double, the rest in double.
                val tail = r * r * r * (1.0 / 6 + r * (1.0 / 24 + r * (1.0 / 120 + r * (1.0 / 720 + r * (1.0 / 5040 + r * (1.0 / 40320))))))
                mul(r, rl, r, rl) { r2h, r2l ->
                    add(r, rl, r2h * 0.5, r2l * 0.5) { ph, pl ->
                        add(ph, pl, tail, 0.0) { qh, ql ->
                            // 2^(j/64)·(1 + p)
                            val th = exp2Hi[j]
                            val tl = exp2Lo[j]
                            mul(th, tl, qh, ql) { uh, ul ->
                                add(th, tl, uh, ul) { yh, yl ->
                                    if (e <= -1000 || e >= 1000) {
                                        Double.NaN
                                    } else {
                                        // ·2^e: exact for yh (normal result), one rounding for yl, as ldexp.
                                        val s2 = Double.fromBits((e + 1023).toLong() shl 52)
                                        accept(yh * s2, yl * s2)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /** ln(1+r) for |r| ≤ 2^-6.9 (r exact) as a double-double. */
    private inline fun <R> log1pSmall(r: Double, k: (Double, Double) -> R): R {
        // r − r²/2 in double-double, r³/3 − r⁴/4 + … in double.
        val tail = r * r * r * (1.0 / 3 + r * (-1.0 / 4 + r * (1.0 / 5 + r * (-1.0 / 6 + r * (1.0 / 7 + r * (-1.0 / 8 + r * (1.0 / 9 + r * (-1.0 / 10 + r * (1.0 / 11)))))))))
        val r2 = r * r
        val r2e = prodErr(r, r, r2)
        val b = -0.5 * r2
        val s = r + b
        val sb = s - r
        val se = ((r - (s - sb)) + (b - sb)) + ((-0.5 * r2e) + tail)
        val h = s + se
        return k(h, se - (h - s))
    }

    /** ln x (x > 0 finite, normal) with relative error < 2^-66, passed to k as (hi, lo). */
    private inline fun <R> fastLog(x: Double, k: (Double, Double) -> R): R {
        if (x >= 1 - 1.0 / 128 && x <= 1 + 1.0 / 128) return log1pSmall(x - 1, k) // x − 1 exact
        val bits = x.toRawBits()
        val e = ((bits ushr 52) and 0x7FF).toInt() - 1023
        val m = Double.fromBits((bits and ((1L shl 52) - 1)) or (1023L shl 52)) // [1, 2)
        val j = ((bits ushr 45) and 127).toInt()
        val c = logC[j]
        // r = m·c_j − 1, rounded once (Go: FMA). p = fl(m·c_j) lies in [1/2, 2], so p − 1 is exact
        // (Sterbenz); prodErr gives m·c_j − p exactly (normal operands, no underflow). Hence
        // (p − 1) + err equals m·c_j − 1 exactly before rounding and the sum is the FMA result,
        // which is itself exact: m·c_j is a multiple of 2^-60 below 2 in magnitude.
        val p = m * c
        val r = (p - 1) + prodErr(m, c, p)
        return log1pSmall(r) { lh, ll ->
            add(lh, ll, negLnCHi[j], negLnCLo[j]) { h, l ->
                if (e == 0) {
                    k(h, l)
                } else {
                    val ef = e.toDouble()
                    val eh = ef * LN2.hi
                    val el = prodErr(ef, LN2.hi, eh) + ef * LN2.lo
                    val qh = eh + el
                    add(qh, el - (qh - eh), h, l, k)
                }
            }
        }
    }

    private fun fastNormal(x: Double): Boolean = x >= FAST_MIN && x <= FAST_MAX

    /** ln x, correctly rounded. */
    @JvmStatic fun log(x: Double): Double {
        if (fastNormal(x)) {
            val y = fastLog(x) { h, l -> accept(h, l) }
            if (!y.isNaN()) return y
        }
        return xlog(x)
    }

    /** log10 x, correctly rounded. */
    @JvmStatic fun log10(x: Double): Double {
        if (fastNormal(x)) {
            val y = fastLog(x) { h, l -> mul(h, l, INV_LN10.hi, INV_LN10.lo) { yh, yl -> accept(yh, yl) } }
            if (!y.isNaN()) return y
        }
        return xlog10(x)
    }

    /** log2 x, correctly rounded. */
    @JvmStatic fun log2(x: Double): Double {
        if (fastNormal(x)) {
            if (x.toRawBits() and ((1L shl 52) - 1) == 0L) return Math.getExponent(x).toDouble()
            val y = fastLog(x) { h, l -> mul(h, l, INV_LN2.hi, INV_LN2.lo) { yh, yl -> accept(yh, yl) } }
            if (!y.isNaN()) return y
        }
        return xlog2(x)
    }

    /** e^x, correctly rounded. */
    @JvmStatic fun exp(x: Double): Double {
        val y = fastExp(x, 0.0)
        return if (y.isNaN()) xexp(x) else y
    }

    /** x^y, correctly rounded for x ≥ 0 (fast path for x = 10, the run-time case). */
    @JvmStatic fun pow(x: Double, y: Double): Double {
        if (x == 10.0 && y != 0.0 && !y.isNaN() && Math.abs(y) < 300.0) {
            val p = y * LN10.hi
            val pe = prodErr(y, LN10.hi, p) + y * LN10.lo
            val th = p + pe
            val e = fastExp(th, pe - (th - p))
            if (!e.isNaN()) return e
        } else if (x != 1.0 && fastNormal(x) && y != 0.0 && Math.abs(y) < 1e300) {
            // Not in Go (which uses tables for x^(4/3) etc.): a = y·ln x via fastLog, accepted
            // while |a| < 16, so its absolute error 16·2^-66 plus fastExp's 2^-64 stays below the
            // 2^-61 the rounding test needs. Same bits as the slow path whenever the test passes.
            val e = fastLog(x) { h, l -> mulF(h, l, y) { ah, al -> if (Math.abs(ah) < 16.0) fastExp(ah, al) else Double.NaN } }
            if (!e.isNaN()) return e
        }
        return xpow(x, y)
    }
}
