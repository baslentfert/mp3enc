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
    private const val DECODER_DELAY = 529

    /**
     * VBR ATH offset relative to `ath` per level: lower at V0–V2, where it gained 0.04–0.08 ODG at
     * equal bitrate (VBR_Q_DB raised to compensate); V3+ measured worse with it.
     */
    private val VBR_ATH_DELTA = doubleArrayOf(-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)

    /**
     * VBR quality offset Q_DB per V level, calibrated so each level's average bitrate on the SQAM
     * holdout matches LAME's (V5..V9 are encoded at 32 kHz). `tuning.vbrBase` shifts all levels.
     */
    private val VBR_Q_DB = doubleArrayOf(-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8)

    /** Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12); V7..V9 calibrated to LAME's bitrates. */
    private val VBR_Q_DB_LSF = doubleArrayOf(-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79)

    private const val FRAC_1_SQRT_2 = 0.7071067811865476

    private fun defaultLowpass(rate: RateMode, nch: Int): Double = when (rate) {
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
    private fun chooseRate(fsIn: Int, cfg: Config, codedCh: Int): Pair<Int, Double> {
        val tn = Tuning.current
        val lpDefault = defaultLowpass(cfg.rate, codedCh) * tn.lpScale
        val lp = cfg.lowpass ?: lpDefault
        val r = cfg.outRate
        if (r != null) {
            if (sampleRateIndex(r) < 0 || r > fsIn.toLong()) throw Mp3Exception("cannot encode $fsIn Hz input at $r Hz")
            return r.toInt() to lp
        }
        if (sampleRateIndex(fsIn.toLong()) < 0) return fsIn to lp // rejected by encodeAt with a clear message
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
    private class CbrFrames(val kbps: Int, val fs: Int, val lsf: Boolean) {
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

    public fun encode(audio: Audio, cfg: Config): Encoded {
        if (audio.channels.any { c -> c.any { !(Math.abs(it) <= SAMPLE_LIMIT) } }) {
            val channels = Array(audio.channels.size) { c ->
                val src = audio.channels[c]
                FloatArray(src.size) { val s = src[it]; if (s.isNaN()) 0.0f else s.coerceIn(-SAMPLE_LIMIT, SAMPLE_LIMIT) }
            }
            return encode(Audio(audio.sampleRate, channels), cfg)
        }
        // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer
        // frequency resolution, less overhead per second).
        val codedCh = if (audio.channels.size == 1 || cfg.channelMode == ChannelMode.Mono) 1 else 2
        val (to, lp) = chooseRate(audio.sampleRate, cfg, codedCh)
        if (to != audio.sampleRate) {
            val cutoff = fmin(lp, 15500.0 * to.toDouble() / 32000.0)
            val channels = Array(audio.channels.size) { c ->
                val src = audio.channels[c]
                val x = DoubleArray(src.size) { src[it].toDouble() }
                val y = Resample.resample(x, audio.sampleRate, to, cutoff)
                FloatArray(y.size) { y[it].toFloat() }
            }
            return encodeAt(Audio(to, channels), cfg.copy(lowpass = lp))
        }
        return encodeAt(audio, cfg.copy(lowpass = lp))
    }

    private val dbgFrame: Int? = System.getenv("MP3_DBG_FRAME")?.let { parseRustU32(it)?.toInt() }

    private class ChannelState {
        val fb = Analysis()
        var prevSb = DoubleArray(576)
        var sb = DoubleArray(576)
        val psy = PsyState()
    }

    private fun encodeAt(audio: Audio, cfg: Config): Encoded {
        val fs = audio.sampleRate
        val sr = sampleRateIndex(fs.toLong())
        if (sr < 0) {
            throw Mp3Exception("sample rate $fs Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)")
        }
        if (audio.channels.isEmpty() || audio.channels.size > 2) {
            throw Mp3Exception("${audio.channels.size} channels not supported (1 or 2 only)")
        }
        val tn = Tuning.current
        // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
        val lsf = sr >= 3
        val ngr = if (lsf) 1 else 2
        val spf = 576 * ngr
        val rates = Bitstream.bitrates(lsf)
        val resvMax = if (lsf) StreamWriter.RESV_MAX_LSF else StreamWriter.RESV_MAX
        val rate = cfg.rate
        val cbrIndex: Int = when (rate) {
            is RateMode.Cbr -> {
                val i = rates.indexOfFirst { it.toLong() == rate.kbps && it != 0 }
                if (i < 0) throw Mp3Exception("invalid bitrate ${rate.kbps} kbps at $fs Hz")
                i
            }
            is RateMode.Vbr -> {
                if (rate.v > 9) throw Mp3Exception("invalid VBR quality ${rate.v} (0..9)")
                -1
            }
        }

        // Coded channels in int16 units.
        fun toF64(c: FloatArray) = DoubleArray(c.size) { c[it].toDouble() }
        val pcm: Array<DoubleArray>
        val mode: Int
        if (audio.channels.size == 1) {
            pcm = arrayOf(toF64(audio.channels[0])); mode = Bitstream.MODE_MONO
        } else {
            when (cfg.channelMode) {
                ChannelMode.Mono -> {
                    val l = audio.channels[0]
                    val r = audio.channels[1]
                    pcm = arrayOf(DoubleArray(minOf(l.size, r.size)) { (l[it].toDouble() + r[it].toDouble()) / 2.0 })
                    mode = Bitstream.MODE_MONO
                }
                ChannelMode.Stereo -> {
                    pcm = Array(2) { toF64(audio.channels[it]) }; mode = Bitstream.MODE_STEREO
                }
                ChannelMode.Joint -> {
                    pcm = Array(2) { toF64(audio.channels[it]) }; mode = Bitstream.MODE_JOINT
                }
            }
        }
        val nch = pcm.size
        val n = pcm[0].size
        val sideBytes = Bitstream.sideInfoBytes(nch, lsf)

        val nFrames = (n + TOTAL_LAG + spf - 1) / spf
        val nGr = ngr * nFrames
        val startPad = TOTAL_LAG - DECODER_DELAY
        val endPad = nFrames * spf - startPad - n

        val attacks = BlockSwitch.detectAttacks(pcm, nGr + 1)
        val types = BlockSwitch.blockTypes(attacks, nGr)

        val lowpass = fmin(cfg.lowpass ?: (defaultLowpass(rate, nch) * tn.lpScale), 0.98 * fs.toDouble() / 2.0)
        val layouts = Layouts(sr, fs)
        val mdct = Mdct(fs, lowpass, layouts.sfbShort)
        val qDb = when (rate) {
            is RateMode.Cbr -> tn.cbrQ
            is RateMode.Vbr -> if (lsf) VBR_Q_DB_LSF[rate.v.toInt()] + tn.vbrBase + 15.5 + tn.lsfQ
            else VBR_Q_DB[rate.v.toInt()] + tn.vbrBase + 15.5
        }
        // CBR: the ATH drops at high rates (spare bits go to quiet passages and bands). VBR: a
        // per-level offset (the bits are paid for by a higher Q_DB, which only pays off at V0–V2).
        val ath = when (rate) {
            is RateMode.Cbr -> tn.athAt(rate.kbps.toDouble() / nch.toDouble())
            is RateMode.Vbr -> tn.ath + VBR_ATH_DELTA[rate.v.toInt()]
        }
        val psy = Psy(layouts, qDb, ath)

        // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
        var tagIndex = -1
        if (cfg.writeTag) {
            var i = if (cbrIndex >= 0) cbrIndex else 9
            while (Bitstream.frameBytes(rates[i], fs, false, lsf) < 4 + sideBytes + Xing.TAG_BYTES) i++
            tagIndex = i
        }
        val tagLen = if (tagIndex >= 0) Bitstream.frameBytes(rates[tagIndex], fs, false, lsf) else 0

        val writer = StreamWriter(tagLen, resvMax)
        val chans = Array(nch) { ChannelState() }
        val cbr = if (cbrIndex >= 0) CbrFrames(rates[cbrIndex], fs, lsf) else null
        var minKbps = Long.MAX_VALUE

        val scale = 1.0 / 32768.0
        val pcmBuf = DoubleArray(576)
        val xr = Array(2) { Array(2) { DoubleArray(576) } } // [gr][ch]
        val xrMs = Array(2) { Array(2) { DoubleArray(576) } }
        val bt = IntArray(2)
        for (k in 0 until nFrames) {
            // Analysis and psychoacoustics for all granules of the frame.
            for (gr in 0 until 2) for (ch in 0 until 2) xr[gr][ch].fill(0.0)
            val stats = arrayOf(ArrayList<BandStats>(2), ArrayList<BandStats>(2))
            bt[0] = 0; bt[1] = 0
            for (gr in 0 until ngr) {
                val g = ngr * k + gr
                bt[gr] = types[g]
                for (ch in 0 until nch) {
                    val st = chans[ch]
                    val src = pcm[ch]
                    for (i in 0 until 576) {
                        val idx = 576 * g + i
                        pcmBuf[i] = if (idx < src.size) src[idx] * scale else 0.0
                    }
                    st.fb.granule(pcmBuf, st.sb)
                    mdct.transform(st.prevSb, st.sb, bt[gr], xr[gr][ch])
                    val t = st.prevSb; st.prevSb = st.sb; st.sb = t
                    val s = psy.analyze(st.psy, layouts.forBlock(bt[gr]), xr[gr][ch])
                    stats[gr].add(s)
                    if (dbgFrame == k) {
                        fun f(v: DoubleArray) = v.joinToString(" ") { "%.1f".format(10.0 * LibM.log10(it + 1e-30)) }
                        System.err.println("gr$gr ch$ch bt${bt[gr]}\n  en   ${f(s.en)}\n  xmin ${f(s.xmin)}")
                    }
                }
            }

            // Stereo decision (per frame).
            var ms = false
            if (mode == Bitstream.MODE_JOINT) {
                var peLr = 0.0
                var peMs = 0.0
                val xminMs = arrayOfNulls<DoubleArray>(2)
                for (gr in 0 until 2) for (ch in 0 until 2) System.arraycopy(xr[gr][ch], 0, xrMs[gr][ch], 0, 576)
                for (gr in 0 until ngr) {
                    val layout = layouts.forBlock(bt[gr])
                    val l = stats[gr][0]
                    val r = stats[gr][1]
                    val xm = DoubleArray(l.xmin.size) { fmin(l.xmin[it], r.xmin[it]) }
                    xminMs[gr] = xm
                    for (i in 0 until 576) {
                        val a = xr[gr][0][i]
                        val b = xr[gr][1][i]
                        xrMs[gr][0][i] = (a + b) * FRAC_1_SQRT_2
                        xrMs[gr][1][i] = (a - b) * FRAC_1_SQRT_2
                    }
                    for (ch in 0 until 2) {
                        peLr += PsyMath.perceptualEntropy(layout, stats[gr][ch].en, stats[gr][ch].xmin)
                        val en = PsyMath.bandEnergies(layout, xrMs[gr][ch])
                        peMs += PsyMath.perceptualEntropy(layout, en, xm)
                    }
                }
                if (peMs < tn.msBias * peLr) {
                    ms = true
                    for (gr in 0 until 2) for (ch in 0 until 2) System.arraycopy(xrMs[gr][ch], 0, xr[gr][ch], 0, 576)
                    for (gr in 0 until ngr) for (s in stats[gr]) s.xmin = xminMs[gr]!!.copyOf()
                }
            }

            // Rate control.
            val r = writer.available()
            val coded = List(ngr) { ArrayList<Coded>(nch) }
            val bitrateIndex: Int
            val padding: Boolean
            val slot: Int
            if (cbr != null) {
                padding = cbr.next()
                bitrateIndex = cbrIndex
                slot = Bitstream.frameBytes(cbr.kbps, fs, padding, lsf) - 4 - sideBytes
                val meanGr = 8L * slot / ngr
                var resvBits = 8L * r
                for (gr in 0 until ngr) {
                    val last = gr + 1 == ngr
                    val layout = layouts.forBlock(bt[gr])
                    val qs = Array(nch) { ch -> Quantizer(layout, bt[gr], layouts.sfbLong, xr[gr][ch], stats[gr][ch].xmin) }
                    val idealP = arrayOfNulls<Params>(nch)
                    val idealB = LongArray(nch)
                    for (ch in 0 until nch) {
                        val p = qs[ch].ideal()
                        val b = qs[ch].bits(p)
                        check(b >= 0)
                        idealP[ch] = p; idealB[ch] = b
                    }
                    var need = 0L
                    for (b in idealB) need += b
                    val factor = if (last) 1.0 else tn.resvFrac
                    // The last granule keeps 8 bits back for the byte padding at the end of the frame.
                    val grant = minOf(need, meanGr + f64ToI64(factor * resvBits.toDouble()) - if (last) 8 else 0)
                    val budgets = LongArray(nch) { ch ->
                        val b = idealB[ch]
                        minOf(if (need <= grant) b else grant * b / maxOf(need, 1L), 4095L)
                    }
                    val over = resvBits + meanGr - need - 8L * resvMax
                    var used = 0L
                    for (ch in 0 until nch) {
                        val q = qs[ch]
                        val ip = idealP[ch]!!
                        val b = idealB[ch]
                        // Rust passes budgets as u32 (`as u32` wraps negative values).
                        val budget = budgets[ch] and 0xFFFFFFFFL
                        val p = if (b > budgets[ch]) {
                            val f = q.fit(ip, budget)
                            q.outerLoop(f, budget)
                        } else if (over > 0) {
                            q.fill(ip, minOf(b + over / nch, 4095L) and 0xFFFFFFFFL)
                        } else {
                            ip.copy()
                        }
                        val c = q.finish(p)
                        if (dbgFrame == k) {
                            System.err.println(
                                "RC gr$gr ch$ch resv=$resvBits need=$need grant=$grant over=$over ideal_gg=${ip.gg} " +
                                    "ideal_bits=$b budget=${budgets[ch]} final_gg=${p.gg} bits=${c.part2_3Length()} " +
                                    "sf=${p.sf.copyOf(21).joinToString(", ", "[", "]")}"
                            )
                        }
                        used += c.part2_3Length()
                        coded[gr].add(c)
                    }
                    resvBits += meanGr - used
                }
                if (!lsf) applyScfsi(coded)
            } else {
                val sMax = Bitstream.frameBytes(rates[14], fs, false, lsf) - 4 - sideBytes
                val maxBits = minOf(8L * (sMax + r) / (ngr * nch), 4095L)
                for (gr in 0 until ngr) {
                    val layout = layouts.forBlock(bt[gr])
                    for (ch in 0 until nch) {
                        val q = Quantizer(layout, bt[gr], layouts.sfbLong, xr[gr][ch], stats[gr][ch].xmin)
                        val ideal = q.ideal()
                        var p = q.fit(ideal, maxBits)
                        // Outer loop only when the budget forced a coarser gain than the ideal.
                        if (p.gg != ideal.gg) p = q.outerLoop(p, maxBits)
                        coded[gr].add(q.finish(p))
                    }
                }
                if (!lsf) applyScfsi(coded)
                var bits = 0L
                for (g in coded) for (c in g) bits += c.part2_3Length()
                val bytes = ((bits + 7) / 8).toInt()
                var bi = -1
                for (i in 1..14) {
                    if (Bitstream.frameBytes(rates[i], fs, false, lsf) - 4 - sideBytes + r >= bytes) {
                        bi = i; break
                    }
                }
                check(bi >= 0) { "frame exceeds the largest bitrate" }
                bitrateIndex = bi
                padding = false
                slot = Bitstream.frameBytes(rates[bitrateIndex], fs, false, lsf) - 4 - sideBytes
                minKbps = minOf(minKbps, rates[bitrateIndex].toLong())
            }

            val modeExt = if (ms) 2 else 0
            val hdr = Bitstream.header(bitrateIndex, sr, padding, mode, modeExt)
            val side = Bitstream.sideInfo(r, coded)
            val main = Bitstream.mainData(coded)
            writer.pushFrame(hdr + side, main, slot)
        }

        val bytes = writer.bytes()
        if (tagIndex >= 0) {
            val total = bytes.size
            val header = Bitstream.header(tagIndex, sr, false, mode, 0)
            System.arraycopy(header, 0, bytes, 0, 4)
            val info = TagInfo(
                vbr = cbrIndex < 0,
                frames = nFrames.toLong() and 0xFFFFFFFFL,
                bytes = total.toLong(),
                toc = Xing.toc(writer.frameOffsets, total),
                quality = when (rate) {
                    is RateMode.Vbr -> rate.v * 10
                    is RateMode.Cbr -> 0L
                },
                lowpassHz = lowpass,
                bitrate = when (rate) {
                    is RateMode.Cbr -> rate.kbps
                    is RateMode.Vbr -> minOf(minKbps, 320L)
                },
                encDelay = startPad,
                padding = endPad,
                sampleRate = fs,
                musicCrc = Xing.crc16Arc(bytes, tagLen, bytes.size),
            )
            Xing.writeTag(bytes, sideBytes, info)
        }
        return Encoded(bytes, nFrames, lowpass, fs)
    }

    /** Rust `f64 as i64` (saturating, NaN → 0) — Kotlin's toLong() behaves the same. */
    private fun f64ToI64(x: Double): Long = x.toLong()

    /** scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused). */
    private fun applyScfsi(coded: List<List<Coded>>) {
        val g0 = coded[0]
        val g1 = coded[1]
        for (ch in g1.indices) g1[ch].applyScfsi(g0[ch])
    }
}
