package mp3enc

/**
 * Streaming MPEG-1 / MPEG-2 LSF Layer III encoder (DESIGN §9, "Streaming"): feed PCM in pieces of
 * any length with [encode], get the MP3 bytes that are final so far; [finish] returns the rest.
 * The output is byte-identical to [Encoder.encode] on the whole signal (which is a wrapper around
 * this class). Memory stays a few frames of PCM plus one offset per frame for the Xing seek table.
 *
 * With `config.writeTag` the stream starts with an empty frame; after [finish], [tagFrame] returns
 * the Xing/LAME frame of the same size to write over it.
 *
 * `sampleRate` and `channels` (1 or 2) describe the input; rate choice, resampling and MPEG-2 LSF
 * as [Encoder.encode], which throws the same [Mp3Exception]s. Not thread-safe.
 */
public class Mp3StreamEncoder(sampleRate: Int, channels: Int, config: Config) {
    /** Progress so far: audio frames (excluding the tag frame), bytes returned, coded samples. */
    public class Stats(public val frames: Int, public val bytes: Long, public val samples: Long)

    private val inputChannels: Int = channels

    /** Coded sample rate. */
    public val sampleRate: Int

    /** Lowpass in Hz. */
    public val lowpass: Double

    private val cfg: Config
    private val tn = Tuning.current
    private val ratio = tn.attackRatio
    private val sr: Int
    private val lsf: Boolean
    private val ngr: Int
    private val spf: Int
    private val rates: IntArray
    private val resvMax: Int
    private val cbrIndex: Int
    private val mode: Int
    private val nch: Int
    private val sideBytes: Int
    private val layouts: Layouts
    private val mdct: Mdct
    private val psy: Psy
    private val tagIndex: Int
    private val tagLen: Int
    private val writer: StreamWriter
    private val chans: Array<Encoder.ChannelState>
    private val cbr: Encoder.CbrFrames?
    private var minKbps = Long.MAX_VALUE
    private val resamplers: Array<Resampler>?

    /** Coded PCM (int16 units) from absolute sample `bufBase` on; `bufLen` samples held per channel. */
    private val pcm: Array<DoubleArray>
    private var bufBase = 0L
    private var bufLen = 0
    private val avail: Long get() = bufBase + bufLen

    /** Attack-detection segment energies (DESIGN §3) from segment `eBase` on, `eLen` per channel. */
    private val energies: Array<DoubleArray>
    private var eBase = 0L
    private var eLen = 0

    private var prevType = 0
    private var framesDone = 0
    private var nFrames = -1
    private var finished = false
    private var emitted = 0L
    private var musicCrc = 0

    private val scale = 1.0 / 32768.0
    private val pcmBuf = DoubleArray(576)
    private val xr = Array(2) { Array(2) { DoubleArray(576) } } // [gr][ch]
    private val xrMs = Array(2) { Array(2) { DoubleArray(576) } }
    private val bt = IntArray(2)

