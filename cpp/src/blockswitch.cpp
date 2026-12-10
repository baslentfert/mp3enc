#include "blockswitch.hpp"

#include <algorithm>
#include <cstdint>
#include <stdexcept>

#include "tuning.hpp"
#include "util.hpp"

namespace mp3enc {

void SegmentEnergies::ensure(std::size_t last, std::span<const double> pcm, std::size_t pcm_base, std::size_t avail) {
    const auto len = static_cast<std::int64_t>(avail);
    const auto base = static_cast<std::int64_t>(pcm_base);
    const auto x = [&](std::int64_t i) { return i >= 0 && i < len ? pcm[static_cast<std::size_t>(i - base)] : 0.0; };
    while (end() <= last) {
        const std::int64_t start = seg_start(end());
        double sum = 0.0;
        for (std::int64_t i = std::max<std::int64_t>(start, 0); i < std::min(start + 192, len + 2); ++i) {
            if (i - 2 >= 0 && i - 2 < base) throw std::logic_error("attack detection: PCM already dropped");
            const double h = x(i) - 2.0 * x(i - 1) + x(i - 2);
            sum += h * h;
        }
        e_.push_back(sum);
    }
}

double SegmentEnergies::at(std::int64_t s) const {
    if (s < 0) return 0.0;
    return e_.at(static_cast<std::size_t>(s) - base_);
}

void SegmentEnergies::drop_before(std::size_t s) {
    const std::size_t n = std::min(s > base_ ? s - base_ : 0, e_.size());
    e_.erase(e_.begin(), e_.begin() + static_cast<std::ptrdiff_t>(n));
    base_ += n;
}

bool attack(std::span<const SegmentEnergies> channels, std::size_t g) {
    const double ratio = tuning().attack_ratio;
    for (const SegmentEnergies& e : channels) {
        for (std::size_t k = 0; k < 4; ++k) {
            const auto s = static_cast<std::int64_t>(3 * g + k);
            const double ek = e.at(s);
            if (ek > ATTACK_FLOOR && ek > ratio * fmax(e.at(s - 1), e.at(s - 2))) return true;
        }
    }
    return false;
}

std::uint8_t block_type(std::uint8_t prev, bool attack_here, bool attack_next) {
    if (attack_here) return 2;
    if (attack_next) return prev == 2 ? 2 : 1;
    if (prev == 2) return 3;
    return 0;
}

std::vector<std::uint8_t> block_types(const std::vector<bool>& attack, std::size_t n) {
    std::vector<std::uint8_t> types;
    types.reserve(n);
    std::uint8_t prev = 0;
    for (std::size_t g = 0; g < n; ++g) {
        prev = block_type(prev, attack[g], g + 1 < attack.size() && attack[g + 1]);
        types.push_back(prev);
    }
    return types;
}

}  // namespace mp3enc
