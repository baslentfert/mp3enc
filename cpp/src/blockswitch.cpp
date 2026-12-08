#include "blockswitch.hpp"

#include <algorithm>
#include <cstdint>

#include "tuning.hpp"
#include "util.hpp"

namespace mp3enc {

std::vector<bool> detect_attacks(std::span<const std::vector<double>> channels, std::size_t n) {
    const std::size_t nseg = 3 * n + 4;
    std::vector<bool> attack(n, false);
    for (const auto& x : channels) {
        const auto len = static_cast<std::int64_t>(x.size());
        const auto at = [&](std::int64_t i) { return i >= 0 && i < len ? x[static_cast<std::size_t>(i)] : 0.0; };
        // e[s + 2] = energy of segment s (segments −2, −1 are silent).
        std::vector<double> e(nseg + 2, 0.0);
        for (std::size_t s = 0; s < nseg; ++s) {
            const std::int64_t start = 192 * static_cast<std::int64_t>(s) - 608;
            if (start >= len + 2) break;
            double sum = 0.0;
            for (std::int64_t i = std::max<std::int64_t>(start, 0); i < std::min(start + 192, len + 2); ++i) {
                const double h = at(i) - 2.0 * at(i - 1) + at(i - 2);
                sum += h * h;
            }
            e[s + 2] = sum;
        }
        const double ratio = tuning().attack_ratio;
        for (std::size_t g = 0; g < n; ++g) {
            for (std::size_t k = 0; k < 4; ++k) {
                const std::size_t s = 3 * g + k + 2;
                const double ek = e[s];
                if (ek > ATTACK_FLOOR && ek > ratio * fmax(e[s - 1], e[s - 2])) attack[g] = true;
            }
        }
    }
    return attack;
}

std::vector<std::uint8_t> block_types(const std::vector<bool>& attack, std::size_t n) {
    std::vector<std::uint8_t> types;
    types.reserve(n);
    std::uint8_t prev = 0;
    for (std::size_t g = 0; g < n; ++g) {
        const bool next = g + 1 < attack.size() && attack[g + 1];
        std::uint8_t t = 0;
        if (attack[g]) t = 2;
        else if (next) t = prev == 2 ? 2 : 1;
        else if (prev == 2) t = 3;
        types.push_back(t);
        prev = t;
    }
    return types;
}

}  // namespace mp3enc