    init {
        // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer
        // frequency resolution, less overhead per second).
        val codedCh = if (channels == 1 || config.channelMode == ChannelMode.Mono) 1 else 2
        val (to, lp) = Encoder.chooseRate(sampleRate, config, codedCh)
        cfg = config.copy(lowpass = lp)
        val fs = to
        sr = sampleRateIndex(fs.toLong())
        if (sr < 0) {
            throw Mp3Exception("sample rate $fs Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000; MPEG-2.5: 8000, 11025, 12000)")
        }
        if (channels < 1 || channels > 2) {
            throw Mp3Exception("$channels channels not supported (1 or 2 only)")
        }
        // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
        lsf = sr >= 3
        ngr = if (lsf) 1 else 2
        spf = 576 * ngr
        rates = Bitstream.bitrates(lsf)
        resvMax = if (lsf) StreamWriter.RESV_MAX_LSF else StreamWriter.RESV_MAX
        val rate = cfg.rate
        cbrIndex = when (rate) {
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
        // Each input channel is resampled on its own; a mono downmix follows (as before).
        resamplers = if (to != sampleRate) {
            val cutoff = fmin(lp, 15500.0 * to.toDouble() / 32000.0)
            Array(channels) { Resampler(sampleRate, to, cutoff) }
        } else null

        mode = if (channels == 1) Bitstream.MODE_MONO else when (cfg.channelMode) {
            ChannelMode.Mono -> Bitstream.MODE_MONO
            ChannelMode.Stereo -> Bitstream.MODE_STEREO
            ChannelMode.Joint -> Bitstream.MODE_JOINT
        }
        nch = if (mode == Bitstream.MODE_MONO) 1 else 2
        sideBytes = Bitstream.sideInfoBytes(nch, lsf)
        this.sampleRate = fs
        lowpass = fmin(cfg.lowpass ?: (Encoder.defaultLowpass(rate, nch) * tn.lpScale), 0.98 * fs.toDouble() / 2.0)
        layouts = Layouts(sr, fs)
        mdct = Mdct(fs, lowpass, layouts.sfbShort)
        val qDb = when (rate) {
            is RateMode.Cbr -> tn.cbrQ
            is RateMode.Vbr -> if (lsf) Encoder.VBR_Q_DB_LSF[rate.v.toInt()] + tn.vbrBase + 15.5 + tn.lsfQ
            else Encoder.VBR_Q_DB[rate.v.toInt()] + tn.vbrBase + 15.5
        }
        // CBR: the ATH drops at high rates (spare bits go to quiet passages and bands). VBR: a
        // per-level offset (the bits are paid for by a higher Q_DB, which only pays off at V0–V2).
        val ath = when (rate) {
            is RateMode.Cbr -> tn.athAt(rate.kbps.toDouble() / nch.toDouble())
            is RateMode.Vbr -> tn.ath + Encoder.VBR_ATH_DELTA[rate.v.toInt()]
        }
        psy = Psy(layouts, qDb, ath)

        // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
        var ti = -1
        if (cfg.writeTag) {
            var i = if (cbrIndex >= 0) cbrIndex else 9
            while (Bitstream.frameBytes(rates[i], fs, false, lsf) < 4 + sideBytes + Xing.TAG_BYTES) i++
            ti = i
        }
        tagIndex = ti
        tagLen = if (tagIndex >= 0) Bitstream.frameBytes(rates[tagIndex], fs, false, lsf) else 0

        writer = StreamWriter(tagLen, resvMax)
        // Placeholder: an empty frame with the tag frame's header (zero side info = silence).
        if (tagIndex >= 0) writer.overwrite(0, tagHeader())
        chans = Array(nch) { Encoder.ChannelState() }
        cbr = if (cbrIndex >= 0) Encoder.CbrFrames(rates[cbrIndex], fs, lsf) else null
        pcm = Array(nch) { DoubleArray(CHUNK + 32768) }
        energies = Array(nch) { DoubleArray(64) }
    }

    private fun tagHeader(): ByteArray = Bitstream.header(tagIndex, sr, false, mode, 0)

    /** Progress so far. */
    public val stats: Stats get() = Stats(framesDone, emitted, avail)

    /**
     * Adds samples (int16 units, one array per input channel, all the same length, any length incl.
     * 0) and returns the MP3 bytes that are complete (possibly none). Non-finite or absurdly loud
     * samples are clamped as in [Encoder.encode]; the arrays are not modified or kept.
     */
    public fun encode(channels: Array<FloatArray>): ByteArray {
        check(!finished) { "encode after finish" }
        require(channels.size == inputChannels) { "${channels.size} arrays for $inputChannels channels" }
        val n = channels[0].size
        require(channels.all { it.size == n }) { "channel arrays differ in length" }
        val out = ByteSink()
        // In pieces, so the buffers stay small however much is passed at once.
        var start = 0
        while (start < n) {
            val end = minOf(start + CHUNK, n)
            append(channels, start, end)
            encodeFrames()
            out.add(drain())
            start = end
        }
        return out.toByteArray()
    }

    /** Encodes the rest (resampler tail, pipeline lag, zero padding) and returns the last bytes. */
    public fun finish(): ByteArray {
        check(!finished) { "finish called twice" }
        val rs = resamplers
        if (rs != null) appendCoded(Array(inputChannels) { toFloats(rs[it].finish()) })
        finished = true
        nFrames = ((avail + Encoder.TOTAL_LAG + spf - 1) / spf).toInt()
        encodeFrames()
        return drain()
    }

    /**
     * The Xing/Info frame with LAME tag to write over the first frame of the stream (same size);
     * null before [finish] or without `writeTag`.
     */
    public fun tagFrame(): ByteArray? {
        if (!finished || tagIndex < 0) return null
        val frame = ByteArray(tagLen)
        System.arraycopy(tagHeader(), 0, frame, 0, 4)
        val rate = cfg.rate
        val startPad = Encoder.TOTAL_LAG - Encoder.DECODER_DELAY
        val endPad = (nFrames.toLong() * spf - startPad - avail).toInt()
        val info = TagInfo(
            vbr = cbrIndex < 0,
            frames = nFrames.toLong() and 0xFFFFFFFFL,
            bytes = emitted,
            toc = Xing.toc(writer.frames, writer::frameOffset, emitted),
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
            sampleRate = sampleRate,
            musicCrc = musicCrc,
        )
        Xing.writeTag(frame, sideBytes, info)
        return frame
    }

    // ---- input ----

    private fun toFloats(y: DoubleArray) = FloatArray(y.size) { y[it].toFloat() }

    private fun append(channels: Array<FloatArray>, from: Int, to: Int) {
        val m = to - from
        // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer.
        val lim = Encoder.SAMPLE_LIMIT
        var x = Array(inputChannels) { c ->
            val src = channels[c]
            FloatArray(m) { val s = src[from + it]; if (s.isNaN()) 0.0f else s.coerceIn(-lim, lim) }
        }
        val rs = resamplers
        if (rs != null) {
            x = Array(inputChannels) { c ->
                val xc = x[c]
                toFloats(rs[c].process(DoubleArray(m) { xc[it].toDouble() }, 0, m))
            }
        }
        appendCoded(x)
    }

    /** Appends input-channel samples at the coded rate (downmixing to mono if needed). */
    private fun appendCoded(x: Array<FloatArray>) {
        val n = x[0].size
        if (bufLen + n > pcm[0].size) {
            val cap = maxOf(bufLen + n, pcm[0].size * 2)
            for (ch in 0 until nch) pcm[ch] = pcm[ch].copyOf(cap)
        }
        if (nch == 1 && x.size == 2) {
            val l = x[0]
            val r = x[1]
            val d = pcm[0]
            for (i in 0 until n) d[bufLen + i] = (l[i].toDouble() + r[i].toDouble()) / 2.0
        } else {
            for (ch in 0 until nch) {
                val s = x[ch]
                val d = pcm[ch]
                for (i in 0 until n) d[bufLen + i] = s[i].toDouble()
            }
        }
        bufLen += n
    }

    /** Coded sample `i` of channel `ch` (0 outside the signal). */
    private fun at(ch: Int, i: Long): Double = if (i >= 0 && i < avail) pcm[ch][(i - bufBase).toInt()] else 0.0

    /** Drops PCM and energies that no later frame reads. */
    private fun trim() {
        val g = ngr.toLong() * framesDone
        // Attack detection reads segments 3g−2 on.
        val firstSeg = maxOf(0L, 3 * g - 2)
        if (firstSeg > eBase) {
            val d = minOf(firstSeg - eBase, eLen.toLong()).toInt()
            for (e in energies) System.arraycopy(e, d, e, 0, eLen - d)
            eLen -= d
            eBase += d
        }
        // Next granule analysed starts at 576g; segment s starts at 192s − 608 and its high-pass
        // looks two samples back.
        val keep = minOf(avail, 576L * g, 192L * (eBase + eLen) - 608 - 2)
        val drop = keep - bufBase
        if (drop > 16384) {
            val d = drop.toInt()
            for (p in pcm) System.arraycopy(p, d, p, 0, bufLen - d)
            bufLen -= d
            bufBase = keep
        }
    }

    // ---- attack detection ----

    /** Computes high-passed segment energies through segment `last` (same terms as BlockSwitch). */
    private fun ensureEnergies(last: Long) {
        while (eBase + eLen <= last) {
            val s = eBase + eLen
            val start = 192L * s - 608
            val end = minOf(start + 192, avail + 2)
            check(finished || start + 192 <= avail)
            if (eLen == energies[0].size) for (ch in 0 until nch) energies[ch] = energies[ch].copyOf(eLen * 2)
            for (ch in 0 until nch) {
                var sum = 0.0
                var i = maxOf(start, 0L)
                while (i < end) {
                    val h = at(ch, i) - 2.0 * at(ch, i - 1) + at(ch, i - 2)
                    sum += h * h
                    i++
                }
                energies[ch][eLen] = sum
            }
            eLen++
        }
    }

    /** Segment s covers PCM `[192s − 608, 192s − 416)`; segments −2, −1 are silent. */
    private fun energy(ch: Int, s: Long): Double = if (s < 0) 0.0 else energies[ch][(s - eBase).toInt()]

    /** Granule g checks s = 3g..3g+3 (four segments, overlapping the next granule's region by one). */
    private fun attack(g: Long): Boolean {
        ensureEnergies(3 * g + 3)
        var attack = false
        for (ch in 0 until nch) {
            for (k in 0 until 4) {
                val s = 3 * g + k
                val ek = energy(ch, s)
                if (ek > BlockSwitch.ATTACK_FLOOR && ek > ratio * fmax(energy(ch, s - 1), energy(ch, s - 2))) attack = true
            }
        }
        return attack
    }

    // ---- encode ----

    /**
     * Encodes every frame whose input (incl. the look-ahead attack detection needs) is available,
     * or, after [finish], every remaining frame.
     */
    private fun encodeFrames() {
        while (true) {
            if (finished) {
                if (framesDone >= nFrames) break
            } else if (avail < spf.toLong() * (framesDone + 1) + 160) {
                break
            }
            encodeFrame(framesDone)
            framesDone++
            trim()
        }
    }

    /** Takes the final bytes from the writer and keeps the music CRC (bytes after the tag frame). */
    private fun drain(): ByteArray {
        val out = writer.take(finished)
        val skip = (tagLen - emitted).coerceIn(0L, out.size.toLong()).toInt()
        musicCrc = Xing.crc16Arc(out, skip, out.size, musicCrc)
        emitted += out.size
        return out
    }

    private fun encodeFrame(k: Int) {
        val fs = sampleRate
        // Analysis and psychoacoustics for all granules of the frame.
        for (gr in 0 until 2) for (ch in 0 until 2) xr[gr][ch].fill(0.0)
        val stats = arrayOf(ArrayList<BandStats>(2), ArrayList<BandStats>(2))
        bt[0] = 0; bt[1] = 0
        for (gr in 0 until ngr) {
            val g = ngr.toLong() * k + gr
            // Block type from attack flags (BlockSwitch.blockTypes).
            val t = if (attack(g)) 2
            else if (attack(g + 1)) (if (prevType == 2) 2 else 1)
            else if (prevType == 2) 3
            else 0
            prevType = t
            bt[gr] = t
            for (ch in 0 until nch) {
                val st = chans[ch]
                for (i in 0 until 576) pcmBuf[i] = at(ch, 576L * g + i) * scale
                st.fb.granule(pcmBuf, st.sb)
                mdct.transform(st.prevSb, st.sb, bt[gr], xr[gr][ch])
                val tmp = st.prevSb; st.prevSb = st.sb; st.sb = tmp
                val s = psy.analyze(st.psy, layouts.forBlock(bt[gr]), xr[gr][ch])
                stats[gr].add(s)
                if (Encoder.dbgFrame == k) {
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
                    xrMs[gr][0][i] = (a + b) * Encoder.FRAC_1_SQRT_2
                    xrMs[gr][1][i] = (a - b) * Encoder.FRAC_1_SQRT_2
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
                val grant = minOf(need, meanGr + Encoder.f64ToI64(factor * resvBits.toDouble()) - if (last) 8 else 0)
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
                    if (Encoder.dbgFrame == k) {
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
            if (!lsf) Encoder.applyScfsi(coded)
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
            if (!lsf) Encoder.applyScfsi(coded)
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

    /** Growable byte buffer for the output of one call. */
    private class ByteSink {
        private var buf = ByteArray(0)
        private var len = 0

        fun add(b: ByteArray) {
            if (len == 0 && buf.isEmpty()) {
                buf = b; len = b.size; return
            }
            if (len + b.size > buf.size) buf = buf.copyOf(maxOf(len + b.size, buf.size * 2))
            System.arraycopy(b, 0, buf, len, b.size)
            len += b.size
        }

        fun toByteArray(): ByteArray = if (len == buf.size) buf else buf.copyOf(len)
    }

    private companion object {
        /** Input samples processed per step, so buffers stay small however much one call passes. */
        const val CHUNK = 1 shl 16
    }
}
