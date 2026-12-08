// Attack detection and block-type decision (DESIGN §3).
#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

namespace mp3enc {

/// *(tune)* minimum high-passed segment energy (int16 units²) for an attack.
inline constexpr double ATTACK_FLOOR = 192.0 * 40.0 * 40.0;

/// attack[g] for granules 0..n, OR-ed over channels. PCM is in int16 units.
/// Segment s covers PCM [192s − 608, 192s − 416); granule g checks s = 3g..3g+3.
std::vector<bool> detect_attacks(std::span<const std::vector<double>> channels, std::size_t n);

/// Block types for granules 0..n from attack flags (needs attack.size() ≥ n + 1).
std::vector<std::uint8_t> block_types(const std::vector<bool>& attack, std::size_t n);

}  // namespace mp3enc
