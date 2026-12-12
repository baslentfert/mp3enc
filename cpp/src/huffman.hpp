// Huffman coding of the quantized spectrum (part3), with an optimal region split.
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>

#include "bitwriter.hpp"

namespace mp3enc {

struct HuffInfo {
    /// Number of big-value pairs.
    std::size_t big_values = 0;
    /// Line index after the last count1 quadruple.
    std::size_t count1_end = 0;
    std::array<std::size_t, 3> table_select{};
    std::size_t region0_count = 0;
    std::size_t region1_count = 0;
    /// Region boundaries in lines (as the decoder derives them, clipped to 2·big_values).
    std::size_t region1_start = 0;
    std::size_t region2_start = 0;
    /// 0 → table 32 (A), 1 → table 33 (B).
    std::size_t count1_table = 0;
    /// Total part3 bits.
    std::uint32_t bits = 0;

    bool operator==(const HuffInfo&) const = default;
};

using Spectrum = std::array<std::uint32_t, 576>;
using Signs = std::array<bool, 576>;

/// Choose big_values / count1 split, region split and tables; count the part3 bits.
/// `short_region0`: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
HuffInfo huffman_analyze(const Spectrum& ix, std::uint8_t block_type, const std::array<std::size_t, 23>& sfb_long,
                         std::size_t short_region0);

/// Write part3 for one granule/channel. `neg[i]` is the sign of line i.
void huffman_write(BitWriter& bw, const Spectrum& ix, const Signs& neg, const HuffInfo& info);

}  // namespace mp3enc
