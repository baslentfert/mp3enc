// Command-line front end:
// mp3enc-kt [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3
package mp3enc.cli

import mp3enc.Audio
import mp3enc.ChannelMode
import mp3enc.Config
import mp3enc.Encoder
import mp3enc.Mp3Exception
import mp3enc.RateMode
import mp3enc.Wav
import mp3enc.parseRustF64
import mp3enc.parseRustU32
import java.io.File
import java.io.IOException
import java.math.BigDecimal
import java.math.RoundingMode
import kotlin.system.exitProcess

private const val USAGE =
    "usage: mp3enc-kt [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3"

private class Args(val cfg: Config, val quiet: Boolean, val input: String, val output: String)

private fun parseArgs(argv: Array<String>): Args {
    var cfg = Config()
    var quiet = false
    val files = ArrayList<String>()
    var i = 0
    fun value(name: String): String {
        if (i >= argv.size) throw Mp3Exception("$name needs a value")
        return argv[i++]
    }
    while (i < argv.size) {
        val a = argv[i++]
        when (a) {
            "-b" -> {
                val v = value("-b")
                cfg = cfg.copy(rate = RateMode.Cbr(parseRustU32(v) ?: throw Mp3Exception("bad bitrate '$v'")))
            }
            "-V" -> {
                val v = value("-V")
                cfg = cfg.copy(rate = RateMode.Vbr(parseRustU32(v) ?: throw Mp3Exception("bad VBR quality '$v'")))
            }
            "-m" -> {
                cfg = cfg.copy(
                    channelMode = when (val m = value("-m")) {
                        "j" -> ChannelMode.Joint
                        "s" -> ChannelMode.Stereo
                        "m" -> ChannelMode.Mono
                        else -> throw Mp3Exception("bad mode '$m' (j, s or m)")
                    }
                )
            }
            "--lowpass" -> {
                val v = value("--lowpass")
                cfg = cfg.copy(lowpass = parseRustF64(v) ?: throw Mp3Exception("bad lowpass '$v'"))
            }
            "--resample" -> {
                val v = value("--resample")
                cfg = cfg.copy(outRate = parseRustU32(v) ?: throw Mp3Exception("bad sample rate '$v'"))
            }
            "--no-tag" -> cfg = cfg.copy(writeTag = false)
            "-q" -> quiet = true
            "-h", "--help" -> throw Mp3Exception(USAGE)
            else -> {
                if (a.startsWith('-') && a.length > 1) throw Mp3Exception("unknown option '$a'\n$USAGE")
                files.add(a)
            }
        }
    }
    if (files.size != 2) throw Mp3Exception(USAGE)
    return Args(cfg, quiet, files[0], files[1])
}

/** Rust `{:.N}` formatting: exact decimal value of the double, rounded half to even. */
private fun fmt(x: Double, digits: Int): String {
    if (x.isNaN()) return "NaN"
    if (x.isInfinite()) return if (x > 0) "inf" else "-inf"
    return BigDecimal(x).setScale(digits, RoundingMode.HALF_EVEN).toPlainString()
}

private fun run(argv: Array<String>) {
    val args = parseArgs(argv)
    val start = System.nanoTime()
    val audio: Audio = Wav.readFile(args.input)
    val enc = Encoder.encode(audio, args.cfg)
    try {
        File(args.output).writeBytes(enc.bytes)
    } catch (e: IOException) {
        throw Mp3Exception("cannot write ${args.output}: ${ioMessage(e, args.output)}")
    }
    if (!args.quiet) {
        val secs = audio.length.toDouble() / audio.sampleRate.toDouble()
        val elapsed = (System.nanoTime() - start) / 1e9
        println(
            "${enc.frames} frames, ${fmt(enc.bytes.size.toDouble() * 8.0 / maxOf(secs, 1e-9) / 1000.0, 1)} kbps avg, " +
                "${fmt(secs, 2)} s, ${fmt(secs / maxOf(elapsed, 1e-9), 1)}x realtime"
        )
    }
}

private fun ioMessage(e: IOException, path: String): String {
    val f = File(path)
    return when {
        f.isDirectory -> "Is a directory (os error 21)"
        f.parentFile != null && !f.parentFile.exists() -> "No such file or directory (os error 2)"
        else -> e.message ?: e.toString()
    }
}

public fun main(argv: Array<String>) {
    try {
        run(argv)
    } catch (e: Mp3Exception) {
        System.err.println("mp3enc-kt: ${e.message}")
        exitProcess(1)
    }
}
