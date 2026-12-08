// MDCT (long / start / short / stop windows), alias reduction and MDCT-domain lowpass.
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>

#include "filterbank.hpp"

namespace mp3enc {

class Mdct {
public:
    Mdct(std::uint32_t fs, double cutoff, const std::array<std::size_t, 14>& sfb_short);

    /// Transform one granule of one channel. `prev`/`cur` are the subband samples of
    /// granules g−1 and g. Output `xr` is in bitstream order (short blocks reordered).
    void transform(const Subbands& prev, const Subbands& cur, std::uint8_t block_type, std::array<double, 576>& xr) const;

private:
    /// cos(π/72·(2n+19)(2k+1)) / 9, [k][n].
    std::array<std::array<double, 36>, 18> cos_long_{};
    /// cos(π/24·(2n+7)(2k+1)) / 3, [k][n].
    std::array<std::array<double, 12>, 6> cos_short_{};
    /// Long windows indexed by block type (index 2 unused).
    std::array<std::array<double, 36>, 4> win_{};
    std::array<double, 12> win_short_{};
    std::array<double, 8> cs_{};
    std::array<double, 8> ca_{};
    std::array<double, 576> lp_long_{};
    std::array<double, 192> lp_short_{};
    std::array<std::size_t, 14> sfb_short_{};
};

}  // namespace mp3enc
