#include "bands.hpp"

#include "tables.hpp"

namespace mp3enc {

std::optional<std::size_t> sample_rate_index(std::uint32_t fs) {
    switch (fs) {
        case 44100: return 0;
        case 48000: return 1;
        case 32000: return 2;
        case 22050: return 3;
        case 24000: return 4;
        case 16000: return 5;
        case 11025: return 6;
        case 12000: return 7;
        case 8000: return 8;
        default: return std::nullopt;
    }
}

Layout Layout::make_long(std::size_t sr, std::uint32_t fs) {
    const auto& t = SFB_LONG[sr];
    Layout l;
    l.bands.reserve(22);
    for (std::size_t b = 0; b < 22; ++b) {
        l.bands.push_back(Band{
            .start = t[b],
            .end = t[b + 1],
            .sf = b < 21 ? std::optional<std::size_t>(b) : std::nullopt,
            .sfmax = b < 11 ? 15 : 7,
            .pretab = b < 21 ? PRETAB[b] : 0,
            .window = 0,
            .part = b,
            .lo = t[b],
            .hi = t[b + 1],
        });
    }
    l.short_blocks = false;
    l.lsf = sr >= 3;
    l.line_hz = static_cast<double>(fs) / 2.0 / 576.0;
    l.parts = 22;
    return l;
}

Layout Layout::make_short(std::size_t sr, std::uint32_t fs) {
    const auto& t = SFB_SHORT[sr];
    Layout l;
    l.bands.reserve(39);
    for (std::size_t s = 0; s < 13; ++s) {
        const std::size_t b0 = t[s];
        const std::size_t b1 = t[s + 1];
        const std::size_t width = b1 - b0;
        for (std::size_t w = 0; w < 3; ++w) {
            const std::size_t start = 3 * b0 + w * width;
            l.bands.push_back(Band{
                .start = start,
                .end = start + width,
                .sf = s < 12 ? std::optional<std::size_t>(3 * s + w) : std::nullopt,
                .sfmax = s < 6 ? 15 : 7,
                .pretab = 0,
                .window = w,
                .part = s,
                .lo = b0,
                .hi = b1,
            });
        }
    }
    l.short_blocks = true;
    l.lsf = sr >= 3;
    l.line_hz = static_cast<double>(fs) / 2.0 / 192.0;
    l.parts = 13;
    return l;
}

Layouts::Layouts(std::size_t sr, std::uint32_t fs)
    : long_layout(Layout::make_long(sr, fs)),
      short_layout(Layout::make_short(sr, fs)),
      sfb_long(SFB_LONG[sr]),
      sfb_short(SFB_SHORT[sr]) {}

}  // namespace mp3enc
