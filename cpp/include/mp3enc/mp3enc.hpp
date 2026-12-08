// MPEG-1 Layer III (MP3) encoder with MPEG-2 LSF for low rates, following DESIGN.md.
// C++20 port of the Rust reference (rust/src/lib.rs, encoder.rs, wav.rs); standard library only.
#pragma once

#include <cstddef>
#include <cstdint>
#include <optional>
#include <stdexcept>
#include <string>
#include <variant>
#include <vector>

namespace mp3enc {

/// Every recoverable failure (bad input, unsupported setting) is reported as an Error whose
/// message matches the Rust encoder's.
class Error : public std::runtime_error {
public:
    using std::runtime_error::runtime_error;
};

/// PCM audio, one vector per channel (all the same length), samples in int16 units (±32768).
struct Audio {
    std::uint32_t sample_rate = 0;
    std::vector<std::vector<float>> channels;

    [[nodiscard]] std::size_t size() const { return channels.empty() ? 0 : channels.front().size(); }
    [[nodiscard]] bool empty() const { return size() == 0; }
};

/// Constant bitrate in kbps.
struct Cbr {
    std::uint32_t kbps;
};
/// Variable bitrate, quality 0 (best) .. 9.
struct Vbr {
    std::uint32_t quality;
};
using RateMode = std::variant<Cbr, Vbr>;

enum class ChannelMode { Joint, Stereo, Mono };

struct Config {
    RateMode rate = Vbr{2};
    ChannelMode channel_mode = ChannelMode::Joint;
    std::optional<double> lowpass;
    bool write_tag = true;
    /// Force the coded sample rate (input is resampled down to it); nullopt = automatic.
    std::optional<std::uint32_t> out_rate;
};

struct Encoded {
    std::vector<std::uint8_t> bytes;
    /// Audio frames (excluding the tag frame).
    std::size_t frames = 0;
    double lowpass = 0.0;
    /// Coded sample rate.
    std::uint32_t sample_rate = 0;
};

/// Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
/// input (±inf in a float WAV) would overflow the quantizer, so encode() clamps to it; NaN becomes 0.
inline constexpr float SAMPLE_LIMIT = 2'097'152.0f;

/// Encode audio to a complete MP3 stream (Xing/Info + LAME tag frame first unless disabled).
/// Throws Error.
Encoded encode(const Audio& audio, const Config& cfg);

/// WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE. Throws Error.
Audio read_wav_file(const std::string& path);
Audio parse_wav(const std::vector<std::uint8_t>& data);

}  // namespace mp3enc
