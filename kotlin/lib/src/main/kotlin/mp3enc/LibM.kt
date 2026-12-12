package mp3enc

/**
 * Transcendental functions used by the encoder, in one place so the implementation can be
 * matched to the Rust reference (which calls the platform libm).
 *
 * Neither `StrictMath` (fdlibm) nor `Math` is bit-identical to macOS libm: on the inputs of a real
 * encode StrictMath differs in the last ulp for 0.5–30 % of the distinct arguments, which flips
 * quantizer decisions often enough to change output bytes. These functions are therefore
 * evaluated correctly rounded ([XMath], a port of `go/mp3/xmath*.go`: table-driven double-double
 * fast path with a rounding test, ~2^-100 fallback), which is what the platform libm returns for
 * 99.8–99.98 % of arguments, and bit-identical to the Go port's run-time functions. log2 of an
 * exact power of two is exact. pow is correctly rounded for x ≥ 0 (other x: StrictMath).
 */
public object LibM {
    @JvmStatic public fun ln(x: Double): Double = XMath.log(x)
    @JvmStatic public fun exp(x: Double): Double = XMath.exp(x)
    @JvmStatic public fun log10(x: Double): Double = XMath.log10(x)
    @JvmStatic public fun log2(x: Double): Double = XMath.log2(x)
    @JvmStatic public fun pow(x: Double, y: Double): Double = XMath.pow(x, y)
    @JvmStatic public fun sin(x: Double): Double = XMath.sin(x)
    @JvmStatic public fun cos(x: Double): Double = XMath.cos(x)
    @JvmStatic public fun atan(x: Double): Double = XMath.atan(x)
}
