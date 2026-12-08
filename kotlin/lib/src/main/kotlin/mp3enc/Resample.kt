package mp3enc

/**
 * Sample-rate conversion for low bitrates (DESIGN §0): polyphase windowed-sinc (Kaiser) with a
 * centred kernel: no net delay, so gapless timing is preserved.
 */
public object Resample {
    /** Taps on each side of the centre (input samples). */
    private const val HALF = 32
    private const val KAISER_BETA = 8.0

    private tailrec fun gcd(a: Long, b: Long): Long = if (b == 0L) a else gcd(b, a % b)

    /** Modified Bessel function of the first kind, order 0 (series). */
    internal fun besselI0(x: Double): Double {
        var sum = 1.0
        var term = 1.0
        var k = 1.0
        while (term > 1e-12 * sum) {
            term *= powi(x / (2.0 * k), 2)
            sum += term
            k += 1.0
        }
        return sum
    }

    /** Resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz. */
    public fun resample(x: DoubleArray, from: Int, to: Int, cutoff: Double): DoubleArray {
        val g = gcd(from.toLong(), to.toLong())
        val up = (to / g).toInt()
        val down = (from / g).toInt()
        val fc = cutoff / from.toDouble() // normalized to the input rate
        val norm = besselI0(KAISER_BETA)
        // Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
        val kernels = Array(up) { p ->
            val frac = p.toDouble() / up.toDouble()
            val taps = DoubleArray(2 * HALF) { j ->
                val d = j.toDouble() - (HALF.toDouble() - 1.0) - frac // distance to the output instant
                var sinc = if (Math.abs(d) < 1e-12) 1.0 else LibM.sin(2.0 * Math.PI * fc * d) / (Math.PI * d)
                if (Math.abs(d) < 1e-12) sinc = 2.0 * fc
                val r = d / HALF.toDouble()
                val w = if (Math.abs(r) >= 1.0) 0.0 else besselI0(KAISER_BETA * Math.sqrt(1.0 - r * r)) / norm
                sinc * w
            }
            // Unity DC gain per phase.
            var s = -0.0 // Rust's f64 Sum starts at -0.0
            for (t in taps) s += t
            for (j in taps.indices) taps[j] = taps[j] / s
            taps
        }
        val nOut = ((x.size.toLong() * up + down - 1) / down).toInt()
        val out = DoubleArray(nOut)
        for (m in 0 until nOut) {
            val pos = m.toLong() * down // in units of 1/up input samples
            val i0 = pos / up
            val p = (pos % up).toInt()
            val k = kernels[p]
            // Taps whose input index lies outside x are skipped (same terms, same order as Rust).
            val base = (i0 - (HALF - 1)).toInt()
            val jLo = maxOf(0, -base)
            val jHi = minOf(2 * HALF, x.size - base)
            var acc = 0.0
            for (j in jLo until jHi) acc += x[base + j] * k[j]
            out[m] = acc
        }
        return out
    }
}
