package mp3enc

/**
 * Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
 * they can be overridden at run time with `MP3_TUNE="name=value,name=value"`.
 */
public class Tuning {
    /** ATH offset in dB (full-scale = 1.0 spectrum). */
    public var ath: Double = -106.0

    /**
     * ATH offset at high rates: `ath` up to athK0 kbps per channel, `athHi` from athK1,
     * linear in between. CBR only.
     */
    public var athHi: Double = -160.0
    public var athK0: Double = 48.0
    public var athK1: Double = 64.0

    /** Tonal masking offset: max(tmn, tmnBark + z) dB. */
    public var tmn: Double = 30.8
    public var tmnBark: Double = 12.5

    /** Noise masking offset in dB. */
    public var nmt: Double = 13.125

    /** Tonality = clamp((−sfm − tonLo) / tonRange, 0, 1). */
    public var tonLo: Double = 5.4
    public var tonRange: Double = 27.6

    /** Neighbourhood extension (lines) for the flatness measure. */
    public var tonExt: Int = 27

    /** Pre-echo control: max threshold rise per long granule / per short window. */
    public var longEcho: Double = 2.25
    public var shortEcho: Double = 3.9

    /** Short blocks never demand more than this SNR (dB) per band. */
    public var shortSnr: Double = 27.6

    /** Floor the previous granule's threshold at the ATH for pre-echo limiting (0 = off). */
    public var echoAth: Double = 1.0

    /** Extra step allowance for the band without scalefactor. */
    public var tailSlack: Int = 8
    public var attackRatio: Double = 2.0

    /** MS is chosen when PE_MS < msBias · PE_LR. */
    public var msBias: Double = 1.25

    /** CBR quality offset in dB. */
    public var cbrQ: Double = -6.972

    /** Share of the reservoir granule 0 may take. */
    public var resvFrac: Double = 0.6

    /** Multiplier on the default lowpass frequency. */
    public var lpScale: Double = 1.024

    /** Allowed-noise tilt in dB per bark relative to bark 10 (positive: more noise up high). */
    public var tilt: Double = 0.95

    /** VBR quality offset (shifts every level of the VBR Q_DB tables). */
    public var vbrBase: Double = -15.5

    /** CBR encodes at 32 kHz when the lowpass is at or below this (Hz); 0 disables. */
    public var resampleLp: Double = 17500.0

    /** Outer-loop iterations after a budget fit (0 = off). */
    public var outerIter: Double = 8.0

    /** CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables). */
    public var lsfKbps: Double = 40.0

    /** VBR encodes as MPEG-2 LSF from this V level up (10 disables). */
    public var lsfVbr: Double = 6.0

    /** Extra VBR Q_DB when coding at an LSF rate. */
    public var lsfQ: Double = 0.0

    /** ATH offset in dB for a stream of [kbpsPerCh] kbps per coded channel. */
    public fun athAt(kbpsPerCh: Double): Double {
        val t = ((kbpsPerCh - athK0) / fmax(athK1 - athK0, 1e-9)).coerceIn(0.0, 1.0)
        return ath + t * (athHi - ath)
    }

    public companion object {
        /** The process-wide tuning (defaults, overridden by `MP3_TUNE`). */
        public val current: Tuning by lazy { fromSpec(System.getenv("MP3_TUNE")) }

        /** Parse an `MP3_TUNE` specification (null = defaults). */
        public fun fromSpec(spec: String?): Tuning {
            val t = Tuning()
            if (spec == null) return t
            for (item in spec.split(',').filter { it.isNotEmpty() }) {
                val eq = item.indexOf('=')
                require(eq >= 0) { "MP3_TUNE: bad item $item" }
                val k = item.substring(0, eq).trim()
                val x = parseRustF64(item.substring(eq + 1).trim()) ?: throw IllegalArgumentException("MP3_TUNE: bad value $item")
                when (k) {
                    "ath" -> t.ath = x
                    "ath_hi" -> t.athHi = x
                    "ath_k0" -> t.athK0 = x
                    "ath_k1" -> t.athK1 = x
                    "tmn" -> t.tmn = x
                    "tmn_bark" -> t.tmnBark = x
                    "nmt" -> t.nmt = x
                    "ton_lo" -> t.tonLo = x
                    "ton_range" -> t.tonRange = x
                    "ton_ext" -> t.tonExt = fmax(roundHalfAway(x), 0.0).toInt()
                    "long_echo" -> t.longEcho = x
                    "short_echo" -> t.shortEcho = x
                    "short_snr" -> t.shortSnr = x
                    "echo_ath" -> t.echoAth = x
                    "tail_slack" -> t.tailSlack = roundHalfAway(x).toInt()
                    "attack_ratio" -> t.attackRatio = x
                    "ms_bias" -> t.msBias = x
                    "cbr_q" -> t.cbrQ = x
                    "resv_frac" -> t.resvFrac = x
                    "lp_scale" -> t.lpScale = x
                    "tilt" -> t.tilt = x
                    "vbr_base" -> t.vbrBase = x
                    "resample_lp" -> t.resampleLp = x
                    "outer_iter" -> t.outerIter = x
                    "lsf_kbps" -> t.lsfKbps = x
                    "lsf_vbr" -> t.lsfVbr = x
                    "lsf_q" -> t.lsfQ = x
                    else -> throw IllegalArgumentException("MP3_TUNE: unknown parameter $k")
                }
            }
            return t
        }
    }
}

/** Rust's `f64::round`: halfway cases away from zero. */
internal fun roundHalfAway(x: Double): Double =
    if (x.isNaN() || x.isInfinite()) x else Math.copySign(Math.round(Math.abs(x)).toDouble(), x)

private val RUST_F64 = Regex("[+-]?(?:(?:\\d+\\.?\\d*|\\.\\d+)(?:[eE][+-]?\\d+)?|(?i:inf|infinity|nan))")

/** Parse a float the way Rust's `str::parse::<f64>` does (no Java-only forms like `1d`). */
public fun parseRustF64(s: String): Double? {
    if (!RUST_F64.matches(s)) return null
    val body = s.trimStart('+', '-')
    val neg = s.startsWith('-')
    val v = when (body.lowercase()) {
        "inf", "infinity" -> Double.POSITIVE_INFINITY
        "nan" -> Double.NaN
        else -> body.toDouble()
    }
    return if (neg) -v else v
}

/** Parse an unsigned 32-bit integer the way Rust's `str::parse::<u32>` does. */
public fun parseRustU32(s: String): Long? {
    val body = if (s.startsWith('+')) s.substring(1) else s
    if (body.isEmpty() || !body.all { it in '0'..'9' }) return null
    val v = body.toBigInteger()
    return if (v > 4294967295L.toBigInteger()) null else v.toLong()
}
