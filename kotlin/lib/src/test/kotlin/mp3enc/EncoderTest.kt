package mp3enc

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue

class EncoderTest {
    private data class Walk(val id: Int, val srField: Int, val frames: Int)

    /** Walk the frames of a stream: (ID bit, sample-rate field, frame count). */
    private fun walk(bytes: ByteArray): Walk {
        var i = 0
        var n = 0
        var id = 0
        var srf = 0
        while (i < bytes.size) {
            assertEquals(0xFF to 0xE0, (bytes[i].toInt() and 0xFF) to (bytes[i + 1].toInt() and 0xE0), "sync at $i")
            val version = ((bytes[i + 1].toInt() and 0xFF) ushr 3) and 3 // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
            id = version and 1
            val lsf = id == 0
            val b2 = bytes[i + 2].toInt() and 0xFF
            val bi = b2 ushr 4
            srf = (b2 ushr 2) and 3
            val pad = (b2 ushr 1) and 1
            val table = when (version) {
                3 -> 0
                2 -> 1
                0 -> 2
                else -> throw AssertionError("reserved version at $i")
            }
            val fs = arrayOf(
                intArrayOf(44100, 48000, 32000), intArrayOf(22050, 24000, 16000), intArrayOf(11025, 12000, 8000),
            )[table][srf]
            i += Bitstream.frameBytes(Bitstream.bitrates(lsf)[bi], fs, pad == 1, lsf)
            n++
        }
        assertEquals(bytes.size, i)
        return Walk(id, srf, n)
    }

    private fun tone(fs: Int, secs: Double): Audio {
        val n = (fs.toDouble() * secs).toInt()
        fun ch(f: Double) = FloatArray(n) { i -> (8000.0 * Math.sin(2.0 * Math.PI * f * i.toDouble() / fs.toDouble())).toFloat() }
        return Audio(fs, arrayOf(ch(440.0), ch(1250.0)))
    }

    private fun tag(e: Encoded, side: Int) = String(e.bytes, 4 + side, 4, Charsets.ISO_8859_1)

    @Test
    fun clampsNonFiniteSamples() {
        // Non-finite and absurdly loud samples encode exactly like their sanitized values.
        val lim = Encoder.SAMPLE_LIMIT
        val bad = listOf(
            Triple(1000, Float.POSITIVE_INFINITY, lim), Triple(5000, Float.NEGATIVE_INFINITY, -lim),
            Triple(9000, Float.NaN, 0.0f), Triple(13000, 1e30f, lim), Triple(17000, -3e6f, -lim),
        )
        for (rate in listOf(RateMode.Vbr(2), RateMode.Cbr(64), RateMode.Cbr(320))) {
            val dirty = tone(44100, 0.5)
            val clean = tone(44100, 0.5)
            for ((at, raw, want) in bad) {
                dirty.channels[at % 2][at] = raw
                clean.channels[at % 2][at] = want
            }
            val got = Encoder.encode(dirty, Config(rate = rate))
            val want = Encoder.encode(clean, Config(rate = rate))
            assertTrue(got.bytes.contentEquals(want.bytes), "$rate")
            assertTrue(dirty.channels[0][1000].isInfinite(), "input was modified")
        }
    }

    @Test
    fun lsfStreams() {
        for ((fs, field) in listOf(22050 to 0, 24000 to 1, 16000 to 2)) {
            for (rate in listOf(RateMode.Cbr(32), RateMode.Cbr(160), RateMode.Cbr(8), RateMode.Vbr(4))) {
                val e = Encoder.encode(tone(fs, 1.0), Config(rate = rate, outRate = fs.toLong()))
                assertEquals(fs, e.sampleRate)
                val w = walk(e.bytes)
                assertEquals(0 to field, w.id to w.srField)
                assertEquals(e.frames + 1, w.frames) // + tag frame
                assertEquals((fs + Encoder.TOTAL_LAG + 575) / 576, e.frames)
                assertEquals(if (rate is RateMode.Cbr) "Info" else "Xing", tag(e, 17))
            }
        }
    }

