package mp3enc

/** Fields of the Xing/Info frame and its LAME extension. */
public class TagInfo(
    public val vbr: Boolean,
    /** Audio frames (excluding the tag frame). */
    public val frames: Long,
    /** Whole stream size in bytes. */
    public val bytes: Long,
    public val toc: ByteArray,
    public val quality: Long,
    public val lowpassHz: Double,
    /** CBR kbps, or minimum bitrate for VBR. */
    public val bitrate: Long,
    public val encDelay: Int,
    public val padding: Int,
    public val sampleRate: Int,
    public val musicCrc: Int,
)

/** Xing/Info frame with LAME extension (gapless delay/padding, CRCs), DESIGN §9. */
public object Xing {
    /** Size of tag data written after the side info: "Xing" … quality (120) + LAME ext (36). */
    public const val TAG_BYTES: Int = 120 + 36

    private val crcTable = IntArray(256).also { t ->
        for (i in 0 until 256) {
            var c = i
            repeat(8) { c = if (c and 1 != 0) (c ushr 1) xor 0xA001 else c ushr 1 }
            t[i] = c
        }
    }

    /**
     * CRC-16/ARC (reflected poly 0xA001, init 0) over `data[from until to]`; pass the CRC of the
     * preceding bytes as `init` to continue it.
     */
    public fun crc16Arc(data: ByteArray, from: Int = 0, to: Int = data.size, init: Int = 0): Int {
        var crc = init
        for (i in from until to) crc = (crc ushr 8) xor crcTable[(crc xor (data[i].toInt() and 0xFF)) and 0xFF]
        return crc
    }

    /** TOC from audio frame offsets (from file start) and total size. */
    public fun toc(frameOffsets: List<Int>, total: Int): ByteArray =
        toc(frameOffsets.size, { frameOffsets[it].toLong() }, total.toLong())

    /** TOC from `n` audio frames whose offsets (from file start) `offset` gives, and total size. */
    public fun toc(n: Int, offset: (Int) -> Long, total: Long): ByteArray {
        val t = ByteArray(100)
        if (n == 0) return t
        for (i in 0 until 100) {
            val off = offset(minOf(i.toLong() * n / 100, (n - 1).toLong()).toInt())
            t[i] = minOf(256L * off / total, 255L).toByte()
        }
        return t
    }

    /** Fill the tag into `frame[0 until frameLen]` (which already holds the header and zero side info). */
    public fun writeTag(frame: ByteArray, sideBytes: Int, info: TagInfo) {
        var p = 4 + sideBytes
        fun put(vararg bytes: Int) {
            for (b in bytes) frame[p++] = b.toByte()
        }
        fun putU32(v: Long) = put((v ushr 24).toInt(), (v ushr 16).toInt(), (v ushr 8).toInt(), v.toInt())
        fun putStr(s: String) = s.forEach { put(it.code) }
        putStr(if (info.vbr) "Xing" else "Info")
        putU32(0x0F)
        putU32(info.frames)
        putU32(info.bytes)
        for (b in info.toc) put(b.toInt())
        putU32(info.quality)
        // LAME extension.
        putStr("LAMEKotln")
        put(if (info.vbr) 4 else 1)
        // Rust: `(lowpass / 100).round().min(255.0) as u8` (f64::min ignores NaN, `as u8` saturates).
        put(fmin(roundHalfAway(info.lowpassHz / 100.0), 255.0).toInt().coerceIn(0, 255))
        repeat(8) { put(0) } // replay gain
        put(0) // flags / ATH
        put(minOf(info.bitrate, 255L).toInt())
        val d = ((info.encDelay and 0xFFF) shl 12) or (info.padding and 0xFFF)
        put(d ushr 16, d ushr 8, d)
        val srBits = when {
            info.sampleRate <= 32000 -> 0
            info.sampleRate == 44100 -> 1
            else -> 2
        }
        put(srBits shl 6)
        put(0) // mp3 gain
        put(0, 0) // preset / surround
        putU32(info.bytes)
        put(info.musicCrc ushr 8, info.musicCrc)
        val crcPos = 4 + sideBytes + TAG_BYTES - 2
        val crc = crc16Arc(frame, 0, crcPos)
        frame[crcPos] = (crc ushr 8).toByte()
        frame[crcPos + 1] = crc.toByte()
    }
}
