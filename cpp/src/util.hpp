// Small helpers that reproduce Rust semantics exactly where C++ differs.
#pragma once

#include <cmath>
#include <concepts>
#include <cstddef>
#include <limits>

namespace mp3enc {

/// Rust `x as I` for a float: truncation toward zero, saturating at the integer range, NaN → 0
/// (a plain static_cast is undefined behaviour out of range).
template <std::integral I>
constexpr I as_int(double x) {
    if (std::isnan(x)) return 0;
    if (x <= static_cast<double>(std::numeric_limits<I>::min())) return std::numeric_limits<I>::min();
    if (x >= static_cast<double>(std::numeric_limits<I>::max())) return std::numeric_limits<I>::max();
    return static_cast<I>(x);
}

/// Rust `f64 as f32`: round to nearest even, ±inf beyond the float range (a plain cast is UB there).
inline float to_f32(double d) {
    constexpr double limit = 0x1.ffffffp127;  // midpoint between FLT_MAX and 2^128
    if (d >= limit) return std::numeric_limits<float>::infinity();
    if (d <= -limit) return -std::numeric_limits<float>::infinity();
    return static_cast<float>(d);
}

/// Rust `f64::min` / `f64::max` (IEEE minNum / maxNum: a NaN operand is ignored).
inline double fmin(double a, double b) { return std::fmin(a, b); }
inline double fmax(double a, double b) { return std::fmax(a, b); }

/// Rust `f64::powi`: binary exponentiation exactly as compiler-rt's __powidf2 (and LLVM's
/// expansion of constant exponents), not std::pow.
constexpr double powi(double a, int n) {
    const bool recip = n < 0;
    double r = 1.0;
    for (;;) {
        if ((n & 1) != 0) r *= a;
        n /= 2;
        if (n == 0) break;
        a *= a;
    }
    return recip ? 1.0 / r : r;
}

/// Rust `f64::clamp` (NaN stays NaN).
inline double clampf(double x, double lo, double hi) {
    if (x < lo) x = lo;
    if (x > hi) x = hi;
    return x;
}

}  // namespace mp3enc