    /** MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples. */
    @Test
    fun mpeg25Streams() {
        for ((fs, field) in listOf(11025 to 0, 12000 to 1, 8000 to 2)) {
            for (rate in listOf(RateMode.Cbr(8), RateMode.Cbr(16), RateMode.Cbr(64), RateMode.Vbr(4))) {
                for (audio in listOf(tone(fs, 1.0), Audio(fs, arrayOf(tone(fs, 1.0).channels[0])))) {
                    val e = Encoder.encode(audio, Config(rate = rate))
                    assertEquals(fs, e.sampleRate)
                    assertEquals(0, ((e.bytes[1].toInt() and 0xFF) ushr 3) and 3, "version bits")
                    val w = walk(e.bytes)
                    assertEquals(field, w.srField)
                    assertEquals((fs + 1057 + 575) / 576 + 1, w.frames) // + tag frame
                }
            }
        }
        // Downsampling to an MPEG-2.5 rate on request.
        val e = Encoder.encode(tone(44100, 0.5), Config(rate = RateMode.Cbr(16), outRate = 8000))
        assertEquals(8000 to 2, e.sampleRate to walk(e.bytes).srField)
    }

    @Test
    fun mpeg1Streams() {
        // 44.1 kHz at 192 kbps and VBR V0, 32 kHz at 128 kbps (resampled), 48 kHz input at 320.
        for ((fs, rate, want) in listOf(
            Triple(44100, RateMode.Cbr(192) as RateMode, 44100 to 0),
            Triple(44100, RateMode.Vbr(0), 44100 to 0),
            Triple(44100, RateMode.Cbr(128), 32000 to 2),
            Triple(48000, RateMode.Cbr(320), 48000 to 1),
        )) {
            val e = Encoder.encode(tone(fs, 1.0), Config(rate = rate))
            assertEquals(want.first, e.sampleRate)
            val w = walk(e.bytes)
            assertEquals(1 to want.second, w.id to w.srField)
            assertEquals(e.frames + 1, w.frames)
            assertEquals((want.first + Encoder.TOTAL_LAG + 1151) / 1152, e.frames)
            assertEquals(if (rate is RateMode.Cbr) "Info" else "Xing", tag(e, 32))
        }
    }

    @Test
    fun forcedLsfResampling() {
        val a = tone(44100, 0.5)
        var e = Encoder.encode(a, Config(rate = RateMode.Cbr(40), outRate = 24000))
        assertEquals(24000 to 0, e.sampleRate to walk(e.bytes).id)
        // 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
        assertFailsWith<Mp3Exception> { Encoder.encode(a, Config(rate = RateMode.Cbr(320), outRate = 22050)) }
        e = Encoder.encode(a, Config(rate = RateMode.Cbr(8)))
        assertEquals(0, walk(e.bytes).id)
        // Defaults (DESIGN §12): 32 kbps stereo → 16 kHz, V7 → 24 kHz, 22.05 kHz input at 64 kbps stays.
        e = Encoder.encode(a, Config(rate = RateMode.Cbr(32)))
        assertEquals(16000 to 5500.0, e.sampleRate to e.lowpass)
        e = Encoder.encode(a, Config(rate = RateMode.Vbr(7)))
        assertEquals(24000 to 11000.0, e.sampleRate to e.lowpass)
        e = Encoder.encode(tone(22050, 0.5), Config(rate = RateMode.Cbr(64)))
        assertEquals(22050 to 9000.0, e.sampleRate to e.lowpass)
        // MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate.
        e = Encoder.encode(a, Config(rate = RateMode.Cbr(128)))
        assertEquals(32000 to 1, e.sampleRate to walk(e.bytes).id)
        e = Encoder.encode(a, Config(rate = RateMode.Cbr(192)))
        assertEquals(44100 to 1, e.sampleRate to walk(e.bytes).id)
    }

    @Test
    fun resamplerKeepsAPassbandToneInPlace() {
        val from = 44100
        val to = 32000
        val f = 1000.0
        val x = DoubleArray(44100) { Math.sin(2.0 * Math.PI * f * it.toDouble() / from.toDouble()) }
        val y = Resample.resample(x, from, to, 15000.0)
        assertEquals(32000, y.size)
        for (m in 1000 until 31000) {
            val want = Math.sin(2.0 * Math.PI * f * m.toDouble() / to.toDouble())
            assertTrue(Math.abs(y[m] - want) < 1e-3, "m=$m got ${y[m]} want $want")
        }
    }
}
