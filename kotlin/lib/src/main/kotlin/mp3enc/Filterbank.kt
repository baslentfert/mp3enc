package mp3enc

/**
 * Polyphase analysis filterbank (ISO 11172-3 §C.1.3). Per-channel state: 512-sample FIFO,
 * newest sample at index 0. Subband samples of one granule are `[slot·32 + sb]` (18 × 32).
 */
public class Analysis {
    private val x = DoubleArray(512)
    private val y = DoubleArray(64)

    /**
     * Filter 576 new PCM samples (full scale = 1.0) into 18×32 subband samples.
     * Odd slots of odd subbands are negated (frequency inversion, undone by the decoder).
     */
    public fun granule(pcm: DoubleArray, out: DoubleArray) {
        val c = C
        val m = M
        for (slot in 0 until 18) {
            System.arraycopy(x, 0, x, 32, 480)
            for (i in 0 until 32) x[31 - i] = pcm[32 * slot + i]
            for (i in 0 until 64) {
                var s = 0.0
                for (j in 0 until 8) s += c[i + 64 * j] * x[i + 64 * j]
                y[i] = s
            }
            for (k in 0 until 32) {
                var s = 0.0
                for (i in 0 until 64) s += m[k * 64 + i] * y[i]
                out[slot * 32 + k] = if (slot % 2 == 1 && k % 2 == 1) -s else s
            }
        }
    }

    private companion object {
        /** Analysis window C[i]. */
        val C = DoubleArray(512) { Tables.enwindowInt[it].toDouble() / (1 shl 21).toDouble() }

        /** Matrixing cos((2k+1)(i−16)π/64), [k·64 + i]. */
        val M = DoubleArray(32 * 64) {
            val k = it / 64
            val i = it % 64
            LibM.cos((2 * k + 1).toDouble() * (i.toDouble() - 16.0) * Math.PI / 64.0)
        }
    }
}
