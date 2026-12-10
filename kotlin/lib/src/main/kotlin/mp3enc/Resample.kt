package mp3enc

/**
 * Sample-rate conversion for low bitrates (DESIGN §0): polyphase windowed-sinc (Kaiser) with a
 * centred kernel: no net delay, so gapless timing is preserved.
 */
public object Resample {
    /** Taps on each side of the centre (input samples). */
    internal const val HALF = 32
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

    /** (up, down) of the conversion `from` → `to`. */
    internal fun ratio(from: Int, to: Int): Pair<Int, Int> {
        val g = gcd(from.toLong(), to.toLong())
        return (to / g).toInt() to (from / g).toInt()
    }

    /** Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF. */
    internal fun kernels(from: Int, up: Int, cutoff: Double): Array<DoubleArray> {
        val fc = cutoff / from.toDouble() // normalized to the input rate
        val norm = besselI0(KAISER_BETA)
        return Array(up) { p ->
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
    }

    /** Resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz. */
    public fun resample(x: DoubleArray, from: Int, to: Int, cutoff: Double): DoubleArray {
        val r = Resampler(from, to, cutoff)
        val a = r.process(x, 0, x.size)
        val b = r.finish()
        return a + b
    }
}

/**
 * Streaming form of [Resample.resample]: [process] returns every output sample whose kernel lies
 * inside the input seen so far, [finish] the rest (input beyond the end counts as missing, i.e.
 * those taps are skipped). Bit-identical to resampling the whole signal at once.
 */
internal class Resampler(from: Int, to: Int, cutoff: Double) {
    private val up: Int
    private val down: Int
    private val kernels: Array<DoubleArray>

    /** Input still needed, starting at absolute index `inBase`; `inLen` samples held. */
    private var input = DoubleArray(4096)
    private var inBase = 0L
    private var inLen = 0

    /** Next output sample. */
    private var next = 0L

    init {
        val (u, d) = Resample.ratio(from, to)
        up = u
        down = d
        kernels = Resample.kernels(from, up, cutoff)
    }

    private val inCount: Long get() = inBase + inLen

    fun process(x: DoubleArray, from: Int, to: Int): DoubleArray {
        val n = to - from
        if (inLen + n > input.size) input = input.copyOf(maxOf(inLen + n, input.size * 2))
        System.arraycopy(x, from, input, inLen, n)
        inLen += n
        // Output m is complete once its last tap ⌊m·down/up⌋ + HALF is inside the input.
        val k = inCount - 1 - Resample.HALF
        return produce(if (k < 0) 0L else ((k + 1) * up - 1) / down + 1)
    }

    fun finish(): DoubleArray = produce((inCount * up + down - 1) / down)

    private fun produce(end: Long): DoubleArray {
        if (end <= next) return DoubleArray(0)
        val half = Resample.HALF
        val out = DoubleArray((end - next).toInt())
        val count = inCount
        for (m in next until end) {
            val pos = m * down // in units of 1/up input samples
            val i0 = pos / up
            val p = (pos % up).toInt()
            val k = kernels[p]
            // Taps whose input index lies outside x are skipped (same terms, same order as Rust).
            val base = i0 - (half - 1)
            val jLo = maxOf(0L, -base).toInt()
            val jHi = minOf(2L * half, count - base).toInt()
            val off = (base - inBase).toInt()
            var acc = 0.0
            for (j in jLo until jHi) acc += input[off + j] * k[j]
            out[(m - next).toInt()] = acc
        }
        next = end
        // Drop input no later output reaches.
        val keep = next * down / up - (half - 1)
        val drop = keep - inBase
        if (drop > 16384 && drop <= inLen) {
            val d = drop.toInt()
            System.arraycopy(input, d, input, 0, inLen - d)
            inLen -= d
            inBase = keep
        }
        return out
    }
}
