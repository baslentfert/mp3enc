// Frame loop: analysis, psy, stereo decision, rate control and stream assembly.
#pragma once

#include <array>
#include <cstddef>

#include "mp3enc/mp3enc.hpp"

namespace mp3enc {

/// Encoder + decoder delay in samples, measured with a click (DESIGN §9).
inline constexpr std::size_t TOTAL_LAG = 1057;

/// VBR ATH offset relative to `ath` per level (DESIGN §5).
inline constexpr std::array<double, 10> VBR_ATH_DELTA{-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0};
/// VBR quality offset Q_DB per V level (MPEG-1).
inline constexpr std::array<double, 10> VBR_Q_DB{-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8};
/// Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12).
inline constexpr std::array<double, 10> VBR_Q_DB_LSF{-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79};

}  // namespace mp3enc
