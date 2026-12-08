#include "resample.hpp"

#include <cmath>
#include <cstddef>
#include <numbers>

#include "util.hpp"

namespace mp3enc {

namespace {

/// Taps on each side of the centre (input samples).
constexpr std::size_t HALF = 32;
constexpr double KAISER_BETA = 8.0;

std::uint32_t gcd(std::uint32_t a, std::uint32_t b) { return b == 0 ? a : gcd(b, a % b); }

/// Modified Bessel function of the first kind, order 0 (series).
double bessel_i0(double x) {
    double sum = 1.0;
    double term = 1.0;
    double k = 1.0;
    while (term > 1e-12 * sum) {
        term *= powi(x / (2.0 * k), 2);
        sum += term;
        k += 1.0;
    }
    return sum;
}

}  // namespace

std::vector<double> resample(std::span<const double> x, std::uint32_t from, std::uint32_t to, double cutoff) {
    constexpr double PI = std::numbers::pi;
    const std::uint32_t g = gcd(from, to);
    const std::size_t up = to / g;
    const std::size_t down = from / g;
    const double fc = cutoff / static_cast<double>(from);  // normalized to the input rate
    const double norm = bessel_i0(KAISER_BETA);
    // Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
    std::vector<std::vector<double>> kernels(up);
    for (std::size_t p = 0; p < up; ++p) {
        const double frac = static_cast<double>(p) / static_cast<double>(up);
        std::vector<double> taps(2 * HALF);
        for (std::size_t j = 0; j < 2 * HALF; ++j) {
            const double d = static_cast<double>(j) - (static_cast<double>(HALF) - 1.0) - frac;  // distance to the output instant
            double sinc = std::abs(d) < 1e-12 ? 1.0 : std::sin(2.0 * PI * fc * d) / (PI * d);
            sinc = std::abs(d) < 1e-12 ? 2.0 * fc : sinc;
            const double r = d / static_cast<double>(HALF);
            const double w = std::abs(r) >= 1.0 ? 0.0 : bessel_i0(KAISER_BETA * std::sqrt(1.0 - r * r)) / norm;
            taps[j] = sinc * w;
        }
        // Unity DC gain per phase.
        double s = -0.0;  // Rust f64 Sum starts at −0.0
        for (const double t : taps) s += t;
        for (double& t : taps) t /= s;
        kernels[p] = std::move(taps);
    }
    const std::size_t n_out = (x.size() * up + down - 1) / down;
    std::vector<double> y(n_out);
    for (std::size_t m = 0; m < n_out; ++m) {
        const std::size_t pos = m * down;  // in units of 1/up input samples
        const std::size_t i0 = pos / up;
        const std::size_t p = pos % up;
        const auto& k = kernels[p];
        double acc = 0.0;
        for (std::size_t j = 0; j < k.size(); ++j) {
            const auto idx = static_cast<std::ptrdiff_t>(i0) + static_cast<std::ptrdiff_t>(j) - static_cast<std::ptrdiff_t>(HALF - 1);
            if (idx >= 0 && static_cast<std::size_t>(idx) < x.size()) acc += x[static_cast<std::size_t>(idx)] * k[j];
        }
        y[m] = acc;
    }
    return y;
}

}  // namespace mp3enc
