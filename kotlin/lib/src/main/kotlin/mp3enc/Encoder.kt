package mp3enc

/** Rate control: CBR at `kbps`, or VBR at quality `v` (0 = best … 9). */
public sealed class RateMode {
    public data class Cbr(val kbps: Long) : RateMode()
    public data class Vbr(val v: Long) : RateMode()
}

public enum class ChannelMode { Joint, Stereo, Mono }

public data class Config(
    val rate: RateMode = RateMode.Vbr(2),
    val channelMode: ChannelMode = ChannelMode.Joint,
    val lowpass: Double? = null,
    val writeTag: Boolean = true,
    /** Force the coded sample rate (input is resampled down to it); null = automatic. */
    val outRate: Long? = null,
)

public class Encoded(
    public val bytes: ByteArray,
    /** Audio frames (excluding the tag frame). */
    public val frames: Int,
    public val lowpass: Double,
    /** Coded sample rate. */
    public val sampleRate: Int,
)

/** Frame loop: analysis, psy, stereo decision, rate control and stream assembly. */
public object Encoder {
    /** Encoder + decoder delay in samples, measured with a click (DESIGN §9). */
    public const val TOTAL_LAG: Int = 1057

    /** Decoder delay that ffmpeg adds to the LAME start padding. */
    internal const val DECODER_DELAY = 529

    /**
     * VBR ATH offset relative to `ath` per level: lower at V0–V2, where it gained 0.04–0.08 ODG at
     * equal bitrate (VBR_Q_DB raised to compensate); V3+ measured worse with it.
     */
    internal val VBR_ATH_DELTA = doubleArrayOf(-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)

    /**
     * VBR quality offset Q_DB per V level, calibrated so each level's average bitrate on the SQAM
     * holdout matches LAME's (V5..V9 are encoded at 32 kHz). `tuning.vbrBase` shifts all levels.
     */
    internal val VBR_Q_DB = doubleArrayOf(-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8)

    /** Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12); V7..V9 calibrated to LAME's bitrates. */
    internal val VBR_Q_DB_LSF = doubleArrayOf(-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79)

    internal const val FRAC_1_SQRT_2 = 0.7071067811865476

    internal fun defaultLowpass(rate: RateMode, nch: Int): Double = when (rate) {
        is RateMode.Cbr -> {
            val perCh = if (nch == 2) rate.kbps / 2 else rate.kbps
            when {
                perCh <= 48 -> 15000.0
                perCh <= 56 -> 15600.0
                perCh <= 64 -> 17000.0
                perCh <= 80 -> 17500.0
                perCh <= 96 -> 18600.0
                perCh <= 112 -> 19400.0
                perCh <= 159 -> 19700.0
                else -> 20500.0
            }
        }
        is RateMode.Vbr -> doubleArrayOf(19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0)[
            minOf(rate.v, 9L).toInt()
        ]
    }

    /**
     * MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12); null = MPEG-1.
     * CBR by kbps per channel (stereo: kbps/2) up to `tuning.lsfKbps`; VBR from `tuning.lsfVbr` up.
     */
    private fun lsfChoice(rate: RateMode, codedCh: Int): Pair<Int, Double>? {
        val tn = Tuning.current
        return when (rate) {
            is RateMode.Cbr -> {
                val perCh = if (codedCh == 2) rate.kbps / 2 else rate.kbps
                if (perCh.toDouble() > tn.lsfKbps) return null
                when {
                    perCh <= 8 -> 16000 to 4000.0
                    perCh <= 16 -> 16000 to 5500.0
                    perCh <= 24 -> 16000 to 7000.0
                    perCh <= 32 -> 22050 to 9000.0
                    else -> 24000 to 11000.0
                }
            }
            is RateMode.Vbr -> {
                if (rate.v.toDouble() < tn.lsfVbr) return null
                if (rate.v >= 9) 16000 to 7000.0 else 24000 to 11000.0
            }
        }
    }

