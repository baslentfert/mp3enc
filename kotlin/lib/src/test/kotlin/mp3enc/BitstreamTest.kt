package mp3enc

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals

class BitstreamTest {
    private fun bytes(vararg v: Int) = ByteArray(v.size) { v[it].toByte() }

    @Test
    fun bitWriter() {
        val bw = BitWriter()
        bw.put(1, 1)
        bw.put(0, 2)
        bw.put(0b10101, 5)
        bw.put(0xABCD, 16)
        bw.put(0xFFFF_FFFF.toInt(), 32)
        bw.put(0b11, 3)
        assertEquals(59L, bw.bitLen())
        assertContentEquals(bytes(0x95, 0xAB, 0xCD, 0xFF, 0xFF, 0xFF, 0xFF, 0x60), bw.toByteArray())
    }

    @Test
    fun headerBits() {
        // 128 kbps, 44.1 kHz, joint stereo, MS.
        assertContentEquals(bytes(0xFF, 0xFB, 0x90, 0x64), Bitstream.header(9, 0, false, Bitstream.MODE_JOINT, 2))
        // LSF: 32 kbps (index 4), 22.05 kHz (table 3 -> field 0), padding, joint stereo, MS.
        assertContentEquals(bytes(0xFF, 0xF3, 0x42, 0x64), Bitstream.header(4, 3, true, Bitstream.MODE_JOINT, 2))
        // 64 kbps at 24 kHz (field 1), mono; 8 kbps at 16 kHz (field 2).
        assertContentEquals(bytes(0xF3, 0x84), Bitstream.header(8, 4, false, Bitstream.MODE_MONO, 0).copyOfRange(1, 3))
        assertEquals(0x18.toByte(), Bitstream.header(1, 5, false, Bitstream.MODE_MONO, 0)[2])
        // MPEG-2.5 (version bits 00): 16 kbps at 8 kHz (table 8 -> field 2), mono, original.
        assertContentEquals(bytes(0xFF, 0xE3, 0x28, 0xC4), Bitstream.header(2, 8, false, Bitstream.MODE_MONO, 0))
    }

    @Test
    fun frameSizes() {
        assertEquals(9, Bitstream.sideInfoBytes(1, true))
        assertEquals(17, Bitstream.sideInfoBytes(2, true))
        assertEquals(17, Bitstream.sideInfoBytes(1, false))
        assertEquals(32, Bitstream.sideInfoBytes(2, false))
        assertEquals(104, Bitstream.frameBytes(32, 22050, false, true))
        assertEquals(480, Bitstream.frameBytes(160, 24000, false, true))
        assertEquals(36, Bitstream.frameBytes(8, 16000, false, true))
        assertEquals(418, Bitstream.frameBytes(128, 44100, true, false))
    }

    @Test
    fun crc16Arc() {
        assertEquals(0xBB3D, Xing.crc16Arc("123456789".toByteArray()))
    }

    @Test
    fun reservoirFillsPreviousSlots() {
        val w = StreamWriter(0)
        w.pushFrame(bytes(0xAA), bytes(1, 2), 4)
        assertEquals(2, w.available())
        w.pushFrame(bytes(0xBB), bytes(3, 4, 5, 6, 7), 4)
        assertContentEquals(bytes(0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7, 0), w.bytes())
        assertEquals(1, w.available())
    }

    @Test
    fun blockTransitions() {
        val a = booleanArrayOf(false, false, true, false, false, false)
        assertContentEquals(intArrayOf(0, 1, 2, 3, 0), BlockSwitch.blockTypes(a, 5))
        val b = booleanArrayOf(false, true, false, true, false, false)
        assertContentEquals(intArrayOf(1, 2, 2, 2, 3), BlockSwitch.blockTypes(b, 5))
    }

    @Test
    fun powiMatchesBinaryExponentiation() {
        assertEquals(9.0, powi(3.0, 2))
        assertEquals(81.0, powi(3.0, 4))
        assertEquals(0.25, powi(2.0, -2))
        val x = 1.1
        assertEquals((x * x) * (x * x), powi(x, 4))
    }

    @Test
    fun rustRounding() {
        assertEquals(3.0, roundHalfAway(2.5))
        assertEquals(-3.0, roundHalfAway(-2.5))
        assertEquals(0.0, roundHalfAway(0.49999999999999994))
        assertEquals(2.0, roundHalfAway(1.5))
    }
}
