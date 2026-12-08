package mp3enc

/** MDCT (long / start / short / stop windows), alias reduction and MDCT-domain lowpass. */
public class Mdct(fs: Int, cutoff: Double, private val sfbShort: IntArray) {
    /** cos(π/72·(2n+19)(2k+1)) / 9, [k·36 + n]. */
    private val cosLong = DoubleArray(18 * 36)

    /** cos(π/24·(2n+7)(2k+1)) / 3, [k·12 + n]. */
    private val cosShort = DoubleArray(6 * 12)

    /** Long windows indexed by block type (index 2 unused). */
    private val win = Array(4) { DoubleArray(36) }
    private val winShort = DoubleArray(12)
    private val cs = DoubleArray(8)
    private val ca = DoubleArray(8)
    private val lpLong = DoubleArray(576)
    private val lpShort = DoubleArray(192)

    init {
        for (k in 0 until 18) for (n in 0 until 36) {
            cosLong[k * 36 + n] = LibM.cos(PI / 72.0 * (2 * n + 19).toDouble() * (2 * k + 1).toDouble()) / 9.0
        }
        for (k in 0 until 6) for (n in 0 until 12) {
            cosShort[k * 12 + n] = LibM.cos(PI / 24.0 * (2 * n + 7).toDouble() * (2 * k + 1).toDouble()) / 3.0
        }
        for (n in 0 until 36) {
            win[0][n] = long(n)
            win[1][n] = when (n) {
                in 0..17 -> long(n)
                in 18..23 -> 1.0
                in 24..29 -> short(n - 18)
                else -> 0.0
            }
            win[3][n] = when (n) {
                in 0..5 -> 0.0
                in 6..11 -> short(n - 6)
                in 12..17 -> 1.0
                else -> long(n)
            }
        }
        for (n in 0 until 12) winShort[n] = short(n)
        for (i in 0 until 8) {
            val d = Math.sqrt(1.0 + ALIAS_C[i] * ALIAS_C[i])
            cs[i] = 1.0 / d
            ca[i] = ALIAS_C[i] / d
        }
        val half = fs.toDouble() / 2.0
        for (i in 0 until 576) lpLong[i] = lowpassGain((i.toDouble() + 0.5) * half / 576.0, cutoff)
        for (j in 0 until 192) lpShort[j] = lowpassGain((j.toDouble() + 0.5) * half / 192.0, cutoff)
    }

    private val z = DoubleArray(36)
    private val xs = DoubleArray(3 * 192)
    private val y = DoubleArray(12)

    /**
     * Transform one granule of one channel. `prev`/`cur` are the subband samples of
     * granules g−1 and g (`[slot·32 + sb]`). Output `xr[off until off + 576]` is in bitstream
     * order (short blocks reordered).
     */
    public fun transform(prev: DoubleArray, cur: DoubleArray, blockType: Int, xr: DoubleArray, off: Int = 0) {
        if (blockType == 2) {
            for (sb in 0 until 32) {
                for (n in 0 until 18) {
                    z[n] = prev[n * 32 + sb]
                    z[n + 18] = cur[n * 32 + sb]
                }
                for (w in 0 until 3) {
                    for (n in 0 until 12) y[n] = z[6 + 6 * w + n] * winShort[n]
                    for (k in 0 until 6) {
                        var s = -0.0 // Rust's f64 Sum starts at -0.0
                        for (n in 0 until 12) s += cosShort[k * 12 + n] * y[n]
                        xs[w * 192 + 6 * sb + k] = s * lpShort[6 * sb + k]
                    }
                }
            }
            // Reorder into bitstream order: band s, window w, frequency.
            for (s in 0 until 13) {
                val b0 = sfbShort[s]
                val b1 = sfbShort[s + 1]
                val width = b1 - b0
                for (w in 0 until 3) {
                    System.arraycopy(xs, w * 192 + b0, xr, off + 3 * b0 + w * width, width)
                }
            }
        } else {
            val wn = win[blockType]
            for (sb in 0 until 32) {
                for (n in 0 until 18) {
                    z[n] = prev[n * 32 + sb] * wn[n]
                    z[n + 18] = cur[n * 32 + sb] * wn[n + 18]
                }
                for (k in 0 until 18) {
                    var s = -0.0
                    for (n in 0 until 36) s += cosLong[k * 36 + n] * z[n]
                    xr[off + 18 * sb + k] = s
                }
            }
            // Alias reduction butterflies between adjacent subbands.
            for (sb in 1 until 32) {
                for (i in 0 until 8) {
                    val iu = off + 18 * sb - 1 - i
                    val id = off + 18 * sb + i
                    val u = xr[iu]
                    val d = xr[id]
                    xr[iu] = u * cs[i] + d * ca[i]
                    xr[id] = d * cs[i] - u * ca[i]
                }
            }
            for (i in 0 until 576) xr[off + i] *= lpLong[i]
        }
    }

    private companion object {
        const val PI = Math.PI
        val ALIAS_C = doubleArrayOf(-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037)

        fun long(n: Int): Double = LibM.sin(PI / 36.0 * (n.toDouble() + 0.5))
        fun short(n: Int): Double = LibM.sin(PI / 12.0 * (n.toDouble() + 0.5))

        /** Cosine-tapered lowpass gain for a line at frequency `f`. */
        fun lowpassGain(f: Double, cutoff: Double): Double {
            val t0 = 0.94 * cutoff
            return if (f >= cutoff) 0.0
            else if (f >= t0) 0.5 * (1.0 + LibM.cos(PI * (f - t0) / (cutoff - t0)))
            else 1.0
        }
    }
}