    private fun contains(rates: IntArray, kbps: Long): Boolean = rates.any { it.toLong() == kbps }

    /** Coded sample rate and lowpass chosen for an input rate (DESIGN §0, §12). */
    internal fun chooseRate(fsIn: Int, cfg: Config, codedCh: Int): Pair<Int, Double> {
        val tn = Tuning.current
        val lpDefault = defaultLowpass(cfg.rate, codedCh) * tn.lpScale
        val lp = cfg.lowpass ?: lpDefault
        val r = cfg.outRate
        if (r != null) {
            if (sampleRateIndex(r) < 0 || r > fsIn.toLong()) throw Mp3Exception("cannot encode $fsIn Hz input at $r Hz")
            return r.toInt() to lp
        }
        if (sampleRateIndex(fsIn.toLong()) < 0) return fsIn to lp // rejected by Mp3StreamEncoder with a clear message
        // Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
        val lsf = lsfChoice(cfg.rate, codedCh)
        if (lsf != null) {
            val lp2 = cfg.lowpass ?: lsf.second
            if (fsIn > lsf.first) return lsf.first to lp2
            if (fsIn <= 24000) return fsIn to lp2
        }
        // CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
        val rate = cfg.rate
        if (rate is RateMode.Cbr) {
            val kbps = rate.kbps
            val inMpeg1 = contains(Bitstream.BITRATES, kbps) && kbps != 0L
            val inLsf = contains(Bitstream.BITRATES_LSF, kbps) && kbps != 0L
            if (!inMpeg1 && inLsf && fsIn > 24000) {
                val to = if (kbps >= 144) 24000 else 16000
                return to to fmin(lp, 0.98 * to.toDouble() / 2.0)
            }
            if (!inLsf && inMpeg1 && fsIn < 32000) throw Mp3Exception("$kbps kbps needs a sample rate of 32 kHz or more")
        }
        if (fsIn > 32000 && lp <= tn.resampleLp) return 32000 to lp
        return fsIn to lp
    }

    /** CBR frame sizes with the padding accumulator. */
    internal class CbrFrames(val kbps: Int, val fs: Int, val lsf: Boolean) {
        var rem = 0L
        fun next(): Boolean {
            val k = if (lsf) 72_000L else 144_000L
            rem += (k * kbps) % fs
            return if (rem >= fs) {
                rem -= fs; true
            } else false
        }
    }

    /**
     * Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
     * input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
     */
    public const val SAMPLE_LIMIT: Float = 2_097_152.0f

    /** Encodes a whole signal: a wrapper around [Mp3StreamEncoder] (same bytes, tag written in place). */
    public fun encode(audio: Audio, cfg: Config): Encoded {
        val s = Mp3StreamEncoder(audio.sampleRate, audio.channels.size, cfg)
        val body = s.encode(audio.channels)
        val rest = s.finish()
        val bytes = body.copyOf(body.size + rest.size)
        System.arraycopy(rest, 0, bytes, body.size, rest.size)
        val tag = s.tagFrame()
        if (tag != null) System.arraycopy(tag, 0, bytes, 0, tag.size)
        return Encoded(bytes, s.stats.frames, s.lowpass, s.sampleRate)
    }

    internal val dbgFrame: Int? = System.getenv("MP3_DBG_FRAME")?.let { parseRustU32(it)?.toInt() }

    internal class ChannelState {
        val fb = Analysis()
        var prevSb = DoubleArray(576)
        var sb = DoubleArray(576)
        val psy = PsyState()
    }

    /** Rust `f64 as i64` (saturating, NaN → 0) — Kotlin's toLong() behaves the same. */
    internal fun f64ToI64(x: Double): Long = x.toLong()

    /** scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused). */
    internal fun applyScfsi(coded: List<List<Coded>>) {
        val g0 = coded[0]
        val g1 = coded[1]
        for (ch in g1.indices) g1[ch].applyScfsi(g0[ch])
    }
}
