package mp3enc

/* Bit writer, frame header, side information and main data (DESIGN §8). */

public object Bitstream {
    public val BITRATES: IntArray = intArrayOf(0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320)

    /** Header version bits by `srIndex / 3`: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5. */
    private val VERSION_BITS = intArrayOf(3, 2, 0)

    /** MPEG-2 LSF (16 / 22.05 / 24 kHz) and MPEG-2.5 (8 / 11.025 / 12 kHz) bitrates. */
    public val BITRATES_LSF: IntArray = intArrayOf(0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160)

    /** Bitrate table of the MPEG version. */
    public fun bitrates(lsf: Boolean): IntArray = if (lsf) BITRATES_LSF else BITRATES

    /** Header channel-mode field values. */
    public const val MODE_STEREO: Int = 0
    public const val MODE_JOINT: Int = 1
    public const val MODE_MONO: Int = 3

    public fun sideInfoBytes(nch: Int, lsf: Boolean): Int = when {
        !lsf && nch == 1 -> 17
        !lsf -> 32
        nch == 1 -> 9
        else -> 17
    }

    /** Frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or 72000·kbps/fs (LSF, 576). */
    public fun frameBytes(kbps: Int, fs: Int, padding: Boolean, lsf: Boolean): Int {
        val k = if (lsf) 72_000L else 144_000L
        return (k * kbps / fs).toInt() + if (padding) 1 else 0
    }

    /**
     * `srIndex` is the table index from [sampleRateIndex] (0..2 MPEG-1, 3..5 MPEG-2 LSF,
     * 6..8 MPEG-2.5).
     */
    public fun header(bitrateIndex: Int, srIndex: Int, padding: Boolean, mode: Int, modeExt: Int): ByteArray {
        val bw = BitWriter()
        bw.put(0x7FF, 11) // sync
        // Version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
        bw.put(VERSION_BITS[srIndex / 3], 2)
        bw.put(1, 2) // layer III
        bw.put(1, 1) // no CRC
        bw.put(bitrateIndex, 4)
        bw.put(srIndex % 3, 2)
        bw.put(if (padding) 1 else 0, 1)
        bw.put(0, 1) // private
        bw.put(mode, 2)
        bw.put(modeExt, 2)
        bw.put(0, 1) // copyright
        bw.put(1, 1) // original
        bw.put(0, 2) // emphasis
        return bw.toByteArray()
    }

    private fun b(v: Boolean) = if (v) 1 else 0

    /** Side information for one frame; `gr[g][ch]` (2 granules MPEG-1, 1 granule LSF). */
    public fun sideInfo(mainDataBegin: Int, gr: List<List<Coded>>): ByteArray {
        val nch = gr[0].size
        val lsf = gr.size == 1
        val bw = BitWriter()
        if (lsf) {
            bw.put(mainDataBegin, 8)
            bw.put(0, if (nch == 1) 1 else 2)
        } else {
            bw.put(mainDataBegin, 9)
            bw.put(0, if (nch == 1) 5 else 3)
            for (c in gr[1]) for (s in c.scfsi) bw.put(b(s), 1)
        }
        for (granule in gr) {
            for (c in granule) {
                val h = c.huff
                bw.put(c.part2_3Length(), 12)
                bw.put(h.bigValues, 9)
                bw.put(c.params.gg, 8)
                bw.put(c.scalefacCompress, if (lsf) 9 else 4)
                if (c.blockType != 0) {
                    bw.put(1, 1)
                    bw.put(c.blockType, 2)
                    bw.put(0, 1) // mixed_block_flag
                    bw.put(h.tableSelect[0], 5)
                    bw.put(h.tableSelect[1], 5)
                    bw.put(0, 9) // subblock_gain[3]
                } else {
                    bw.put(0, 1)
                    for (t in h.tableSelect) bw.put(t, 5)
                    bw.put(h.region0Count, 4)
                    bw.put(h.region1Count, 3)
                }
                if (!lsf) bw.put(b(c.params.preflag), 1) // LSF: implied by scalefac_compress >= 500
                bw.put(b(c.params.scalefacScale), 1)
                bw.put(h.count1Table, 1)
            }
        }
        val out = bw.toByteArray()
        check(out.size == sideInfoBytes(nch, lsf))
        return out
    }

    /** LSF scalefactors: slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2). */
    private fun writeScalefactorsLsf(bw: BitWriter, c: Coded) {
        val d = Quantize.lsfSlen(c.scalefacCompress, c.blockType == 2)
        var slot = 0
        for (i in 0 until 4) {
            for (k in 0 until d.nr[i]) {
                bw.put(c.params.sf[slot], d.slen[i])
                slot++
            }
        }
    }

    /** Scalefactors (part2) of one granule/channel. `scfsi` is all-false for granule 0. */
    private fun writeScalefactors(bw: BitWriter, c: Coded, scfsi: BooleanArray) {
        val s1 = Quantize.SLEN1[c.scalefacCompress]
        val s2 = Quantize.SLEN2[c.scalefacCompress]
        val sf = c.params.sf
        if (c.blockType == 2) {
            for (slot in 0 until 36) bw.put(sf[slot], if (slot < 18) s1 else s2)
        } else {
            for (g in 0 until 4) {
                if (scfsi[g]) continue
                for (i in Quantize.SCFSI_START[g] until Quantize.SCFSI_END[g]) bw.put(sf[i], if (g < 2) s1 else s2)
            }
        }
    }

    private val NO_SCFSI = BooleanArray(4)

    /** Main data of one frame (part2 + part3 for each granule and channel), byte-padded. */
    public fun mainData(gr: List<List<Coded>>): ByteArray {
        val lsf = gr.size == 1
        val bw = BitWriter()
        for ((g, granule) in gr.withIndex()) {
            for (c in granule) {
                val start = bw.bitLen()
                if (lsf) {
                    writeScalefactorsLsf(bw, c)
                } else {
                    writeScalefactors(bw, c, if (g == 1) c.scfsi else NO_SCFSI)
                }
                check(bw.bitLen() - start == c.part2Bits.toLong())
                Huffman.write(bw, c.ix, c.neg, c.huff)
                check(bw.bitLen() - start == c.part2_3Length().toLong())
            }
        }
        return bw.toByteArray()
    }
}

/** MSB-first bit writer. */
public class BitWriter {
    private var buf = ByteArray(256)
    private var len = 0
    private var acc = 0L
    private var n = 0

    /** Append the low `bits` bits of `value` (bits ≤ 32). */
    public fun put(value: Int, bits: Int) {
        if (bits == 0) return
        val mask = if (bits == 64) -1L else (1L shl bits) - 1
        acc = (acc shl bits) or (value.toLong() and mask)
        n += bits
        while (n >= 8) {
            n -= 8
            if (len == buf.size) buf = buf.copyOf(buf.size * 2)
            buf[len++] = (acc ushr n).toByte()
        }
    }

    public fun bitLen(): Long = len.toLong() * 8 + n

    /** Bytes written so far, the last one zero-padded. */
    public fun toByteArray(): ByteArray {
        if (n > 0) put(0, 8 - n)
        return buf.copyOf(len)
    }
}
