#include "mdct.hpp"

#include <algorithm>
#include <cmath>
#include <numbers>

namespace mp3enc {

namespace {

constexpr double PI = std::numbers::pi;
constexpr std::array<double, 8> ALIAS_C{-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037};

/// Cosine-tapered lowpass gain for a line at frequency `f`.
double lowpass_gain(double f, double cutoff) {
    const double t0 = 0.94 * cutoff;
    if (f >= cutoff) return 0.0;
    if (f >= t0) return 0.5 * (1.0 + std::cos(PI * (f - t0) / (cutoff - t0)));
    return 1.0;
}

double long_win(std::size_t n) { return std::sin(PI / 36.0 * (static_cast<double>(n) + 0.5)); }
double short_win(std::size_t n) { return std::sin(PI / 12.0 * (static_cast<double>(n) + 0.5)); }

}  // namespace

Mdct::Mdct(std::uint32_t fs, double cutoff, const std::array<std::size_t, 14>& sfb_short) : sfb_short_(sfb_short) {
    for (std::size_t k = 0; k < 18; ++k)
        for (std::size_t n = 0; n < 36; ++n)
            cos_long_[k][n] = std::cos(PI / 72.0 * static_cast<double>(2 * n + 19) * static_cast<double>(2 * k + 1)) / 9.0;
    for (std::size_t k = 0; k < 6; ++k)
        for (std::size_t n = 0; n < 12; ++n)
            cos_short_[k][n] = std::cos(PI / 24.0 * static_cast<double>(2 * n + 7) * static_cast<double>(2 * k + 1)) / 3.0;
    for (std::size_t n = 0; n < 36; ++n) {
        win_[0][n] = long_win(n);
        win_[1][n] = n <= 17 ? long_win(n) : n <= 23 ? 1.0 : n <= 29 ? short_win(n - 18) : 0.0;
        win_[3][n] = n <= 5 ? 0.0 : n <= 11 ? short_win(n - 6) : n <= 17 ? 1.0 : long_win(n);
    }
    for (std::size_t n = 0; n < 12; ++n) win_short_[n] = short_win(n);
    for (std::size_t i = 0; i < 8; ++i) {
        const double d = std::sqrt(1.0 + ALIAS_C[i] * ALIAS_C[i]);
        cs_[i] = 1.0 / d;
        ca_[i] = ALIAS_C[i] / d;
    }
    const double half = static_cast<double>(fs) / 2.0;
    for (std::size_t i = 0; i < 576; ++i) lp_long_[i] = lowpass_gain((static_cast<double>(i) + 0.5) * half / 576.0, cutoff);
    for (std::size_t j = 0; j < 192; ++j) lp_short_[j] = lowpass_gain((static_cast<double>(j) + 0.5) * half / 192.0, cutoff);
}

void Mdct::transform(const Subbands& prev, const Subbands& cur, std::uint8_t block_type, std::array<double, 576>& xr) const {
    std::array<double, 36> z{};
    if (block_type == 2) {
        std::array<std::array<double, 192>, 3> xs{};
        for (std::size_t sb = 0; sb < 32; ++sb) {
            for (std::size_t n = 0; n < 18; ++n) {
                z[n] = prev[n][sb];
                z[n + 18] = cur[n][sb];
            }
            for (std::size_t w = 0; w < 3; ++w) {
                std::array<double, 12> y{};
                for (std::size_t n = 0; n < 12; ++n) y[n] = z[6 + 6 * w + n] * win_short_[n];
                for (std::size_t k = 0; k < 6; ++k) {
                    double s = -0.0;  // Rust f64 Sum starts at −0.0
                    for (std::size_t n = 0; n < 12; ++n) s += cos_short_[k][n] * y[n];
                    xs[w][6 * sb + k] = s * lp_short_[6 * sb + k];
                }
            }
        }
        // Reorder into bitstream order: band s, window w, frequency.
        for (std::size_t s = 0; s < 13; ++s) {
            const std::size_t b0 = sfb_short_[s];
            const std::size_t b1 = sfb_short_[s + 1];
            const std::size_t width = b1 - b0;
            for (std::size_t w = 0; w < 3; ++w) {
                const std::size_t dst = 3 * b0 + w * width;
                std::copy(xs[w].begin() + static_cast<std::ptrdiff_t>(b0), xs[w].begin() + static_cast<std::ptrdiff_t>(b1),
                          xr.begin() + static_cast<std::ptrdiff_t>(dst));
            }
        }
    } else {
        const auto& win = win_[block_type];
        for (std::size_t sb = 0; sb < 32; ++sb) {
            for (std::size_t n = 0; n < 18; ++n) {
                z[n] = prev[n][sb] * win[n];
                z[n + 18] = cur[n][sb] * win[n + 18];
            }
            for (std::size_t k = 0; k < 18; ++k) {
                double s = -0.0;
                for (std::size_t n = 0; n < 36; ++n) s += cos_long_[k][n] * z[n];
                xr[18 * sb + k] = s;
            }
        }
        // Alias reduction butterflies between adjacent subbands.
        for (std::size_t sb = 1; sb < 32; ++sb) {
            for (std::size_t i = 0; i < 8; ++i) {
                const std::size_t iu = 18 * sb - 1 - i;
                const std::size_t id = 18 * sb + i;
                const double u = xr[iu];
                const double d = xr[id];
                xr[iu] = u * cs_[i] + d * ca_[i];
                xr[id] = d * cs_[i] - u * ca_[i];
            }
        }
        for (std::size_t i = 0; i < 576; ++i) xr[i] *= lp_long_[i];
    }
}

}  // namespace mp3enc
