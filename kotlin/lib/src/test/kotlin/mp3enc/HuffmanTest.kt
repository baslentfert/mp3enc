package mp3enc

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class HuffmanTest {
    /** Tiny deterministic PRNG (xorshift64*), same sequence as the Rust test. */
    private class Rng(var s: Long) {
        fun next(): Long {
            s = s xor (s ushr 12)
            s = s xor (s shl 25)
            s = s xor (s ushr 27)
            return s * 0x2545F4914F6CDD1DL
        }

        fun below(n: Long): Int = java.lang.Long.remainderUnsigned(next(), n).toInt()
    }

    private class Reader(val data: ByteArray) {
        var pos = 0
        fun bit(): Int {
            val b = ((data[pos / 8].toInt() and 0xFF) ushr (7 - pos % 8)) and 1
            pos++
            return b
        }

        fun bits(n: Int): Int {
            var acc = 0
            repeat(n) { acc = (acc shl 1) or bit() }
            return acc
        }

        /** Brute-force prefix-code decode. */
        fun code(t: Int): Int {
            val h = Tables.huffman[t]
            var v = 0
            var len = 0
            while (true) {
                v = (v shl 1) or bit()
                len++
                for (i in h.codes.indices) if (h.lens[i] == len && h.codes[i] == v) return i
                assertTrue(len < 32, "no codeword")
            }
        }
    }

    private fun decode(data: ByteArray, info: HuffInfo): Pair<IntArray, BooleanArray> {
        val r = Reader(data)
        val ix = IntArray(576)
        val neg = BooleanArray(576)
        fun value(v0: Int, linbits: Int, i: Int) {
            var v = v0
            if (linbits > 0 && v == 15) v += r.bits(linbits)
            ix[i] = v
            neg[i] = v != 0 && r.bit() == 1
        }
        var i = 0
        while (i < 2 * info.bigValues) {
            val t = when {
                i < info.region1Start -> info.tableSelect[0]
                i < info.region2Start -> info.tableSelect[1]
                else -> info.tableSelect[2]
            }
            if (t != 0) {
                val h = Tables.huffman[t]
                val idx = r.code(t)
                value(idx / h.xlen, h.linbits, i)
                value(idx % h.xlen, h.linbits, i + 1)
            }
            i += 2
        }
        i = 2 * info.bigValues
        while (i < info.count1End) {
            val idx = r.code(32 + info.count1Table)
            for (k in 0 until 4) {
                val v = (idx ushr (3 - k)) and 1
                ix[i + k] = v
                neg[i + k] = v != 0 && r.bit() == 1
            }
            i += 4
        }
        assertEquals(info.bits, r.pos)
        return ix to neg
    }

    @Test
    fun countMatchesWrittenBits() {
        val rng = Rng(0x1234_5678_9abc_def1L)
        val bigs = longArrayOf(1, 2, 4, 16, 40, 300, 8192)
        for (iter in 0 until 400) {
            val blockType = iter % 4
            val ix = IntArray(576)
            val neg = BooleanArray(576)
            val nz = rng.below(577)
            val big = bigs[rng.below(7)]
            for (i in 0 until nz) {
                // Decaying magnitude with frequency, occasional large values.
                val lim = if (i < nz / 2) big else 2L
                ix[i] = rng.below(lim)
                neg[i] = rng.below(2) == 1
            }
            val sr = iter % 9
            val info = Huffman.analyze(ix, blockType, Tables.sfbLong[sr], 3 * Tables.sfbShort[sr][3])
            val bw = BitWriter()
            Huffman.write(bw, ix, neg, info)
            assertEquals(info.bits.toLong(), bw.bitLen(), "iter $iter")
            val (dix, dneg) = decode(bw.toByteArray(), info)
            assertContentEquals(ix, dix)
            for (i in 0 until 576) if (ix[i] != 0) assertEquals(neg[i], dneg[i])
        }
    }
}
