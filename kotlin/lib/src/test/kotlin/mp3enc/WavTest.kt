package mp3enc

import java.io.ByteArrayOutputStream
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith

class WavTest {
    private fun le16(o: ByteArrayOutputStream, v: Int) {
        o.write(v and 0xFF); o.write((v ushr 8) and 0xFF)
    }

    private fun le32(o: ByteArrayOutputStream, v: Int) {
        le16(o, v); le16(o, v ushr 16)
    }

    private fun wav(tag: Int, ch: Int, bits: Int, payload: ByteArray): ByteArray {
        val o = ByteArrayOutputStream()
        o.write("RIFF\u0000\u0000\u0000\u0000WAVEfmt ".toByteArray(Charsets.ISO_8859_1))
        le32(o, 16)
        le16(o, tag)
        le16(o, ch)
        le32(o, 44100)
        le32(o, 44100 * ch * bits / 8)
        le16(o, ch * bits / 8)
        le16(o, bits)
        o.write("data".toByteArray())
        le32(o, payload.size)
        o.write(payload)
        return o.toByteArray()
    }

    private fun bytes(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }

    @Test
    fun pcm16And24AndFloat() {
        var a = Wav.parse(wav(1, 1, 16, bytes(0x00, 0x80, 0xff, 0x7f)))
        assertContentEquals(floatArrayOf(-32768f, 32767f), a.channels[0])
        a = Wav.parse(wav(1, 1, 24, bytes(0x00, 0x00, 0x80)))
        assertContentEquals(floatArrayOf(-32768f), a.channels[0])
        a = Wav.parse(wav(3, 2, 32, bytes(0, 0, 0, 0x3f, 0, 0, 0x80, 0xbf)))
        assertContentEquals(floatArrayOf(16384f), a.channels[0])
        assertContentEquals(floatArrayOf(-32768f), a.channels[1])
    }

    @Test
    fun unsigned8Bit() {
        val a = Wav.parse(wav(1, 1, 8, bytes(0x00, 0x80, 0xff)))
        assertContentEquals(floatArrayOf(-32768f, 0f, 32512f), a.channels[0])
    }

    @Test
    fun errors() {
        assertEquals("not a RIFF/WAVE file", assertFailsWith<Mp3Exception> { Wav.parse(ByteArray(4)) }.message)
        assertEquals(
            "3 channels not supported (1 or 2 only)",
            assertFailsWith<Mp3Exception> { Wav.parse(wav(1, 3, 16, ByteArray(6))) }.message,
        )
        assertEquals(
            "unsupported WAV format tag 0x2",
            assertFailsWith<Mp3Exception> { Wav.parse(wav(2, 1, 16, ByteArray(2))) }.message,
        )
    }
}
