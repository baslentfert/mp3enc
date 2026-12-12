// Frame header, side information and main data (DESIGN §8).
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

#include "quantize.hpp"

namespace mp3enc {

inline constexpr std::array<std::uint32_t, 15> BITRATES{0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320};
/// MPEG-2 LSF (16 / 22.05 / 24 kHz) bitrates.
inline constexpr std::array<std::uint32_t, 15> BITRATES_LSF{0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160};

/// Bitrate table of the MPEG version.
inline const std::array<std::uint32_t, 15>& bitrates(bool lsf) { return lsf ? BITRATES_LSF : BITRATES; }

/// Channel mode field of the header.
enum class Mode : std::uint32_t { Stereo = 0, Joint = 1, Mono = 3 };

std::size_t side_info_bytes(std::size_t nch, bool lsf);

/// Frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or 72000·kbps/fs (LSF, 576).
std::size_t frame_bytes(std::uint32_t kbps, std::uint32_t fs, bool padding, bool lsf);

/// `sr_index` is the table index from sample_rate_index (0..2 MPEG-1, 3..5 MPEG-2 LSF,
/// 6..8 MPEG-2.5).
std::array<std::uint8_t, 4> header(std::size_t bitrate_index, std::size_t sr_index, bool padding, Mode mode,
                                   std::uint32_t mode_ext);

/// Granules of one frame: gr[g][ch] (2 granules MPEG-1, 1 granule LSF).
using FrameGranules = std::vector<std::vector<Coded>>;

/// Side information for one frame.
std::vector<std::uint8_t> side_info(std::size_t main_data_begin, const FrameGranules& gr);

/// Main data of one frame (part2 + part3 for each granule and channel), byte-padded.
std::vector<std::uint8_t> main_data(const FrameGranules& gr);

}  // namespace mp3enc
