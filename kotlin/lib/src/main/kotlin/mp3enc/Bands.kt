package mp3enc

/*
 * Scalefactor-band layouts shared by the psychoacoustic model and the quantizer.
 *
 * Long blocks: 22 bands (sfb 0..20 plus the tail band 21 without a scalefactor).
 * Short blocks: 13 bands × 3 windows, indexed `3·s + w`, each a contiguous range of
 * the spectrum in bitstream order (band s, window w).
 */

public val PRETAB: IntArray = intArrayOf(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2)

public class Band(
    /** Line range in `xr` (bitstream order). */
    @JvmField public val start: Int,
    @JvmField public val end: Int,
    /** Scalefactor slot (long: sfb, short: 3·sfb + window); -1 for the tail band. */
    @JvmField public val sf: Int,
    @JvmField public val sfmax: Int,
    @JvmField public val pretab: Int,
    @JvmField public val window: Int,
    /** sfb index (long 0..21, short 0..12). */
    @JvmField public val part: Int,
    /** Line range within one window's spectrum (for frequencies). */
    @JvmField public val lo: Int,
    @JvmField public val hi: Int,
) {
    public val width: Int get() = end - start
    public val hasSf: Boolean get() = sf >= 0
}

public class Layout(
    @JvmField public val short: Boolean,
    /** MPEG-2 LSF or MPEG-2.5 sample rate (scalefactors coded with the 9-bit scalefac_compress). */
    @JvmField public val lsf: Boolean,
    @JvmField public val bands: Array<Band>,
    /** Frequency spacing of the lines in Hz. */
    @JvmField public val lineHz: Double,
    /** Number of distinct sfb parts (22 long, 13 short). */
    @JvmField public val parts: Int,
) {
    public companion object {
        public fun long(sr: Int, fs: Int): Layout {
            val t = Tables.sfbLong[sr]
            val bands = Array(22) { b ->
                Band(
                    start = t[b], end = t[b + 1], sf = if (b < 21) b else -1,
                    sfmax = if (b < 11) 15 else 7, pretab = if (b < 21) PRETAB[b] else 0,
                    window = 0, part = b, lo = t[b], hi = t[b + 1],
                )
            }
            return Layout(false, sr >= 3, bands, fs.toDouble() / 2.0 / 576.0, 22)
        }

        public fun short(sr: Int, fs: Int): Layout {
            val t = Tables.sfbShort[sr]
            val bands = ArrayList<Band>(39)
            for (s in 0 until 13) {
                val b0 = t[s]
                val b1 = t[s + 1]
                val width = b1 - b0
                for (w in 0 until 3) {
                    val start = 3 * b0 + w * width
                    bands.add(
                        Band(
                            start = start, end = start + width, sf = if (s < 12) 3 * s + w else -1,
                            sfmax = if (s < 6) 15 else 7, pretab = 0, window = w, part = s, lo = b0, hi = b1,
                        )
                    )
                }
            }
            return Layout(true, sr >= 3, bands.toTypedArray(), fs.toDouble() / 2.0 / 192.0, 13)
        }
    }
}

/**
 * Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
 * (22.05 / 24 / 16 kHz), 6..8 MPEG-2.5 (11.025 / 12 / 8 kHz), -1 if unsupported. The header
 * field is `index % 3`, the version bits are selected by `index / 3`.
 */
public fun sampleRateIndex(fs: Long): Int = when (fs) {
    44100L -> 0
    48000L -> 1
    32000L -> 2
    22050L -> 3
    24000L -> 4
    16000L -> 5
    11025L -> 6
    12000L -> 7
    8000L -> 8
    else -> -1
}

/** Both layouts for one sample rate. */
public class Layouts(sr: Int, fs: Int) {
    public val long: Layout = Layout.long(sr, fs)
    public val short: Layout = Layout.short(sr, fs)
    public val sfbLong: IntArray = Tables.sfbLong[sr].copyOf()
    public val sfbShort: IntArray = Tables.sfbShort[sr].copyOf()

    public fun forBlock(blockType: Int): Layout = if (blockType == 2) short else long
}
