package mp3enc

import java.io.File
import java.io.IOException
import java.nio.file.AccessDeniedException
import java.nio.file.Files
import java.nio.file.NoSuchFileException

/** Encoder error with a user-facing message (the CLI prints it as `mp3enc-kt: <message>`). */
public class Mp3Exception(message: String) : Exception(message)

/** PCM audio: one FloatArray per channel (all the same length), scaled to ±32768 (int16 units). */
public class Audio(public val sampleRate: Int, public val channels: Array<FloatArray>) {
    public val length: Int get() = if (channels.isEmpty()) 0 else channels[0].size
    public fun isEmpty(): Boolean = length == 0
}

/** WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE. */
public object Wav {
    private class Fmt(val float: Boolean, val channels: Int, val sampleRate: Int, val bits: Int, val blockAlign: Int)

    private fun u16le(b: ByteArray, p: Int): Int = (b[p].toInt() and 0xFF) or ((b[p + 1].toInt() and 0xFF) shl 8)
    private fun u32le(b: ByteArray, p: Int): Long =
        (u16le(b, p).toLong()) or (u16le(b, p + 2).toLong() shl 16)

    /** io::Error-like description, as the Rust CLI prints it. */
    internal fun ioMessage(e: IOException): String = when (e) {
        is NoSuchFileException -> "No such file or directory (os error 2)"
        is AccessDeniedException -> "Permission denied (os error 13)"
        else -> e.message ?: e.toString()
    }

    public fun readFile(path: String): Audio {
        val data = try {
            val f = File(path)
            if (f.isDirectory) throw Mp3Exception("cannot read $path: Is a directory (os error 21)")
            Files.readAllBytes(f.toPath())
        } catch (e: IOException) {
            throw Mp3Exception("cannot read $path: ${ioMessage(e)}")
        }
        return parse(data)
    }

    private fun parseFmt(c: ByteArray, off: Int, len: Int): Fmt {
        if (len < 16) throw Mp3Exception("fmt chunk too short")
        var tag = u16le(c, off)
        if (tag == 0xFFFE) {
            if (len < 26) throw Mp3Exception("WAVE_FORMAT_EXTENSIBLE fmt chunk too short")
            tag = u16le(c, off + 24) // first two bytes of the SubFormat GUID
        }
        val float = when (tag) {
            1 -> false
            3 -> true
            else -> throw Mp3Exception("unsupported WAV format tag 0x${Integer.toHexString(tag)}")
        }
        val fmt = Fmt(
            float = float,
            channels = u16le(c, off + 2),
            sampleRate = u32le(c, off + 4).toInt(),
            blockAlign = u16le(c, off + 12),
            bits = u16le(c, off + 14),
        )
        if (fmt.channels == 0 || fmt.channels > 2) {
            throw Mp3Exception("${fmt.channels} channels not supported (1 or 2 only)")
        }
        val ok = if (float) fmt.bits == 32 || fmt.bits == 64 else fmt.bits in intArrayOf(8, 16, 24, 32)
        if (!ok) throw Mp3Exception("unsupported sample size ${fmt.bits} bits")
        if (fmt.blockAlign < fmt.channels * fmt.bits / 8) throw Mp3Exception("invalid block align")
        return fmt
    }

    public fun parse(data: ByteArray): Audio {
        if (data.size < 12 || String(data, 0, 4, Charsets.ISO_8859_1) != "RIFF" ||
            String(data, 8, 4, Charsets.ISO_8859_1) != "WAVE"
        ) {
            throw Mp3Exception("not a RIFF/WAVE file")
        }
        var pos = 12L
        var fmt: Fmt? = null
        var bodyStart = -1
        var bodyEnd = -1
        while (pos + 8 <= data.size) {
            val p = pos.toInt()
            val id = String(data, p, 4, Charsets.ISO_8859_1)
            val size = u32le(data, p + 4)
            val start = pos + 8
            val end = minOf(start + size, data.size.toLong()).toInt()
            when (id) {
                "fmt " -> fmt = parseFmt(data, start.toInt(), end - start.toInt())
                "data" -> {
                    bodyStart = start.toInt(); bodyEnd = end
                }
            }
            pos = start + size + (size and 1L)
        }
        if (fmt == null) throw Mp3Exception("missing fmt chunk")
        if (bodyStart < 0) throw Mp3Exception("missing data chunk")

        val bytes = fmt.blockAlign / fmt.channels // container size per sample
        val frames = (bodyEnd - bodyStart) / fmt.blockAlign
        val channels = Array(fmt.channels) { FloatArray(frames) }
        for (f in 0 until frames) {
            for (ch in 0 until fmt.channels) {
                val p = bodyStart + f * fmt.blockAlign + ch * bytes
                val v: Float = if (fmt.float && fmt.bits == 32) {
                    Float.fromBits(u32le(data, p).toInt()) * 32768.0f
                } else if (fmt.float) {
                    val lo = u32le(data, p)
                    val hi = u32le(data, p + 4)
                    (Double.fromBits(lo or (hi shl 32)) * 32768.0).toFloat()
                } else if (fmt.bits == 8) {
                    ((data[p].toInt() and 0xFF).toFloat() - 128.0f) * 256.0f
                } else {
                    // Signed little-endian integer, left-justified in its container.
                    var acc = 0L
                    for (i in 0 until bytes) acc = acc or ((data[p + i].toLong() and 0xFF) shl (8 * i))
                    val shift = 64 - 8 * bytes
                    val s = (acc shl shift) shr shift
                    s.toFloat() / (1L shl (8 * bytes - 16)).toFloat()
                }
                channels[ch][f] = v
            }
        }
        return Audio(fmt.sampleRate, channels)
    }
}
