// Unit tests, ported from the #[cfg(test)] modules of rust/src. Minimal self-written runner:
// every TEST registers itself; CHECK records a failure and continues.

#include <cmath>
#include <cstdio>
#include <cstring>
#include <functional>
#include <limits>
#include <numbers>
#include <random>
#include <span>
#include <string>
#include <tuple>
#include <vector>

#include "bands.hpp"
#include "bitstream.hpp"
#include "bitwriter.hpp"
#include "blockswitch.hpp"
#include "encoder.hpp"
#include "huffman.hpp"
#include "mp3enc/mp3enc.h"
#include "mp3enc/mp3enc.hpp"
#include "quantize.hpp"
#include "reservoir.hpp"
#include "resample.hpp"
#include "tables.hpp"
#include "util.hpp"
#include "xing.hpp"

namespace {

struct TestCase {
    const char* name;
    std::function<void()> fn;
};
std::vector<TestCase>& registry() {
    static std::vector<TestCase> r;
    return r;
}
struct Register {
    Register(const char* name, std::function<void()> fn) { registry().push_back({name, std::move(fn)}); }
};
int failures = 0;

void check(bool ok, const char* expr, const char* file, int line, const std::string& msg = {}) {
    if (ok) return;
    ++failures;
    std::fprintf(stderr, "  FAILED %s:%d: %s %s\n", file, line, expr, msg.c_str());
}

#define TEST(name)                                       \
    void test_##name();                                  \
    const Register reg_##name(#name, test_##name);       \
    void test_##name()
#define CHECK(expr) check(static_cast<bool>(expr), #expr, __FILE__, __LINE__)
#define CHECK_MSG(expr, msg) check(static_cast<bool>(expr), #expr, __FILE__, __LINE__, msg)

using namespace mp3enc;

// ---- bitstream.rs ----

TEST(bit_writer) {
    BitWriter bw;
    bw.put(1, 1);
    bw.put(0, 2);
    bw.put(0b10101, 5);
    bw.put(0xABCD, 16);
    bw.put(0xFFFF'FFFF, 32);
    bw.put(0b11, 3);
    CHECK(bw.bit_len() == 59);
    CHECK((std::move(bw).into_bytes() == std::vector<std::uint8_t>{0x95, 0xAB, 0xCD, 0xFF, 0xFF, 0xFF, 0xFF, 0x60}));
}

TEST(header_bits) {
    // 128 kbps, 44.1 kHz, joint stereo, MS.
    CHECK((header(9, 0, false, Mode::Joint, 2) == std::array<std::uint8_t, 4>{0xFF, 0xFB, 0x90, 0x64}));
    // LSF: 32 kbps (index 4), 22.05 kHz (table 3 -> field 0), padding, joint stereo, MS.
    CHECK((header(4, 3, true, Mode::Joint, 2) == std::array<std::uint8_t, 4>{0xFF, 0xF3, 0x42, 0x64}));
    // 64 kbps at 24 kHz (field 1), mono; 8 kbps at 16 kHz (field 2).
    const auto h = header(8, 4, false, Mode::Mono, 0);
    CHECK(h[1] == 0xF3 && h[2] == 0x84);
    CHECK(header(1, 5, false, Mode::Mono, 0)[2] == 0x18);
}

TEST(frame_sizes) {
    CHECK(side_info_bytes(1, true) == 9);
    CHECK(side_info_bytes(2, true) == 17);
    CHECK(side_info_bytes(1, false) == 17);
    CHECK(side_info_bytes(2, false) == 32);
    CHECK(frame_bytes(32, 22050, false, true) == 104);
    CHECK(frame_bytes(160, 24000, false, true) == 480);
    CHECK(frame_bytes(8, 16000, false, true) == 36);
    CHECK(frame_bytes(128, 44100, true, false) == 418);
}

// ---- blockswitch.rs ----

TEST(block_transitions) {
    CHECK((block_types({false, false, true, false, false, false}, 5) == std::vector<std::uint8_t>{0, 1, 2, 3, 0}));
    CHECK((block_types({false, true, false, true, false, false}, 5) == std::vector<std::uint8_t>{1, 2, 2, 2, 3}));
}

// ---- reservoir.rs ----

TEST(reservoir_fills_previous_slots) {
    StreamWriter w(0);
    const std::array<std::uint8_t, 1> h1{0xAA};
    const std::array<std::uint8_t, 2> m1{1, 2};
    w.push_frame(h1, m1, 4);
    CHECK(w.available() == 2);
    const std::array<std::uint8_t, 1> h2{0xBB};
    const std::array<std::uint8_t, 5> m2{3, 4, 5, 6, 7};
    w.push_frame(h2, m2, 4);
    CHECK((w.out == std::vector<std::uint8_t>{0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7, 0}));
    CHECK(w.available() == 1);
    // Only the bytes before the free reservoir byte are final; offsets stay absolute.
    CHECK((w.take(false) == std::vector<std::uint8_t>{0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7}));
    CHECK(w.base() == 9);
    const std::array<std::uint8_t, 1> h3{0xCC};
    const std::array<std::uint8_t, 2> m3{8, 9};
    w.push_frame(h3, m3, 2);
    CHECK((w.frame_offsets == std::vector<std::size_t>{0, 5, 10}));
    CHECK((w.take(true) == std::vector<std::uint8_t>{8, 0xCC, 9, 0}));
    CHECK(w.out.empty() && w.base() == 13);
}

// ---- xing.rs ----

TEST(crc16_arc_check) {
    const std::string s = "123456789";
    CHECK(crc16_arc(std::span(reinterpret_cast<const std::uint8_t*>(s.data()), s.size())) == 0xBB3D);
}

// ---- util.hpp (Rust semantics) ----

TEST(rust_semantics_helpers) {
    CHECK(powi(3.0, 2) == 9.0);
    CHECK(powi(1.1, 4) == (1.1 * 1.1) * (1.1 * 1.1));
    CHECK(as_int<std::int32_t>(-1e300) == std::numeric_limits<std::int32_t>::min());
    CHECK(as_int<std::int32_t>(std::nan("")) == 0);
    CHECK(as_int<std::uint8_t>(-3.0) == 0);
    CHECK(as_int<std::uint8_t>(300.0) == 255);
    CHECK(std::isinf(to_f32(1e39)));
    CHECK(std::round(2.5) == 3.0 && std::round(-2.5) == -3.0);
}

// ---- huffman.rs ----

/// Tiny deterministic PRNG (xorshift64*).
struct Rng {
    std::uint64_t s;
    std::uint64_t next() {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        return s * 0x2545F4914F6CDD1DULL;
    }
    std::uint32_t below(std::uint64_t n) { return static_cast<std::uint32_t>(next() % n); }
};

struct Reader {
    std::span<const std::uint8_t> data;
    std::size_t pos = 0;
    std::uint32_t bit() {
        const auto b = static_cast<std::uint32_t>((data[pos / 8] >> (7 - pos % 8)) & 1);
        ++pos;
        return b;
    }
    std::uint32_t bits(std::uint32_t n) {
        std::uint32_t acc = 0;
        for (std::uint32_t i = 0; i < n; ++i) acc = (acc << 1) | bit();
        return acc;
    }
    /// Brute-force prefix-code decode.
    std::size_t code(std::size_t t) {
        const auto& h = HUFFMAN[t];
        std::uint32_t v = 0;
        std::uint8_t len = 0;
        for (;;) {
            v = (v << 1) | bit();
            ++len;
            for (std::size_t i = 0; i < h.codes.size(); ++i)
                if (h.lens[i] == len && h.codes[i] == v) return i;
            if (len >= 32) throw std::runtime_error("no codeword");
        }
    }
    std::pair<std::uint32_t, bool> value(std::uint32_t v, std::uint32_t linbits) {
        if (linbits > 0 && v == 15) v += bits(linbits);
        const bool neg = v != 0 && bit() == 1;
        return {v, neg};
    }
};

std::pair<Spectrum, Signs> decode(std::span<const std::uint8_t> data, const HuffInfo& info) {
    Reader r{data};
    Spectrum ix{};
    Signs neg{};
    for (std::size_t i = 0; i < 2 * info.big_values; i += 2) {
        const std::size_t t = i < info.region1_start   ? info.table_select[0]
                              : i < info.region2_start ? info.table_select[1]
                                                       : info.table_select[2];
        if (t == 0) continue;
        const auto& h = HUFFMAN[t];
        const std::size_t idx = r.code(t);
        std::tie(ix[i], neg[i]) = r.value(static_cast<std::uint32_t>(idx / h.xlen), h.linbits);
        std::tie(ix[i + 1], neg[i + 1]) = r.value(static_cast<std::uint32_t>(idx % h.xlen), h.linbits);
    }
    for (std::size_t i = 2 * info.big_values; i < info.count1_end; i += 4) {
        const std::size_t idx = r.code(32 + info.count1_table);
        for (std::size_t k = 0; k < 4; ++k) {
            const auto v = static_cast<std::uint32_t>((idx >> (3 - k)) & 1);
            ix[i + k] = v;
            neg[i + k] = v != 0 && r.bit() == 1;
        }
    }
    CHECK(r.pos == info.bits);
    return {ix, neg};
}

TEST(huffman_count_matches_written_bits) {
    Rng rng{0x1234'5678'9abc'def1ULL};
    for (std::uint32_t iter = 0; iter < 400; ++iter) {
        const auto block_type = static_cast<std::uint8_t>(iter % 4);
        Spectrum ix{};
        Signs neg{};
        const std::size_t nz = rng.below(577);
        constexpr std::array<std::uint64_t, 7> bigs{1, 2, 4, 16, 40, 300, 8192};
        const std::uint64_t big = bigs[rng.below(7)];
        for (std::size_t i = 0; i < nz; ++i) {
            // Decaying magnitude with frequency, occasional large values.
            const std::uint64_t lim = i < nz / 2 ? big : 2;
            ix[i] = rng.below(lim);
            neg[i] = rng.below(2) == 1;
        }
        const HuffInfo info = huffman_analyze(ix, block_type, SFB_LONG[iter % 9], 3 * SFB_SHORT[iter % 9][3]);
        BitWriter bw;
        huffman_write(bw, ix, neg, info);
        CHECK_MSG(bw.bit_len() == info.bits, "iter " + std::to_string(iter));
        const auto bytes = std::move(bw).into_bytes();
        const auto [dix, dneg] = decode(bytes, info);
        CHECK_MSG(dix == ix, "iter " + std::to_string(iter));
        for (std::size_t i = 0; i < 576; ++i)
            if (ix[i] != 0) CHECK(dneg[i] == neg[i]);
    }
}

// ---- quantize.rs ----

TEST(lsf_scalefac_compress_round_trip) {
    for (const bool short_blocks : {false, true}) {
        for (std::size_t c = 0; c < 512; ++c) {
            const auto [slen, nr, preflag] = lsf_slen(c, short_blocks);
            CHECK(nr[0] + nr[1] + nr[2] + nr[3] == (short_blocks ? 36U : 21U));
            CHECK(preflag == (c >= 500));
            if (preflag && short_blocks) continue;
            // Scalefactors at the maximum of each partition (canonical form: pretab added back).
            Scalefactors sf{};
            std::size_t slot = 0;
            for (std::size_t i = 0; i < 4; ++i) {
                for (std::size_t k = 0; k < nr[i]; ++k) {
                    sf[slot] = (1 << slen[i]) - 1;
                    if (preflag) sf[slot] += PRETAB[std::min<std::size_t>(slot, 20)];
                    ++slot;
                }
            }
            std::uint32_t want = 0;
            for (std::size_t i = 0; i < 4; ++i) want += static_cast<std::uint32_t>(nr[i]) * slen[i];
            const auto [c2, bits, pf2] = lsf_scalefactor_compress(sf, short_blocks);
            const std::string ctx = "c=" + std::to_string(c) + " short=" + std::to_string(short_blocks);
            CHECK_MSG(bits <= want, ctx);
            const auto [slen2, nr2, pf3] = lsf_slen(c2, short_blocks);
            CHECK_MSG(pf2 == pf3, ctx);
            std::uint32_t got = 0;
            for (std::size_t i = 0; i < 4; ++i) got += static_cast<std::uint32_t>(nr2[i]) * slen2[i];
            CHECK_MSG(got == bits, ctx);
            // The chosen code holds every scalefactor.
            slot = 0;
            for (std::size_t i = 0; i < 4; ++i) {
                for (std::size_t k = 0; k < nr2[i]; ++k) {
                    const std::int32_t v = sf[slot] - (pf2 ? PRETAB[slot] : 0);
                    CHECK_MSG(v >= 0 && v < (1 << slen2[i]), ctx + " slot " + std::to_string(slot));
                    ++slot;
                }
            }
            // Table 0 codes are unique for their slens.
            if (want == bits && c < 400) CHECK_MSG(c2 == c || c2 >= 400, ctx);
        }
    }
}

TEST(lsf_limits_match_mpeg1) {
    // Table 0 holds every scalefactor within the MPEG-1 limits (sfb 0..10 <= 15, 11..20 <= 7).
    Scalefactors sf{};
    for (std::size_t b = 0; b < 21; ++b) sf[b] = b < 11 ? 15 : 7;
    CHECK((lsf_scalefactor_compress(sf, false) == std::tuple<std::size_t, std::uint32_t, bool>{399, 6 * 4 + 5 * 4 + 5 * 3 + 5 * 3, false}));
    sf = {};
    for (std::size_t slot = 0; slot < 36; ++slot) sf[slot] = slot < 18 ? 15 : 7;
    CHECK(std::get<0>(lsf_scalefactor_compress(sf, true)) == 399);
    // Pretab pattern alone: preflag via table 2 costs nothing.
    sf = {};
    for (std::size_t b = 11; b < 21; ++b) sf[b] = PRETAB[b];
    CHECK((lsf_scalefactor_compress(sf, false) == std::tuple<std::size_t, std::uint32_t, bool>{500, 0, true}));
}

TEST(mpeg1_scalefac_compress) {
    Scalefactors sf{};
    CHECK((scalefactor_compress(sf, false, {}) == std::pair<std::size_t, std::uint32_t>{0, 0}));
    for (std::size_t b = 0; b < 21; ++b) sf[b] = b < 11 ? 15 : 7;
    CHECK((scalefactor_compress(sf, false, {}) == std::pair<std::size_t, std::uint32_t>{15, 11 * 4 + 10 * 3}));
    // scfsi on groups 0 and 2 leaves 5 + 5 scalefactors.
    CHECK((scalefactor_compress(sf, false, {true, false, true, false}) == std::pair<std::size_t, std::uint32_t>{15, 5 * 4 + 5 * 3}));
}

// ---- resample.rs ----

TEST(resample_keeps_a_passband_tone_in_place) {
    const std::uint32_t from = 44100;
    const std::uint32_t to = 32000;
    const double f = 1000.0;
    std::vector<double> x(44100);
    for (std::size_t i = 0; i < x.size(); ++i)
        x[i] = std::sin(2.0 * std::numbers::pi * f * static_cast<double>(i) / static_cast<double>(from));
    const auto y = resample(x, from, to, 15000.0);
    CHECK(y.size() == 32000);
    for (std::size_t m = 1000; m < 31000; ++m) {
        const double want = std::sin(2.0 * std::numbers::pi * f * static_cast<double>(m) / static_cast<double>(to));
        CHECK_MSG(std::abs(y[m] - want) < 1e-3, "m=" + std::to_string(m));
    }
}

TEST(resampler_streams_bit_identically) {
    std::vector<double> x(20000);
    for (std::size_t i = 0; i < x.size(); ++i) x[i] = std::round(8000.0 * std::sin(0.05 * static_cast<double>(i)));
    for (const auto [from, to] : {std::pair<std::uint32_t, std::uint32_t>{44100, 32000}, {48000, 16000}, {44100, 22050}}) {
        const auto whole = resample(x, from, to, 7000.0);
        Resampler r(from, to, 7000.0);
        std::vector<double> y;
        std::size_t pos = 0;
        for (std::size_t k = 0; pos < x.size(); ++k) {
            const std::size_t len = std::min<std::size_t>(x.size() - pos, std::array<std::size_t, 5>{0, 1, 33, 577, 4000}[k % 5]);
            const auto part = r.process(std::span(x).subspan(pos, len));
            y.insert(y.end(), part.begin(), part.end());
            pos += len;
        }
        const auto tail = r.finish();
        y.insert(y.end(), tail.begin(), tail.end());
        CHECK(y == whole);
    }
}

// ---- wav.rs ----

std::vector<std::uint8_t> wav(std::uint16_t tag, std::uint16_t ch, std::uint16_t bits, const std::vector<std::uint8_t>& payload) {
    std::vector<std::uint8_t> v;
    const auto str = [&](const char* s) { v.insert(v.end(), s, s + std::strlen(s)); };
    const auto u16 = [&](std::uint32_t x) {
        v.push_back(static_cast<std::uint8_t>(x));
        v.push_back(static_cast<std::uint8_t>(x >> 8));
    };
    const auto u32 = [&](std::uint32_t x) {
        u16(x & 0xFFFF);
        u16(x >> 16);
    };
    str("RIFF");
    u32(0);
    str("WAVEfmt ");
    u32(16);
    u16(tag);
    u16(ch);
    u32(44100);
    u32(44100U * ch * bits / 8);
    u16(static_cast<std::uint32_t>(ch * bits / 8));
    u16(bits);
    str("data");
    u32(static_cast<std::uint32_t>(payload.size()));
    v.insert(v.end(), payload.begin(), payload.end());
    return v;
}

TEST(wav_pcm16_and_24) {
    auto a = parse_wav(wav(1, 1, 16, {0x00, 0x80, 0xff, 0x7f}));
    CHECK((a.channels[0] == std::vector<float>{-32768.0F, 32767.0F}));
    a = parse_wav(wav(1, 1, 24, {0x00, 0x00, 0x80}));
    CHECK((a.channels[0] == std::vector<float>{-32768.0F}));
    a = parse_wav(wav(3, 2, 32, {0, 0, 0, 0x3f, 0, 0, 0x80, 0xbf}));
    CHECK((a.channels[0] == std::vector<float>{16384.0F}));
    CHECK((a.channels[1] == std::vector<float>{-32768.0F}));
}

TEST(wav_errors) {
    const auto err = [](const std::vector<std::uint8_t>& d) -> std::string {
        try {
            parse_wav(d);
        } catch (const Error& e) {
            return e.what();
        }
        return {};
    };
    CHECK(err({'R', 'I', 'F', 'F'}) == "not a RIFF/WAVE file");
    CHECK(err(wav(1, 3, 16, {})) == "3 channels not supported (1 or 2 only)");
    CHECK(err(wav(2, 1, 16, {})) == "unsupported WAV format tag 0x2");
    CHECK(err(wav(1, 1, 12, {})) == "unsupported sample size 12 bits");
}

// ---- encoder.rs ----

/// Walk the frames of a stream: (ID bit, sample-rate field, frame count).
std::tuple<std::uint8_t, std::uint8_t, std::size_t> walk(const std::vector<std::uint8_t>& bytes) {
    std::size_t i = 0;
    std::size_t n = 0;
    std::uint8_t id = 0;
    std::uint8_t srf = 0;
    while (i < bytes.size()) {
        const bool sync = bytes[i] == 0xFF && (bytes[i + 1] & 0xE0) == 0xE0;
        CHECK_MSG(sync, "sync at " + std::to_string(i));
        if (!sync) return {0xFF, 0xFF, 0};
        const std::uint8_t version = (bytes[i + 1] >> 3) & 3;  // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
        CHECK_MSG(version != 1, "reserved version at " + std::to_string(i));
        if (version == 1) return {0xFF, 0xFF, 0};
        id = version & 1;
        const bool lsf = id == 0;
        const std::size_t bi = bytes[i + 2] >> 4;
        const std::uint8_t sf = (bytes[i + 2] >> 2) & 3;
        const std::uint8_t pad = (bytes[i + 2] >> 1) & 1;
        srf = sf;
        constexpr std::array<std::array<std::uint32_t, 3>, 3> rates{
            {{44100, 48000, 32000}, {22050, 24000, 16000}, {11025, 12000, 8000}}};
        const std::size_t table = version == 3 ? 0 : version == 2 ? 1 : 2;
        i += frame_bytes(bitrates(lsf)[bi], rates[table][sf], pad == 1, lsf);
        ++n;
    }
    CHECK(i == bytes.size());
    return {id, srf, n};
}

Audio tone(std::uint32_t fs, double secs) {
    const auto n = static_cast<std::size_t>(static_cast<double>(fs) * secs);
    const auto ch = [&](double f) {
        std::vector<float> v(n);
        for (std::size_t i = 0; i < n; ++i)
            v[i] = to_f32(8000.0 * std::sin(2.0 * std::numbers::pi * f * static_cast<double>(i) / static_cast<double>(fs)));
        return v;
    };
    return Audio{.sample_rate = fs, .channels = {ch(440.0), ch(1250.0)}};
}

Config with(RateMode rate, std::optional<std::uint32_t> out_rate = std::nullopt) {
    Config c;
    c.rate = rate;
    c.out_rate = out_rate;
    return c;
}

TEST(lsf_streams) {
    for (const auto [fs, field] : {std::pair<std::uint32_t, std::uint8_t>{22050, 0}, {24000, 1}, {16000, 2}}) {
        for (const RateMode rate : {RateMode{Cbr{32}}, RateMode{Cbr{160}}, RateMode{Cbr{8}}, RateMode{Vbr{4}}}) {
            const Audio a = tone(fs, 1.0);
            const Encoded e = encode(a, with(rate, fs));
            CHECK(e.sample_rate == fs);
            const auto [id, srf, frames] = walk(e.bytes);
            CHECK(id == 0 && srf == field);
            CHECK(frames == e.frames + 1);  // + tag frame
            CHECK(e.frames == (fs + TOTAL_LAG + 575) / 576);
            const std::string tag(e.bytes.begin() + 4 + 17, e.bytes.begin() + 4 + 21);
            CHECK(tag == (std::holds_alternative<Cbr>(rate) ? "Info" : "Xing"));
        }
    }
}

/// MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples.
TEST(mpeg25_streams) {
    for (const auto [fs, field] : {std::pair<std::uint32_t, std::uint8_t>{11025, 0}, {12000, 1}, {8000, 2}}) {
        for (const RateMode rate : {RateMode{Cbr{8}}, RateMode{Cbr{16}}, RateMode{Cbr{64}}, RateMode{Vbr{4}}}) {
            const Audio stereo = tone(fs, 1.0);
            const Audio mono{.sample_rate = fs, .channels = {stereo.channels[0]}};
            for (const Audio& a : {stereo, mono}) {
                const Encoded e = encode(a, with(rate));
                CHECK(e.sample_rate == fs);
                CHECK(((e.bytes[1] >> 3) & 3) == 0);  // version bits
                const auto [id, srf, frames] = walk(e.bytes);
                CHECK(srf == field);
                CHECK(frames == (fs + TOTAL_LAG + 575) / 576 + 1);  // + tag frame
            }
        }
    }
    // Downsampling to an MPEG-2.5 rate on request.
    const Encoded e = encode(tone(44100, 0.5), with(Cbr{16}, 8000));
    CHECK(e.sample_rate == 8000 && std::get<1>(walk(e.bytes)) == 2);
}

TEST(forced_lsf_resampling) {
    const Audio a = tone(44100, 0.5);
    Encoded e = encode(a, with(Cbr{40}, 24000));
    CHECK(e.sample_rate == 24000 && std::get<0>(walk(e.bytes)) == 0);
    // 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
    bool threw = false;
    try {
        encode(a, with(Cbr{320}, 22050));
    } catch (const Error&) {
        threw = true;
    }
    CHECK(threw);
    e = encode(a, with(Cbr{8}));
    CHECK(std::get<0>(walk(e.bytes)) == 0);
    // Defaults (DESIGN §12): 32 kbps stereo → 16 kHz, V7 → 24 kHz, 22.05 kHz input at 64 kbps stays.
    e = encode(a, with(Cbr{32}));
    CHECK(e.sample_rate == 16000 && e.lowpass == 5500.0);
    e = encode(a, with(Vbr{7}));
    CHECK(e.sample_rate == 24000 && e.lowpass == 11000.0);
    e = encode(tone(22050, 0.5), with(Cbr{64}));
    CHECK(e.sample_rate == 22050 && e.lowpass == 9000.0);
    // MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate.
    e = encode(a, with(Cbr{128}));
    CHECK(e.sample_rate == 32000 && std::get<0>(walk(e.bytes)) == 1);
    e = encode(a, with(Cbr{192}));
    CHECK(e.sample_rate == 44100 && std::get<0>(walk(e.bytes)) == 1);
}

// Non-finite and absurdly loud samples encode exactly like their sanitized values.
TEST(clamps_non_finite_samples) {
    constexpr float inf = std::numeric_limits<float>::infinity();
    const std::vector<std::tuple<std::size_t, float, float>> bad = {{1000, inf, SAMPLE_LIMIT},
                                                                     {5000, -inf, -SAMPLE_LIMIT},
                                                                     {9000, std::numeric_limits<float>::quiet_NaN(), 0.0f},
                                                                     {13000, 1e30f, SAMPLE_LIMIT},
                                                                     {17000, -3e6f, -SAMPLE_LIMIT}};
    for (const RateMode rate : {RateMode{Vbr{2}}, RateMode{Cbr{64}}, RateMode{Cbr{320}}}) {
        Audio dirty = tone(44100, 0.5);
        Audio clean = tone(44100, 0.5);
        for (const auto& [at, raw, want] : bad) {
            dirty.channels[at % 2][at] = raw;
            clean.channels[at % 2][at] = want;
        }
        CHECK(encode(dirty, with(rate)).bytes == encode(clean, with(rate)).bytes);
        CHECK(std::isinf(dirty.channels[0][1000]));
    }
}

TEST(mpeg1_stream_walks) {
    for (const std::uint32_t fs : {44100U, 48000U, 32000U}) {
        for (const RateMode rate : {RateMode{Cbr{320}}, RateMode{Cbr{192}}, RateMode{Vbr{0}}, RateMode{Vbr{2}}}) {
            const Encoded e = encode(tone(fs, 1.0), with(rate, fs));
            const auto [id, srf, frames] = walk(e.bytes);
            CHECK(id == 1 && srf == *sample_rate_index(fs));
            CHECK(frames == e.frames + 1);
            CHECK(e.frames == (fs + TOTAL_LAG + 1151) / 1152);
            CHECK(std::string(e.bytes.begin() + 36 + 120, e.bytes.begin() + 36 + 129) == "LAMECpp  ");
        }
    }
}

// ---- streaming ----

/// Tones with clicks every 0.3 s (short blocks) and a silent stretch.
Audio clicky(std::uint32_t fs, std::size_t n) {
    Audio a{.sample_rate = fs, .channels = {}};
    for (const double f : {440.0, 1250.0}) {
        std::vector<float> v(n);
        for (std::size_t i = 0; i < n; ++i) {
            if (i > fs / 2 && i < fs) continue;
            const double click = i % (fs * 3 / 10) < 40 ? 20000.0 : 0.0;
            v[i] = to_f32(6000.0 * std::sin(2.0 * std::numbers::pi * f * static_cast<double>(i) / static_cast<double>(fs)) + click);
        }
        a.channels.push_back(std::move(v));
    }
    return a;
}

/// Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes as
/// one call: resampling, LSF, mono downmix, attacks across piece boundaries, no tag, mono input.
TEST(streaming_matches_whole) {
    const std::uint32_t fs = 44100;
    const std::size_t n = fs * 3 / 2;
    const Audio stereo = clicky(fs, n);
    struct Case {
        RateMode rate;
        ChannelMode mode;
        bool tag;
        bool mono_input;
    };
    const std::vector<Case> cases{{Vbr{2}, ChannelMode::Joint, true, false},  {Cbr{128}, ChannelMode::Joint, true, false},
                                  {Cbr{32}, ChannelMode::Joint, true, false}, {Vbr{7}, ChannelMode::Mono, true, false},
                                  {Cbr{320}, ChannelMode::Stereo, false, false}, {Vbr{2}, ChannelMode::Joint, true, true}};
    std::mt19937 rng(12345);
    constexpr std::array<std::size_t, 7> sizes{0, 1, 575, 577, 1152, 4000, 30000};
    for (const Case& c : cases) {
        Config cfg;
        cfg.rate = c.rate;
        cfg.channel_mode = c.mode;
        cfg.write_tag = c.tag;
        Audio audio = stereo;
        if (c.mono_input) audio.channels.pop_back();
        const Encoded whole = encode(audio, cfg);
        for (int round = 0; round < 2; ++round) {
            StreamEncoder s(fs, audio.channels.size(), cfg);
            std::vector<std::uint8_t> out;
            std::size_t pos = 0;
            while (pos < n) {
                const std::size_t len = std::min(n - pos, sizes[rng() % sizes.size()]);
                const std::span<const float> l = std::span(audio.channels[0]).subspan(pos, len);
                const std::span<const float> r =
                    c.mono_input ? std::span<const float>{} : std::span<const float>(audio.channels[1]).subspan(pos, len);
                const auto part = s.encode(l, r);
                out.insert(out.end(), part.begin(), part.end());
                pos += len;
            }
            CHECK(!s.tag_frame());
            const auto tail = s.finish();
            out.insert(out.end(), tail.begin(), tail.end());
            const auto tag = s.tag_frame();
            CHECK(tag.has_value() == c.tag);
            if (tag) std::copy(tag->begin(), tag->end(), out.begin());
            CHECK_MSG(out == whole.bytes, std::to_string(out.size()) + " vs " + std::to_string(whole.bytes.size()));
            CHECK(s.stats().frames == whole.frames);
            CHECK(s.stats().bytes == whole.bytes.size());
            CHECK(s.stats().sample_rate == whole.sample_rate);
            CHECK(s.finished());
        }
        // The expected coded rates: 128 kbps resampled to 32 kHz, 32 kbps as LSF at 16 kHz.
        if (std::holds_alternative<Cbr>(c.rate) && std::get<Cbr>(c.rate).kbps == 128) CHECK(whole.sample_rate == 32000);
        if (std::holds_alternative<Cbr>(c.rate) && std::get<Cbr>(c.rate).kbps == 32) CHECK(whole.sample_rate == 16000);
    }
}

/// Bytes come out while encoding, not only at the end.
TEST(streaming_emits_early) {
    Config cfg;
    cfg.rate = Cbr{64};
    StreamEncoder s(22050, 1, cfg);
    std::vector<float> second(22050);
    for (std::size_t i = 0; i < second.size(); ++i) second[i] = to_f32(8000.0 * std::sin(static_cast<double>(i) * 0.1));
    std::size_t early = 0;
    for (int i = 0; i < 5; ++i) early += s.encode(second).size();
    const std::size_t rest = s.finish().size();
    CHECK(early > 4 * 8000 * 4 / 5);  // ≈ 64 kbps × 5 s, minus what is still held
    CHECK(early + rest == s.stats().bytes);
}

TEST(streaming_errors) {
    const auto err = [](std::uint32_t fs, std::size_t ch, const Config& cfg) -> std::string {
        try {
            StreamEncoder s(fs, ch, cfg);
        } catch (const Error& e) {
            return e.what();
        }
        return {};
    };
    const auto batch_err = [](std::uint32_t fs, std::size_t ch, const Config& cfg) -> std::string {
        try {
            encode(Audio{.sample_rate = fs, .channels = std::vector<std::vector<float>>(ch, std::vector<float>(10))}, cfg);
        } catch (const Error& e) {
            return e.what();
        }
        return {};
    };
    for (const auto& [fs, ch, cfg] : {std::tuple{11000U, std::size_t{1}, Config{}}, std::tuple{44100U, std::size_t{3}, Config{}},
                                      std::tuple{44100U, std::size_t{0}, Config{}}, std::tuple{44100U, std::size_t{2}, with(Cbr{100})},
                                      std::tuple{44100U, std::size_t{2}, with(Vbr{10})},
                                      std::tuple{22050U, std::size_t{2}, with(Cbr{320}, 22050)},
                                      std::tuple{22050U, std::size_t{2}, with(Vbr{2}, 32000)}}) {
        const std::string e = err(fs, ch, cfg);
        CHECK(!e.empty());
        CHECK_MSG(e == batch_err(fs, ch, cfg), e);
    }
    StreamEncoder s(44100, 2, Config{});
    const std::vector<float> a(10);
    const std::vector<float> b(9);
    bool threw = false;
    try {
        s.encode(a, b);
    } catch (const std::invalid_argument&) {
        threw = true;
    }
    CHECK(threw);
    s.finish();
    threw = false;
    try {
        s.finish();
    } catch (const std::logic_error&) {
        threw = true;
    }
    CHECK(threw);
}

// ---- ffi.rs ----

TEST(c_abi) {
    const Audio a = tone(44100, 0.3);
    const std::size_t n = a.size();
    float* l = mp3_alloc_f32(n);
    float* r = mp3_alloc_f32(n);
    std::copy(a.channels[0].begin(), a.channels[0].end(), l);
    std::copy(a.channels[1].begin(), a.channels[1].end(), r);
    CHECK(mp3_encode(l, r, n, 44100, 0, 128, 0) == 0);
    const std::vector<std::uint8_t> got(mp3_result_ptr(), mp3_result_ptr() + mp3_result_len());
    CHECK(got == encode(a, with(Cbr{128})).bytes);
    CHECK(mp3_encode(l, nullptr, n, 11000, 1, 2, 0) == 1);
    const std::string msg(mp3_result_ptr(), mp3_result_ptr() + mp3_result_len());
    CHECK(msg.starts_with("sample rate 11000 Hz not supported"));
    mp3_free_f32(l, n);
    mp3_free_f32(r, n);
}

TEST(c_abi_stream) {
    const Audio a = tone(44100, 0.7);
    const std::size_t n = a.size();
    mp3_stream* s = mp3_stream_create(44100, 2, 1, 2, 0);
    CHECK(s != nullptr);
    if (s == nullptr) return;
    std::vector<std::uint8_t> out;
    const auto take = [&] { out.insert(out.end(), mp3_stream_result_ptr(s), mp3_stream_result_ptr(s) + mp3_stream_result_len(s)); };
    CHECK(mp3_stream_tag_frame(s) == 1);  // before finish
    for (std::size_t pos = 0; pos < n; pos += 3000) {
        const std::size_t len = std::min<std::size_t>(3000, n - pos);
        CHECK(mp3_stream_encode(s, a.channels[0].data() + pos, a.channels[1].data() + pos, len) == 0);
        take();
    }
    CHECK(mp3_stream_encode(s, nullptr, nullptr, 0) == 0);
    CHECK(mp3_stream_result_len(s) == 0);
    CHECK(mp3_stream_encode(s, a.channels[0].data(), nullptr, 10) == 1);  // stereo needs right
    CHECK(mp3_stream_finish(s) == 0);
    take();
    CHECK(mp3_stream_finish(s) == 1);
    CHECK(mp3_stream_tag_frame(s) == 0);
    const std::vector<std::uint8_t> tag(mp3_stream_result_ptr(s), mp3_stream_result_ptr(s) + mp3_stream_result_len(s));
    CHECK(!tag.empty());
    std::copy(tag.begin(), tag.end(), out.begin());
    CHECK(out == encode(a, with(Vbr{2})).bytes);
    mp3_stream_free(s);
    mp3_stream_free(nullptr);

    CHECK(mp3_stream_create(11000, 1, 1, 2, 0) == nullptr);
    const std::string msg(mp3_result_ptr(), mp3_result_ptr() + mp3_result_len());
    CHECK(msg.starts_with("sample rate 11000 Hz not supported"));
    CHECK(mp3_stream_create(44100, 3, 1, 2, 0) == nullptr);
}

}  // namespace

int main() {
    int failed_tests = 0;
    for (const auto& t : registry()) {
        const int before = failures;
        try {
            t.fn();
        } catch (const std::exception& e) {
            ++failures;
            std::fprintf(stderr, "  exception: %s\n", e.what());
        }
        const bool ok = failures == before;
        failed_tests += ok ? 0 : 1;
        std::printf("test %s ... %s\n", t.name, ok ? "ok" : "FAILED");
    }
    std::printf("\n%zu tests, %d failed\n", registry().size(), failed_tests);
    return failed_tests == 0 ? 0 : 1;
}
