// WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE.
// Samples are returned as float scaled to ±32768 (int16 units).

#include <array>
#include <bit>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <limits>
#include <memory>
#include <optional>
#include <span>
#include <sstream>

#include "mp3enc/mp3enc.hpp"
#include "util.hpp"

namespace mp3enc {

namespace {

enum class SampleFormat { Int, Float };

struct Fmt {
    SampleFormat format;
    std::size_t channels;
    std::uint32_t sample_rate;
    std::size_t bits;
    std::size_t block_align;
};

std::uint16_t u16le(std::span<const std::uint8_t> b, std::size_t p) {
    return static_cast<std::uint16_t>(b[p] | (b[p + 1] << 8));
}

std::uint32_t u32le(std::span<const std::uint8_t> b, std::size_t p) {
    return static_cast<std::uint32_t>(b[p]) | (static_cast<std::uint32_t>(b[p + 1]) << 8) |
           (static_cast<std::uint32_t>(b[p + 2]) << 16) | (static_cast<std::uint32_t>(b[p + 3]) << 24);
}

std::string hex(unsigned v) {
    std::ostringstream s;
    s << "0x" << std::hex << v;
    return s.str();
}

Fmt parse_fmt(std::span<const std::uint8_t> c) {
    if (c.size() < 16) throw Error("fmt chunk too short");
    std::uint16_t tag = u16le(c, 0);
    if (tag == 0xFFFE) {
        if (c.size() < 26) throw Error("WAVE_FORMAT_EXTENSIBLE fmt chunk too short");
        tag = u16le(c, 24);  // first two bytes of the SubFormat GUID
    }
    SampleFormat format{};
    if (tag == 1) format = SampleFormat::Int;
    else if (tag == 3) format = SampleFormat::Float;
    else throw Error("unsupported WAV format tag " + hex(tag));
    const Fmt fmt{
        .format = format,
        .channels = u16le(c, 2),
        .sample_rate = u32le(c, 4),
        .bits = u16le(c, 14),
        .block_align = u16le(c, 12),
    };
    if (fmt.channels == 0 || fmt.channels > 2)
        throw Error(std::to_string(fmt.channels) + " channels not supported (1 or 2 only)");
    const bool ok = format == SampleFormat::Int ? (fmt.bits == 8 || fmt.bits == 16 || fmt.bits == 24 || fmt.bits == 32)
                                                : (fmt.bits == 32 || fmt.bits == 64);
    if (!ok) throw Error("unsupported sample size " + std::to_string(fmt.bits) + " bits");
    if (fmt.block_align < fmt.channels * fmt.bits / 8) throw Error("invalid block align");
    return fmt;
}

std::size_t sat_add(std::size_t a, std::size_t b) { return a > SIZE_MAX - b ? SIZE_MAX : a + b; }

}  // namespace

Audio parse_wav(const std::vector<std::uint8_t>& bytes) {
    const std::span<const std::uint8_t> data(bytes);
    if (data.size() < 12 || std::memcmp(data.data(), "RIFF", 4) != 0 || std::memcmp(data.data() + 8, "WAVE", 4) != 0)
        throw Error("not a RIFF/WAVE file");
    std::size_t pos = 12;
    std::optional<Fmt> fmt;
    std::optional<std::span<const std::uint8_t>> body;
    while (pos + 8 <= data.size()) {
        const auto id = data.subspan(pos, 4);
        const std::size_t size = u32le(data, pos + 4);
        const std::size_t start = pos + 8;
        const std::size_t end = std::min(sat_add(start, size), data.size());
        const auto chunk = data.subspan(start, end - start);
        if (std::memcmp(id.data(), "fmt ", 4) == 0) fmt = parse_fmt(chunk);
        else if (std::memcmp(id.data(), "data", 4) == 0) body = chunk;
        pos = sat_add(sat_add(start, size), size & 1);
    }
    if (!fmt) throw Error("missing fmt chunk");
    if (!body) throw Error("missing data chunk");

    const std::size_t nbytes = fmt->block_align / fmt->channels;  // container size per sample
    const std::size_t frames = body->size() / fmt->block_align;
    Audio audio;
    audio.sample_rate = fmt->sample_rate;
    audio.channels.assign(fmt->channels, {});
    for (auto& c : audio.channels) c.reserve(frames);
    for (std::size_t f = 0; f < frames; ++f) {
        for (std::size_t ch = 0; ch < fmt->channels; ++ch) {
            const auto s = body->subspan(f * fmt->block_align + ch * nbytes, nbytes);
            float v = 0.0F;
            if (fmt->format == SampleFormat::Float && fmt->bits == 32) {
                v = std::bit_cast<float>(u32le(s, 0)) * 32768.0F;
            } else if (fmt->format == SampleFormat::Float) {
                const std::uint64_t u = static_cast<std::uint64_t>(u32le(s, 0)) | (static_cast<std::uint64_t>(u32le(s, 4)) << 32);
                const double d = std::bit_cast<double>(u) * 32768.0;
                v = to_f32(d);
            } else if (fmt->bits == 8) {
                v = (static_cast<float>(s[0]) - 128.0F) * 256.0F;
            } else {
                // Signed little-endian integer, left-justified in its container.
                std::uint64_t acc = 0;
                // Shift amounts are masked to 0..63 as in Rust release builds (containers > 8 bytes).
                for (std::size_t i = 0; i < s.size(); ++i) acc |= static_cast<std::uint64_t>(s[i]) << ((8 * i) & 63);
                const unsigned shift = static_cast<unsigned>((64 - 8 * nbytes) & 63);  // Rust release masks the shift
                const auto sv = static_cast<std::int64_t>(acc << shift) >> shift;
                const unsigned scale = static_cast<unsigned>((8 * nbytes - 16) & 63);
                v = static_cast<float>(sv) / static_cast<float>(std::uint64_t{1} << scale);
            }
            audio.channels[ch].push_back(v);
        }
    }
    return audio;
}

Audio read_wav_file(const std::string& path) {
    // Message format of Rust's io::Error: "<strerror> (os error <n>)".
    const auto fail = [&](int err) {
        return Error("cannot read " + path + ": " + std::strerror(err) + " (os error " + std::to_string(err) + ")");
    };
    errno = 0;
    const std::unique_ptr<std::FILE, int (*)(std::FILE*)> f(std::fopen(path.c_str(), "rb"), &std::fclose);
    if (!f) throw fail(errno);
    std::vector<std::uint8_t> data;
    std::array<std::uint8_t, 1 << 16> buf{};
    for (;;) {
        const std::size_t n = std::fread(buf.data(), 1, buf.size(), f.get());
        data.insert(data.end(), buf.begin(), buf.begin() + static_cast<std::ptrdiff_t>(n));
        if (n < buf.size()) {
            if (std::ferror(f.get()) != 0) throw fail(errno);
            break;
        }
    }
    return parse_wav(data);
}

}  // namespace mp3enc
