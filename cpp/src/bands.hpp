// Scalefactor-band layouts shared by the psychoacoustic model and the quantizer.
//
// Long blocks: 22 bands (sfb 0..20 plus the tail band 21 without a scalefactor).
// Short blocks: 13 bands × 3 windows, indexed 3·s + w, each a contiguous range of
// the spectrum in bitstream order (band s, window w).
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <vector>

namespace mp3enc {

inline constexpr std::array<std::int32_t, 21> PRETAB{0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                                                     1, 1, 1, 1, 2, 2, 3, 3, 3, 2};

struct Band {
    /// Line range in xr (bitstream order).
    std::size_t start;
    std::size_t end;
    /// Scalefactor slot (long: sfb, short: 3·sfb + window); nullopt for the tail band.
    std::optional<std::size_t> sf;
    std::int32_t sfmax;
    std::int32_t pretab;
    std::size_t window;
    /// sfb index (long 0..21, short 0..12).
    std::size_t part;
    /// Line range within one window's spectrum (for frequencies).
    std::size_t lo;
    std::size_t hi;

    [[nodiscard]] std::size_t width() const { return end - start; }
};

struct Layout {
    bool short_blocks = false;
    /// MPEG-2 LSF sample rate (scalefactors coded with the 9-bit scalefac_compress).
    bool lsf = false;
    std::vector<Band> bands;
    /// Frequency spacing of the lines in Hz.
    double line_hz = 0.0;
    /// Number of distinct sfb parts (22 long, 13 short).
    std::size_t parts = 0;

    static Layout make_long(std::size_t sr, std::uint32_t fs);
    static Layout make_short(std::size_t sr, std::uint32_t fs);
};

/// Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
/// (22.05 / 24 / 16 kHz), 6..8 MPEG-2.5 (11.025 / 12 / 8 kHz). The header field is
/// index % 3, the version index / 3.
std::optional<std::size_t> sample_rate_index(std::uint32_t fs);

/// Both layouts for one sample rate.
struct Layouts {
    Layout long_layout;
    Layout short_layout;
    std::array<std::size_t, 23> sfb_long;
    std::array<std::size_t, 14> sfb_short;

    Layouts(std::size_t sr, std::uint32_t fs);

    [[nodiscard]] const Layout& for_block(std::uint8_t block_type) const {
        return block_type == 2 ? short_layout : long_layout;
    }
};

}  // namespace mp3enc
