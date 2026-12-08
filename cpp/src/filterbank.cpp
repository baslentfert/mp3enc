#include "filterbank.hpp"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <numbers>

#include "tables.hpp"

namespace mp3enc {

namespace {

struct Tables {
    /// Analysis window C[i].
    std::array<double, 512> c;
    /// Matrixing cos((2k+1)(i−16)π/64), [k][i].
    std::array<std::array<double, 64>, 32> m;
};

const Tables& tables() {
    static const Tables t = [] {
        Tables r{};
        for (std::size_t i = 0; i < 512; ++i) r.c[i] = static_cast<double>(ENWINDOW_INT[i]) / static_cast<double>(1U << 21);
        for (std::size_t k = 0; k < 32; ++k)
            for (std::size_t i = 0; i < 64; ++i)
                r.m[k][i] = std::cos(static_cast<double>(2 * k + 1) * (static_cast<double>(i) - 16.0) * std::numbers::pi / 64.0);
        return r;
    }();
    return t;
}

}  // namespace

void Analysis::granule(std::span<const double, 576> pcm, Subbands& out) {
    const Tables& t = tables();
    for (std::size_t slot = 0; slot < 18; ++slot) {
        std::copy_backward(x_.begin(), x_.begin() + 480, x_.begin() + 512);
        for (std::size_t i = 0; i < 32; ++i) x_[31 - i] = pcm[32 * slot + i];
        std::array<double, 64> y{};
        for (std::size_t i = 0; i < 64; ++i) {
            double s = 0.0;
            for (std::size_t j = 0; j < 8; ++j) s += t.c[i + 64 * j] * x_[i + 64 * j];
            y[i] = s;
        }
        auto& row = out[slot];
        for (std::size_t k = 0; k < 32; ++k) {
            double s = 0.0;
            for (std::size_t i = 0; i < 64; ++i) s += t.m[k][i] * y[i];
            row[k] = (slot % 2 == 1 && k % 2 == 1) ? -s : s;
        }
    }
}

}  // namespace mp3enc
