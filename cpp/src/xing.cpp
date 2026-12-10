#include "xing.hpp"

#include <algorithm>
#include <cmath>
#include <string_view>

#include "util.hpp"

namespace mp3enc {

namespace {

constexpr std::array<std::uint16_t, 256> CRC_TABLE = [] {
    std::array<std::uint16_t, 256> t{};
    for (std::uint32_t i = 0; i < 256; ++i) {
        std::uint32_t c = i;
        for (int k = 0; k < 8; ++k) c = (c & 1U) != 0 ? (c >> 1) ^ 0xA001U : c >> 1;
        t[i] = static_cast<std::uint16_t>(c);
    }
    return t;
}();

}  // namespace

std::uint16_t crc16_arc(std::span<const std::uint8_t> data, std::uint16_t crc) {
    std::uint32_t c = crc;
    for (const std::uint8_t b : data) c = (c >> 8) ^ CRC_TABLE[(c ^ b) & 0xFFU];
    return static_cast<std::uint16_t>(c);
}

std::array<std::uint8_t, 100> toc(std::span<const std::size_t> frame_offsets, std::size_t total) {
    std::array<std::uint8_t, 100> t{};
    const std::size_t n = frame_offsets.size();
    if (n == 0) return t;
    for (std::size_t i = 0; i < 100; ++i) {
        const std::size_t off = frame_offsets[std::min(i * n / 100, n - 1)];
        t[i] = static_cast<std::uint8_t>(std::min<std::size_t>(256 * off / total, 255));
    }
    return t;
}

void write_tag(std::span<std::uint8_t> frame, std::size_t side_bytes, const TagInfo& info) {
    std::size_t p = 4 + side_bytes;
    const auto put = [&](std::initializer_list<std::uint8_t> bytes) {
        for (const std::uint8_t b : bytes) frame[p++] = b;
    };
    const auto put_str = [&](std::string_view s) {
        for (const char ch : s) frame[p++] = static_cast<std::uint8_t>(ch);
    };
    const auto put_u32 = [&](std::uint32_t v) {
        put({static_cast<std::uint8_t>(v >> 24), static_cast<std::uint8_t>(v >> 16), static_cast<std::uint8_t>(v >> 8),
             static_cast<std::uint8_t>(v)});
    };
    put_str(info.vbr ? "Xing" : "Info");
    put_u32(0x0F);
    put_u32(info.frames);
    put_u32(info.bytes);
    for (const std::uint8_t b : info.toc) frame[p++] = b;
    put_u32(info.quality);
    // LAME extension.
    put_str("LAMECpp  ");
    put({static_cast<std::uint8_t>(info.vbr ? 4 : 1)});
    put({as_int<std::uint8_t>(fmin(std::round(info.lowpass_hz / 100.0), 255.0))});
    put({0, 0, 0, 0, 0, 0, 0, 0});  // replay gain
    put({0});                       // flags / ATH
    put({static_cast<std::uint8_t>(std::min<std::uint32_t>(info.bitrate, 255))});
    const std::uint32_t d = ((info.enc_delay & 0xFFFU) << 12) | (info.padding & 0xFFFU);
    put({static_cast<std::uint8_t>(d >> 16), static_cast<std::uint8_t>(d >> 8), static_cast<std::uint8_t>(d)});
    const std::uint8_t sr_bits = info.sample_rate <= 32000 ? 0 : info.sample_rate == 44100 ? 1 : 2;
    put({static_cast<std::uint8_t>(sr_bits << 6)});
    put({0});     // mp3 gain
    put({0, 0});  // preset / surround
    put_u32(info.bytes);
    put({static_cast<std::uint8_t>(info.music_crc >> 8), static_cast<std::uint8_t>(info.music_crc)});
    const std::size_t crc_pos = 4 + side_bytes + TAG_BYTES - 2;
    const std::uint16_t crc = crc16_arc(frame.first(crc_pos));
    frame[crc_pos] = static_cast<std::uint8_t>(crc >> 8);
    frame[crc_pos + 1] = static_cast<std::uint8_t>(crc);
}

}  // namespace mp3enc
