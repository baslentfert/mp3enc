// MPEG-1 Layer III (MP3) encoder with MPEG-2 LSF for low rates, following DESIGN.md.
// C++20 port of the Rust reference (rust/src/lib.rs, encoder.rs, wav.rs); standard library only.
#pragma once

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <span>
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
/// Throws Error. A wrapper around StreamEncoder (same bytes).
Encoded encode(const Audio& audio, const Config& cfg);

struct StreamStats {
    /// Audio frames encoded so far (excluding the tag frame).
    std::size_t frames = 0;
    /// Bytes returned so far by encode() and finish().
    std::size_t bytes = 0;
    /// Samples per channel received at the coded sample rate (after resampling).
    std::size_t samples = 0;
    double lowpass = 0.0;
    /// Coded sample rate.
    std::uint32_t sample_rate = 0;
};

/// Streaming encoder: feed PCM in pieces of any length and get the MP3 bytes that are final so
/// far. The concatenated output (with the tag frame written over its start) is byte-identical
/// to encode() on the whole signal; memory stays a few frames of PCM plus one offset per frame.
///
/// With `write_tag`, the stream starts with an empty frame; after finish(), tag_frame() returns
/// the Xing/LAME frame of the same size to write over it.
class StreamEncoder {
public:
    /// `sample_rate` and `channels` (1 or 2) of the input. Throws Error exactly as encode()
    /// does for the same rate, channel count and config.
    StreamEncoder(std::uint32_t sample_rate, std::size_t channels, const Config& cfg);
    ~StreamEncoder();
    StreamEncoder(StreamEncoder&&) noexcept;
    StreamEncoder& operator=(StreamEncoder&&) noexcept;
    StreamEncoder(const StreamEncoder&) = delete;
    StreamEncoder& operator=(const StreamEncoder&) = delete;

    /// Adds samples in int16 units (any length, 0 included) and returns the bytes that are
    /// complete (possibly none). Mono input: `right` must be empty; stereo input: `right` has
    /// the length of `left` (std::invalid_argument otherwise). std::logic_error after finish().
    std::vector<std::uint8_t> encode(std::span<const float> left, std::span<const float> right = {});
    /// Encodes the rest (resampler tail, pipeline lag) and returns the last bytes.
    /// std::logic_error when called twice.
    std::vector<std::uint8_t> finish();
    /// The Xing/Info + LAME frame to write over the first frame of the stream; nullopt before
    /// finish() or without `write_tag`.
    [[nodiscard]] std::optional<std::vector<std::uint8_t>> tag_frame() const;
    [[nodiscard]] StreamStats stats() const;
    /// finish() has been called.
    [[nodiscard]] bool finished() const;

private:
    struct Impl;
    std::unique_ptr<Impl> impl_;
};

/// WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE. Throws Error.
Audio read_wav_file(const std::string& path);
Audio parse_wav(const std::vector<std::uint8_t>& data);

}  // namespace mp3enc
