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
/// Input history is dropped in steps of at least this many samples.
constexpr std::size_t TRIM_STEP = 16384;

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

Resampler::Resampler(std::uint32_t from, std::uint32_t to, double cutoff) {
    constexpr double PI = std::numbers::pi;
    const std::uint32_t g = gcd(from, to);
    up_ = to / g;
    down_ = from / g;
    const double fc = cutoff / static_cast<double>(from);  // normalized to the input rate
    const double norm = bessel_i0(KAISER_BETA);
    kernels_.resize(up_);
    for (std::size_t p = 0; p < up_; ++p) {
        const double frac = static_cast<double>(p) / static_cast<double>(up_);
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
        kernels_[p] = std::move(taps);
    }
}

std::vector<double> Resampler::process(std::span<const double> x) {
    input_.insert(input_.end(), x.begin(), x.end());
    in_count_ += x.size();
    // Output m is complete once its last tap ⌊m·down/up⌋ + HALF is inside the input, i.e. for
    // m·down < (in_count − HALF)·up.
    if (in_count_ <= HALF) return {};
    return produce(((in_count_ - HALF) * up_ - 1) / down_ + 1);
}

std::vector<double> Resampler::finish() { return produce((in_count_ * up_ + down_ - 1) / down_); }

std::vector<double> Resampler::produce(std::size_t end) {
    if (end <= next_) return {};
    std::vector<double> y(end - next_);
    for (std::size_t m = next_; m < end; ++m) {
        const std::size_t pos = m * down_;  // in units of 1/up input samples
        const std::size_t i0 = pos / up_;
        const std::size_t p = pos % up_;
        const auto& k = kernels_[p];
        double acc = 0.0;
        for (std::size_t j = 0; j < k.size(); ++j) {
            const auto idx = static_cast<std::ptrdiff_t>(i0) + static_cast<std::ptrdiff_t>(j) - static_cast<std::ptrdiff_t>(HALF - 1);
            if (idx >= 0 && static_cast<std::size_t>(idx) < in_count_)
                acc += input_[static_cast<std::size_t>(idx) - in_base_] * k[j];
        }
        y[m - next_] = acc;
    }
    next_ = end;
    // Drop input no later output reaches (its first tap is ⌊next·down/up⌋ − HALF + 1).
    const std::size_t first = next_ * down_ / up_;
    if (first >= HALF - 1 && first - (HALF - 1) >= in_base_ + TRIM_STEP) {
        const std::size_t keep = first - (HALF - 1);
        input_.erase(input_.begin(), input_.begin() + static_cast<std::ptrdiff_t>(keep - in_base_));
        in_base_ = keep;
    }
    return y;
}

std::vector<double> resample(std::span<const double> x, std::uint32_t from, std::uint32_t to, double cutoff) {
    Resampler r(from, to, cutoff);
    std::vector<double> y = r.process(x);
    const std::vector<double> tail = r.finish();
    y.insert(y.end(), tail.begin(), tail.end());
    return y;
}

}  // namespace mp3enc
