// Xing/Info frame with LAME extension (gapless delay/padding, CRCs), DESIGN §9.
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <span>

namespace mp3enc {

/// CRC-16/ARC (reflected poly 0xA001, init 0); pass the previous result as `crc` to continue
/// over data that arrives in pieces.
std::uint16_t crc16_arc(std::span<const std::uint8_t> data, std::uint16_t crc = 0);

struct TagInfo {
    bool vbr = false;
    /// Audio frames (excluding the tag frame).
    std::uint32_t frames = 0;
    /// Whole stream size in bytes.
    std::uint32_t bytes = 0;
    std::array<std::uint8_t, 100> toc{};
    std::uint32_t quality = 0;
    double lowpass_hz = 0.0;
    /// CBR kbps, or minimum bitrate for VBR.
    std::uint32_t bitrate = 0;
    std::uint32_t enc_delay = 0;
    std::uint32_t padding = 0;
    std::uint32_t sample_rate = 0;
    std::uint16_t music_crc = 0;
};

/// Size of tag data written after the side info: "Xing" … quality (120) + LAME ext (36).
inline constexpr std::size_t TAG_BYTES = 120 + 36;

/// TOC from audio frame offsets (from file start) and total size.
std::array<std::uint8_t, 100> toc(std::span<const std::size_t> frame_offsets, std::size_t total);

/// Fill the tag into `frame` (which already holds the 4-byte header and zero side info).
void write_tag(std::span<std::uint8_t> frame, std::size_t side_bytes, const TagInfo& info);

}  // namespace mp3enc
