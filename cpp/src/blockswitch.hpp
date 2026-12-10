// Attack detection and block-type decision (DESIGN §3).
#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

namespace mp3enc {

/// *(tune)* minimum high-passed segment energy (int16 units²) for an attack.
inline constexpr double ATTACK_FLOOR = 192.0 * 40.0 * 40.0;

/// Energies of the high-passed PCM of one channel per segment, computed lazily as samples
/// arrive and kept from segment `base()` on. Segment s covers PCM [192s − 608, 192s − 416);
/// granule g checks s = 3g..3g+3. The high-pass runs two samples past the end of the signal.
class SegmentEnergies {
public:
    /// First sample of segment s (may be negative).
    static constexpr std::int64_t seg_start(std::size_t s) { return 192 * static_cast<std::int64_t>(s) - 608; }

    /// Computes the segments up to and including `last`. `pcm` holds the samples from absolute
    /// index `pcm_base` on, `avail` samples have been received in total; each new segment must
    /// lie inside them (seg_start(s) + 192 ≤ avail) unless `avail` is the final signal length.
    void ensure(std::size_t last, std::span<const double> pcm, std::size_t pcm_base, std::size_t avail);
    /// Energy of segment s (s < 0: silence). Segment s must be computed and not dropped.
    [[nodiscard]] double at(std::int64_t s) const;
    /// Forgets the segments before `s`.
    void drop_before(std::size_t s);
    /// First segment kept / first segment not yet computed.
    [[nodiscard]] std::size_t base() const { return base_; }
    [[nodiscard]] std::size_t end() const { return base_ + e_.size(); }

private:
    std::vector<double> e_;
    std::size_t base_ = 0;
};

/// Attack in granule g, OR-ed over channels (segments 3g−2 ..= 3g+3 must be available).
bool attack(std::span<const SegmentEnergies> channels, std::size_t g);

/// Block type of a granule from the previous type and the attack flags of this and the next granule.
std::uint8_t block_type(std::uint8_t prev, bool attack_here, bool attack_next);

/// Block types for granules 0..n from attack flags (needs attack.size() ≥ n + 1).
std::vector<std::uint8_t> block_types(const std::vector<bool>& attack, std::size_t n);

}  // namespace mp3enc
