package mp3enc

/**
 * Transcendental functions used by the encoder, in one place so the implementation can be
 * matched to the Rust reference (which calls the platform libm).
 *
 * `StrictMath` (fdlibm) gives the same results on every JVM and JIT tier; `Math` may use
 * intrinsics. Neither is bit-identical to macOS libm: on the inputs of a real encode
 * (music_stereo -b 96) StrictMath differs in the last ulp for ln 0.5 %, exp 9 %, log10 11 %,
 * pow 10 %, sin 4 %, cos 5 %, atan 3 % and log2 (= ln x / ln 2, Java has no log2) 29 % of the
 * distinct arguments. These differences only move continuous quantities by ~1e-16 relative and
 * have not changed one output byte in any parity test against the Rust encoder.
 */
public object LibM {
    @JvmStatic public fun ln(x: Double): Double = StrictMath.log(x)
    @JvmStatic public fun exp(x: Double): Double = StrictMath.exp(x)
    @JvmStatic public fun log10(x: Double): Double = StrictMath.log10(x)
    @JvmStatic public fun log2(x: Double): Double = StrictMath.log(x) / StrictMath.log(2.0)
    @JvmStatic public fun pow(x: Double, y: Double): Double = StrictMath.pow(x, y)
    @JvmStatic public fun sin(x: Double): Double = StrictMath.sin(x)
    @JvmStatic public fun cos(x: Double): Double = StrictMath.cos(x)
    @JvmStatic public fun atan(x: Double): Double = StrictMath.atan(x)
}
