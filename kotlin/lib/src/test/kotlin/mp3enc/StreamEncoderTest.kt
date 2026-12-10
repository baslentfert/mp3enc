package mp3enc

import kotlin.random.Random
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue

class StreamEncoderTest {
    private val fs = 44100
    private val n = fs * 3 / 2

    /** Tones with clicks every 0.3 s (short blocks) and a silent stretch. */
    private val sig: Array<FloatArray> = arrayOf(440.0, 1250.0).map { f ->
        FloatArray(n) { i ->
            if (i > fs / 2 && i < fs) 0.0f
            else {
                val click = if (i % (fs * 3 / 10) < 40) 20000.0 else 0.0
                (6000.0 * Math.sin(2.0 * Math.PI * f * i.toDouble() / fs.toDouble()) + click).toFloat()
            }
        }
    }.toTypedArray()

    private fun streamed(channels: Array<FloatArray>, cfg: Config, rng: Random): Pair<ByteArray, Mp3StreamEncoder> {
        val s = Mp3StreamEncoder(fs, channels.size, cfg)
        val sizes = intArrayOf(0, 1, 575, 577, 1152, 4000, 30000)
        var out = ByteArray(0)
        var pos = 0
        while (pos < n) {
            val len = minOf(n - pos, sizes[rng.nextInt(sizes.size)])
            out += s.encode(Array(channels.size) { channels[it].copyOfRange(pos, pos + len) })
            pos += len
        }
        out += s.finish()
        val tag = s.tagFrame()
        if (tag != null) System.arraycopy(tag, 0, out, 0, tag.size)
        return out to s
    }

    /**
     * Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes as
     * one call: resampling, LSF, mono downmix, attacks across piece boundaries, no tag.
     */
    @Test
    fun streamingMatchesWhole() {
        val configs = listOf(
            Config(rate = RateMode.Vbr(2), channelMode = ChannelMode.Joint) to false,
            Config(rate = RateMode.Cbr(128), channelMode = ChannelMode.Joint) to false, // 32 kHz
            Config(rate = RateMode.Cbr(32), channelMode = ChannelMode.Joint) to false, // LSF 16 kHz
            Config(rate = RateMode.Vbr(7), channelMode = ChannelMode.Mono) to false,
            Config(rate = RateMode.Cbr(320), channelMode = ChannelMode.Stereo, writeTag = false) to false,
            Config() to true, // mono input
        )
        for ((i, c) in configs.withIndex()) {
            val (cfg, mono) = c
            val channels = if (mono) arrayOf(sig[0]) else sig
            val whole = Encoder.encode(Audio(fs, channels), cfg)
            for (seed in 0 until 3) {
                val (out, s) = streamed(channels, cfg, Random(31 * i + seed))
                assertEquals(whole.bytes.size, out.size, "$cfg mono=$mono")
                assertContentEquals(whole.bytes, out, "$cfg mono=$mono")
                assertEquals(whole.frames, s.stats.frames)
                assertEquals(whole.bytes.size.toLong(), s.stats.bytes)
                assertEquals(whole.sampleRate, s.sampleRate)
                assertEquals(!cfg.writeTag, s.tagFrame() == null)
            }
        }
    }

    /** Bytes come out while encoding, not only at the end. */
    @Test
    fun streamingEmitsEarly() {
        val s = Mp3StreamEncoder(22050, 1, Config(rate = RateMode.Cbr(64)))
        val second = FloatArray(22050) { (8000.0 * Math.sin(it.toDouble() * 0.1)).toFloat() }
        var early = 0
        repeat(5) { early += s.encode(arrayOf(second)).size }
        assertNull(s.tagFrame())
        val rest = s.finish().size
        assertTrue(early > 4 * 8000 * 4 / 5, "early $early") // ≈ 64 kbps × 5 s, minus what is still held
        assertEquals((early + rest).toLong(), s.stats.bytes)
        assertEquals(s.tagFrame()!!.size, Bitstream.frameBytes(64, 22050, false, true))
    }

    @Test
    fun streamErrorsAndMisuse() {
        assertFailsWith<Mp3Exception> { Mp3StreamEncoder(11025, 1, Config()) }
        assertFailsWith<Mp3Exception> { Mp3StreamEncoder(44100, 3, Config()) }
        assertFailsWith<Mp3Exception> { Mp3StreamEncoder(44100, 2, Config(rate = RateMode.Cbr(100))) }
        assertFailsWith<Mp3Exception> { Mp3StreamEncoder(44100, 2, Config(rate = RateMode.Vbr(10))) }
        val s = Mp3StreamEncoder(44100, 2, Config())
        assertFailsWith<IllegalArgumentException> { s.encode(arrayOf(FloatArray(3))) }
        assertFailsWith<IllegalArgumentException> { s.encode(arrayOf(FloatArray(3), FloatArray(4))) }
        s.finish()
        assertFailsWith<IllegalStateException> { s.encode(arrayOf(FloatArray(3), FloatArray(3))) }
        assertFailsWith<IllegalStateException> { s.finish() }
    }
}
