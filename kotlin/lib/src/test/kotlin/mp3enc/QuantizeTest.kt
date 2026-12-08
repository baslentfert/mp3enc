package mp3enc

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class QuantizeTest {
    /**
     * Every LSF scalefac_compress value decodes into slens within the table limits, and
     * re-encoding scalefactors that use exactly those slens yields the same (or a cheaper) code.
     */
    @Test
    fun lsfScalefacCompressRoundTrip() {
        for (short in listOf(false, true)) {
            for (c in 0 until 512) {
                val d = Quantize.lsfSlen(c, short)
                assertEquals(if (short) 36 else 21, d.nr.sum())
                assertEquals(c >= 500, d.preflag)
                if (d.preflag && short) continue
                // Scalefactors at the maximum of each partition (canonical form: pretab added back).
                val sf = IntArray(39)
                var slot = 0
                for (i in 0 until 4) {
                    repeat(d.nr[i]) {
                        sf[slot] = (1 shl d.slen[i]) - 1
                        if (d.preflag) sf[slot] += PRETAB[minOf(slot, 20)]
                        slot++
                    }
                }
                val want = (0 until 4).sumOf { d.nr[it] * d.slen[it] }
                val r = Quantize.lsfScalefactorCompress(sf, short)
                assertTrue(r.bits <= want, "c=$c short=$short: ${r.bits} > $want")
                val d2 = Quantize.lsfSlen(r.compress, short)
                assertEquals(r.preflag, d2.preflag)
                assertEquals(r.bits, (0 until 4).sumOf { d2.nr[it] * d2.slen[it] })
                // The chosen code holds every scalefactor.
                slot = 0
                for (i in 0 until 4) {
                    repeat(d2.nr[i]) {
                        val v = sf[slot] - if (r.preflag) PRETAB[slot] else 0
                        assertTrue(v >= 0 && v < (1 shl d2.slen[i]), "c=$c -> ${r.compress} slot $slot")
                        slot++
                    }
                }
                if (want == r.bits && c < 400) {
                    // Table 0 codes are unique for their slens.
                    assertTrue(r.compress == c || r.compress >= 400, "c=$c -> ${r.compress}")
                }
            }
        }
    }

    @Test
    fun lsfLimitsMatchMpeg1() {
        // Table 0 holds every scalefactor within the MPEG-1 limits (sfb 0..10 <= 15, 11..20 <= 7).
        var sf = IntArray(39)
        for (b in 0 until 21) sf[b] = if (b < 11) 15 else 7
        assertEquals(Quantize.LsfCompress(399, 6 * 4 + 5 * 4 + 5 * 3 + 5 * 3, false), Quantize.lsfScalefactorCompress(sf, false))
        sf = IntArray(39)
        for (slot in 0 until 36) sf[slot] = if (slot < 18) 15 else 7
        assertEquals(399, Quantize.lsfScalefactorCompress(sf, true).compress)
        // Pretab pattern alone: preflag via table 2 costs nothing.
        sf = IntArray(39)
        for (b in 11 until 21) sf[b] = PRETAB[b]
        assertEquals(Quantize.LsfCompress(500, 0, true), Quantize.lsfScalefactorCompress(sf, false))
    }

    /** MPEG-1: for every scalefac_compress, scalefactors at its slen limits pick a code at least as cheap that holds them. */
    @Test
    fun mpeg1ScalefacCompressRoundTrip() {
        val none = BooleanArray(4)
        for (short in listOf(false, true)) {
            for (c in 0 until 16) {
                val s1 = Quantize.SLEN1[c]
                val s2 = Quantize.SLEN2[c]
                val sf = IntArray(39)
                val n1 = if (short) 18 else 11
                val n2 = if (short) 18 else 10
                for (i in 0 until n1) sf[i] = (1 shl s1) - 1
                for (i in n1 until n1 + n2) sf[i] = (1 shl s2) - 1
                val r = Quantize.scalefactorCompress(sf, short, none)
                val c2 = (r ushr 32).toInt()
                val bits = r.toInt()
                assertTrue(bits <= n1 * s1 + n2 * s2, "c=$c")
                assertEquals(n1 * Quantize.SLEN1[c2] + n2 * Quantize.SLEN2[c2], bits)
                assertTrue(Quantize.SLEN1[c2] >= s1 && Quantize.SLEN2[c2] >= s2, "c=$c -> $c2")
            }
        }
        // scfsi: groups transmitted only once leave the slen of the remaining ones.
        val sf = IntArray(39)
        for (i in 0 until 11) sf[i] = 15
        val r = Quantize.scalefactorCompress(sf, false, booleanArrayOf(true, true, false, false))
        assertEquals(0L, r and 0xFFFFFFFFL)
    }
}
