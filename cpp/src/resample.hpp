// Sample-rate conversion for low bitrates (DESIGN §0): polyphase windowed-sinc (Kaiser) with a
// centred kernel: no net delay, so gapless timing is preserved.
#pragma once

#include <cstdint>
#include <span>
#include <vector>

namespace mp3enc {

/// Resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
std::vector<double> resample(std::span<const double> x, std::uint32_t from, std::uint32_t to, double cutoff);

}  // namespace mp3enc
