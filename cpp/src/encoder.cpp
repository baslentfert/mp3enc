#include "encoder.hpp"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <limits>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include "bands.hpp"
#include "bitstream.hpp"
#include "blockswitch.hpp"
#include "filterbank.hpp"
#include "mdct.hpp"
#include "psy.hpp"
#include "quantize.hpp"
#include "reservoir.hpp"
#include "resample.hpp"
#include "tuning.hpp"
#include "util.hpp"
#include "xing.hpp"

namespace mp3enc {

namespace {

/// Decoder delay that ffmpeg adds to the LAME start padding.
constexpr std::size_t DECODER_DELAY = 529;
/// Rust std::f64::consts::FRAC_1_SQRT_2.
constexpr double FRAC_1_SQRT_2 = 0.707106781186547524400844362104849039;

double default_lowpass(const RateMode& rate, std::size_t nch) {
    if (const auto* c = std::get_if<Cbr>(&rate)) {
        const std::uint32_t per_ch = nch == 2 ? c->kbps / 2 : c->kbps;
        if (per_ch <= 48) return 15000.0;
        if (per_ch <= 56) return 15600.0;
        if (per_ch <= 64) return 17000.0;
        if (per_ch <= 80) return 17500.0;
        if (per_ch <= 96) return 18600.0;
        if (per_ch <= 112) return 19400.0;
        if (per_ch <= 159) return 19700.0;
        return 20500.0;
    }
    constexpr std::array<double, 10> vbr{19500.0, 19000.0, 18500.0, 18000.0, 17500.0,
                                         16500.0, 15600.0, 14800.0, 12500.0, 11000.0};
    return vbr[std::min<std::uint32_t>(std::get<Vbr>(rate).quality, 9)];
}

/// MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12); nullopt = MPEG-1.
std::optional<std::pair<std::uint32_t, double>> lsf_choice(const RateMode& rate, std::size_t coded_ch) {
    const Tuning& tn = tuning();
    if (const auto* c = std::get_if<Cbr>(&rate)) {
        const std::uint32_t per_ch = coded_ch == 2 ? c->kbps / 2 : c->kbps;
        if (static_cast<double>(per_ch) > tn.lsf_kbps) return std::nullopt;
        if (per_ch <= 8) return std::pair{16000U, 4000.0};
        if (per_ch <= 16) return std::pair{16000U, 5500.0};
        if (per_ch <= 24) return std::pair{16000U, 7000.0};
        if (per_ch <= 32) return std::pair{22050U, 9000.0};
        return std::pair{24000U, 11000.0};
    }
    const std::uint32_t v = std::get<Vbr>(rate).quality;
    if (static_cast<double>(v) < tn.lsf_vbr) return std::nullopt;
    return v >= 9 ? std::pair{16000U, 7000.0} : std::pair{24000U, 11000.0};
}

bool contains_rate(const std::array<std::uint32_t, 15>& rates, std::uint32_t kbps) {
    return std::find(rates.begin(), rates.end(), kbps) != rates.end() && kbps != 0;
}

/// Coded sample rate and lowpass chosen for an input rate (DESIGN §0, §12).
std::pair<std::uint32_t, double> choose_rate(std::uint32_t fs_in, const Config& cfg, std::size_t coded_ch) {
    const Tuning& tn = tuning();
    const double lp_default = default_lowpass(cfg.rate, coded_ch) * tn.lp_scale;
    const double lp = cfg.lowpass.value_or(lp_default);
    if (cfg.out_rate) {
        const std::uint32_t r = *cfg.out_rate;
        if (!sample_rate_index(r) || r > fs_in)
            throw Error("cannot encode " + std::to_string(fs_in) + " Hz input at " + std::to_string(r) + " Hz");
        return {r, lp};
    }
    if (!sample_rate_index(fs_in)) return {fs_in, lp};  // rejected by the StreamEncoder constructor with a clear message
    // Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
    if (const auto choice = lsf_choice(cfg.rate, coded_ch)) {
        const auto [r, lsf_lp] = *choice;
        const double l = cfg.lowpass.value_or(lsf_lp);
        if (fs_in > r) return {r, l};
        if (fs_in <= 24000) return {fs_in, l};
    }
    // CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
    if (const auto* c = std::get_if<Cbr>(&cfg.rate)) {
        const std::uint32_t kbps = c->kbps;
        const bool in_mpeg1 = contains_rate(bitrates(false), kbps);
        const bool in_lsf = contains_rate(bitrates(true), kbps);
        if (!in_mpeg1 && in_lsf && fs_in > 24000) {
            const std::uint32_t r = kbps >= 144 ? 24000 : 16000;
            return {r, fmin(lp, 0.98 * static_cast<double>(r) / 2.0)};
        }
        if (!in_lsf && in_mpeg1 && fs_in < 32000)
            throw Error(std::to_string(kbps) + " kbps needs a sample rate of 32 kHz or more");
    }
    if (fs_in > 32000 && lp <= tn.resample_lp) return {32000, lp};
    return {fs_in, lp};
}

/// Frame index printed by the MP3_DBG_FRAME debug output (as in the Rust encoder).
std::optional<std::size_t> debug_frame() {
    static const std::optional<std::size_t> f = []() -> std::optional<std::size_t> {
        const char* v = std::getenv("MP3_DBG_FRAME");
        if (v == nullptr || *v == '\0') return std::nullopt;
        std::size_t n = 0;
        for (const char* p = v; *p != '\0'; ++p) {
            if (*p < '0' || *p > '9') return std::nullopt;
            n = n * 10 + static_cast<std::size_t>(*p - '0');
        }
        return n;
    }();
    return f;
}

std::string db_list(const std::vector<double>& v) {
    std::string s;
    for (const double x : v) {
        std::array<char, 32> buf{};
        std::snprintf(buf.data(), buf.size(), "%.1f", 10.0 * std::log10(x + 1e-30));
        if (!s.empty()) s += ' ';
        s += buf.data();
    }
    return s;
}

/// scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused).
void apply_scfsi(FrameGranules& coded) {
    for (std::size_t ch = 0; ch < coded[1].size() && ch < coded[0].size(); ++ch) coded[1][ch].apply_scfsi(coded[0][ch]);
}

/// Input is processed in pieces of at most this many samples, so the buffers stay small however
/// much is passed at once.
constexpr std::size_t CHUNK = std::size_t{1} << 16;
/// PCM is dropped in steps of at least this many samples.
constexpr std::size_t TRIM_STEP = 16384;

}  // namespace

// Frame-loop state shared with StreamEncoder::Impl (outside the anonymous namespace because
// Impl has external linkage).
struct ChannelState {
    Analysis fb;
    Subbands prev_sb{};
    PsyState psy;
};

/// CBR frame sizes with the padding accumulator.
struct CbrFrames {
    std::uint32_t kbps;
    std::uint32_t fs;
    std::uint32_t rem;
    bool lsf;

    bool next() {
        const std::uint32_t k = lsf ? 72'000 : 144'000;
        rem += (k * kbps) % fs;
        if (rem >= fs) {
            rem -= fs;
            return true;
        }
        return false;
    }
};

struct StreamEncoder::Impl {
    Config cfg;
    std::size_t in_ch = 0;
    /// Coded sample rate, its table index and channel count.
    std::uint32_t fs = 0;
    std::size_t sr = 0;
    std::size_t nch = 0;
    Mode mode = Mode::Mono;
    /// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    bool lsf = false;
    std::size_t ngr = 0;
    std::size_t spf = 0;
    const std::array<std::uint32_t, 15>* rates = nullptr;
    std::size_t resv_max = 0;
    std::optional<std::size_t> cbr_index;
    std::size_t side_bytes = 0;
    double lowpass = 0.0;
    std::optional<Layouts> layouts;
    std::optional<Mdct> mdct;
    std::optional<Psy> psy;

    /// One resampler per input channel (resampling happens before the mono downmix).
    std::vector<Resampler> resamplers;
    /// Coded-rate PCM (int16 units) from absolute sample `buf_base` on; `avail` samples so far.
    std::vector<std::vector<double>> buf;
    std::size_t buf_base = 0;
    std::size_t avail = 0;
    std::vector<SegmentEnergies> energies;
    std::vector<ChannelState> chans;
    std::uint8_t prev_type = 0;
    std::optional<CbrFrames> cbr;
    std::uint32_t min_kbps = std::numeric_limits<std::uint32_t>::max();
    std::optional<StreamWriter> writer;
    std::optional<std::size_t> tag_index;
    std::size_t tag_len = 0;
    /// Placeholder frame 0 (header + zeros) written at the start of the stream.
    std::vector<std::uint8_t> tag_placeholder;

    std::size_t frames_done = 0;
    /// Set by finish(): the total number of audio frames.
    std::optional<std::size_t> n_frames;
    std::size_t emitted = 0;
    /// CRC-16 of the emitted bytes after the tag frame.
    std::uint16_t music_crc = 0;

    Impl(std::uint32_t fs_in, std::size_t channels, const Config& config);
    void append(std::span<const float> left, std::span<const float> right);
    void append_coded(std::vector<std::vector<float>> x);
    void encode_frames();
    void encode_frame(std::size_t k);
    void trim();
    std::vector<std::uint8_t> drain();
    [[nodiscard]] std::vector<std::uint8_t> tag_frame() const;
};

StreamEncoder::Impl::Impl(std::uint32_t fs_in, std::size_t channels, const Config& config) : cfg(config), in_ch(channels) {
    const Tuning& tn = tuning();
    // Coded sample rate and lowpass (DESIGN §0, §12); errors in the same order as always.
    const std::size_t coded_ch = (channels == 1 || cfg.channel_mode == ChannelMode::Mono) ? 1 : 2;
    const auto [to, lp] = choose_rate(fs_in, cfg, coded_ch);
    fs = to;
    const auto sr_opt = sample_rate_index(fs);
    if (!sr_opt)
        throw Error("sample rate " + std::to_string(fs) +
                    " Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000;"
                    " MPEG-2.5: 8000, 11025, 12000)");
    sr = *sr_opt;
    if (channels == 0 || channels > 2) throw Error(std::to_string(channels) + " channels not supported (1 or 2 only)");
    lsf = sr >= 3;
    ngr = lsf ? 1 : 2;
    spf = 576 * ngr;
    rates = &bitrates(lsf);
    resv_max = lsf ? RESV_MAX_LSF : RESV_MAX;
    if (const auto* c = std::get_if<Cbr>(&cfg.rate)) {
        const auto it = std::find_if(rates->begin(), rates->end(), [&](std::uint32_t b) { return b == c->kbps && b != 0; });
        if (it == rates->end())
            throw Error("invalid bitrate " + std::to_string(c->kbps) + " kbps at " + std::to_string(fs) + " Hz");
        cbr_index = static_cast<std::size_t>(it - rates->begin());
    } else if (const std::uint32_t v = std::get<Vbr>(cfg.rate).quality; v > 9) {
        throw Error("invalid VBR quality " + std::to_string(v) + " (0..9)");
    }
    if (to != fs_in) {
        const double cutoff = fmin(lp, 15500.0 * static_cast<double>(to) / 32000.0);
        resamplers.assign(channels, Resampler(fs_in, to, cutoff));
    }

    if (channels == 2 && cfg.channel_mode != ChannelMode::Mono)
        mode = cfg.channel_mode == ChannelMode::Stereo ? Mode::Stereo : Mode::Joint;
    nch = mode == Mode::Mono ? 1 : 2;
    side_bytes = side_info_bytes(nch, lsf);
    lowpass = fmin(lp, 0.98 * static_cast<double>(fs) / 2.0);
    layouts.emplace(sr, fs);
    mdct.emplace(fs, lowpass, layouts->sfb_short);
    double q_db = 0.0;
    double ath = 0.0;
    if (const auto* c = std::get_if<Cbr>(&cfg.rate)) {
        q_db = tn.cbr_q;
        // CBR: the ATH drops at high rates (spare bits go to quiet passages and bands).
        ath = tn.ath_at(static_cast<double>(c->kbps) / static_cast<double>(nch));
    } else {
        const std::size_t v = std::get<Vbr>(cfg.rate).quality;
        q_db = lsf ? VBR_Q_DB_LSF[v] + tn.vbr_base + 15.5 + tn.lsf_q : VBR_Q_DB[v] + tn.vbr_base + 15.5;
        // VBR: a per-level offset (the bits are paid for by a higher Q_DB, which only pays off at V0–V2).
        ath = tn.ath + VBR_ATH_DELTA[v];
    }
    psy.emplace(*layouts, q_db, ath);

    buf.resize(nch);
    energies.resize(nch);
    chans.resize(nch);
    if (cbr_index) cbr = CbrFrames{.kbps = (*rates)[*cbr_index], .fs = fs, .rem = 0, .lsf = lsf};

    // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
    if (cfg.write_tag) {
        std::size_t i = cbr_index.value_or(9);
        while (frame_bytes(rates->at(i), fs, false, lsf) < 4 + side_bytes + TAG_BYTES) ++i;
        tag_index = i;
        tag_len = frame_bytes((*rates)[i], fs, false, lsf);
    }
    writer.emplace(tag_len, resv_max);
    if (tag_index) {
        const auto hdr = header(*tag_index, sr, false, mode, 0);
        std::copy(hdr.begin(), hdr.end(), writer->out.begin());
        tag_placeholder = writer->out;
    }
}

void StreamEncoder::Impl::append(std::span<const float> left, std::span<const float> right) {
    // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer:
    // NaN becomes 0, everything else is clamped to ±SAMPLE_LIMIT (comparisons in float).
    const auto clean = [](std::span<const float> c) {
        std::vector<float> out(c.size());
        std::transform(c.begin(), c.end(), out.begin(), [](float s) {
            return std::isnan(s) ? 0.0f : std::clamp(s, -SAMPLE_LIMIT, SAMPLE_LIMIT);
        });
        return out;
    };
    std::vector<std::vector<float>> x;
    x.push_back(clean(left));
    if (in_ch == 2) x.push_back(clean(right));
    // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer frequency
    // resolution, less overhead per second).
    if (!resamplers.empty()) {
        for (std::size_t c = 0; c < x.size(); ++c) {
            const std::vector<double> in(x[c].begin(), x[c].end());
            const std::vector<double> y = resamplers[c].process(in);
            x[c].resize(y.size());
            std::transform(y.begin(), y.end(), x[c].begin(), to_f32);
        }
    }
    append_coded(std::move(x));
}

void StreamEncoder::Impl::append_coded(std::vector<std::vector<float>> x) {
    const std::size_t n = x[0].size();
    if (in_ch == 2 && nch == 1) {
        auto& m = buf[0];
        m.reserve(m.size() + n);
        for (std::size_t i = 0; i < n; ++i) m.push_back((static_cast<double>(x[0][i]) + static_cast<double>(x[1][i])) / 2.0);
    } else {
        for (std::size_t ch = 0; ch < nch; ++ch) buf[ch].insert(buf[ch].end(), x[ch].begin(), x[ch].end());
    }
    avail += n;
}

/// Drops PCM and energies that no later frame reads.
void StreamEncoder::Impl::trim() {
    const std::size_t g = ngr * frames_done;
    // Attack detection of granule g reads segments 3g−2 on.
    const std::size_t first_seg = 3 * g >= 2 ? 3 * g - 2 : 0;
    for (SegmentEnergies& e : energies) e.drop_before(first_seg);
    // The filterbank reads from 576·g on; the next segment's high-pass looks two samples back.
    const std::int64_t next_seg = SegmentEnergies::seg_start(energies[0].end()) - 2;
    const std::int64_t keep = std::min({static_cast<std::int64_t>(avail), static_cast<std::int64_t>(576 * g), next_seg});
    if (keep > 0 && static_cast<std::size_t>(keep) >= buf_base + TRIM_STEP) {
        const std::size_t drop = static_cast<std::size_t>(keep) - buf_base;
        for (auto& b : buf) b.erase(b.begin(), b.begin() + static_cast<std::ptrdiff_t>(drop));
        buf_base += drop;
    }
}

/// Encodes every frame whose input (incl. the look-ahead attack detection needs) is in, or,
/// after finish, every remaining frame.
void StreamEncoder::Impl::encode_frames() {
    for (;;) {
        if (n_frames) {
            if (frames_done >= *n_frames) break;
        } else if (avail < spf * (frames_done + 1) + 160) {
            break;
        }
        encode_frame(frames_done);
        ++frames_done;
        trim();
    }
}

/// Takes the final bytes from the writer and keeps the music CRC.
std::vector<std::uint8_t> StreamEncoder::Impl::drain() {
    std::vector<std::uint8_t> out = writer->take(n_frames.has_value());
    const std::size_t skip = tag_len > emitted ? std::min(out.size(), tag_len - emitted) : 0;
    music_crc = crc16_arc(std::span(out).subspan(skip), music_crc);
    emitted += out.size();
    return out;
}

void StreamEncoder::Impl::encode_frame(std::size_t k) {
    const Tuning& tn = tuning();
    const Layouts& lay = *layouts;
    const auto dbg = debug_frame();

    constexpr double scale = 1.0 / 32768.0;
    std::array<double, 576> pcm_buf{};
    using Spec = std::array<double, 576>;
    // Analysis and psychoacoustics for all granules of the frame.
    std::array<std::array<Spec, 2>, 2> xr{};  // [gr][ch]
    std::array<std::vector<BandStats>, 2> stats;
    std::array<std::uint8_t, 2> bt{};
    for (std::size_t gr = 0; gr < ngr; ++gr) {
        const std::size_t g = ngr * k + gr;
        // Segments up to 3(g+1)+3 for the look-ahead of the next granule.
        for (std::size_t ch = 0; ch < nch; ++ch) energies[ch].ensure(3 * (g + 1) + 3, buf[ch], buf_base, avail);
        bt[gr] = block_type(prev_type, attack(energies, g), attack(energies, g + 1));
        prev_type = bt[gr];
        for (std::size_t ch = 0; ch < nch; ++ch) {
            ChannelState& st = chans[ch];
            const auto& src = buf[ch];
            for (std::size_t i = 0; i < 576; ++i) {
                const std::size_t j = 576 * g + i;
                pcm_buf[i] = j < avail ? src[j - buf_base] * scale : 0.0;
            }
            Subbands sb{};
            st.fb.granule(pcm_buf, sb);
            mdct->transform(st.prev_sb, sb, bt[gr], xr[gr][ch]);
            st.prev_sb = sb;
            stats[gr].push_back(psy->analyze(st.psy, lay.for_block(bt[gr]), xr[gr][ch]));
            if (dbg == k) {
                const BandStats& s = stats[gr].back();
                std::fprintf(stderr, "gr%zu ch%zu bt%u\n  en   %s\n  xmin %s\n", gr, ch, static_cast<unsigned>(bt[gr]),
                             db_list(s.en).c_str(), db_list(s.xmin).c_str());
            }
        }
    }
    // Stereo decision (per frame).
    bool ms = false;
    if (mode == Mode::Joint) {
        double pe_lr = 0.0;
        double pe_ms = 0.0;
        std::array<std::vector<double>, 2> xmin_ms;
        auto xr_ms = xr;
        for (std::size_t gr = 0; gr < ngr; ++gr) {
            const Layout& layout = lay.for_block(bt[gr]);
            const BandStats& l = stats[gr][0];
            const BandStats& r = stats[gr][1];
            xmin_ms[gr].resize(std::min(l.xmin.size(), r.xmin.size()));
            for (std::size_t b = 0; b < xmin_ms[gr].size(); ++b) xmin_ms[gr][b] = fmin(l.xmin[b], r.xmin[b]);
            for (std::size_t i = 0; i < 576; ++i) {
                const double a = xr[gr][0][i];
                const double b = xr[gr][1][i];
                xr_ms[gr][0][i] = (a + b) * FRAC_1_SQRT_2;
                xr_ms[gr][1][i] = (a - b) * FRAC_1_SQRT_2;
            }
            for (std::size_t ch = 0; ch < 2; ++ch) {
                pe_lr += perceptual_entropy(layout, stats[gr][ch].en, stats[gr][ch].xmin);
                const auto en = band_energies(layout, xr_ms[gr][ch]);
                pe_ms += perceptual_entropy(layout, en, xmin_ms[gr]);
            }
        }
        if (pe_ms < tn.ms_bias * pe_lr) {
            ms = true;
            xr = xr_ms;
            for (std::size_t gr = 0; gr < ngr; ++gr)
                for (BandStats& s : stats[gr]) s.xmin = xmin_ms[gr];
        }
    }

    // Rate control.
    const std::size_t r = writer->available();
    FrameGranules coded(ngr);
    std::size_t bitrate_index = 0;
    bool padding = false;
    std::size_t slot = 0;
    if (cbr) {
        padding = cbr->next();
        bitrate_index = cbr_index.value();
        slot = frame_bytes(cbr->kbps, fs, padding, lsf) - 4 - side_bytes;
        const std::int64_t mean_gr = 8 * static_cast<std::int64_t>(slot) / static_cast<std::int64_t>(ngr);
        auto resv_bits = 8 * static_cast<std::int64_t>(r);
        for (std::size_t gr = 0; gr < ngr; ++gr) {
            const bool last = gr + 1 == ngr;
            const Layout& layout = lay.for_block(bt[gr]);
            std::vector<Quantizer> qs;
            qs.reserve(nch);
            for (std::size_t ch = 0; ch < nch; ++ch)
                qs.emplace_back(layout, bt[gr], lay.sfb_long, xr[gr][ch], stats[gr][ch].xmin);
            std::vector<std::pair<Params, std::int64_t>> ideal;
            ideal.reserve(nch);
            for (Quantizer& q : qs) {
                Params p = q.ideal();
                const auto b = q.bits(p);
                if (!b) throw std::logic_error("ideal parameters overflow");
                ideal.emplace_back(p, static_cast<std::int64_t>(*b));
            }
            std::int64_t need = 0;
            for (const auto& x : ideal) need += x.second;
            const double factor = last ? 1.0 : tn.resv_frac;
            // The last granule keeps 8 bits back for the byte padding at the end of the frame.
            const std::int64_t grant =
                std::min(need, mean_gr + as_int<std::int64_t>(factor * static_cast<double>(resv_bits)) - (last ? 8 : 0));
            std::vector<std::int64_t> budgets;
            budgets.reserve(nch);
            for (const auto& x : ideal)
                budgets.push_back(std::min<std::int64_t>(need <= grant ? x.second : grant * x.second / std::max<std::int64_t>(need, 1), 4095));
            const std::int64_t over = resv_bits + mean_gr - need - 8 * static_cast<std::int64_t>(resv_max);
            std::int64_t used = 0;
            for (std::size_t ch = 0; ch < nch; ++ch) {
                Quantizer& q = qs[ch];
                const auto& [p0, b] = ideal[ch];
                Params p;
                if (b > budgets[ch]) {
                    // Rust `as u32` keeps the low 32 bits (a negative budget becomes huge).
                    const auto budget = static_cast<std::uint32_t>(budgets[ch]);
                    const Params f = q.fit(p0, budget);
                    p = q.outer_loop(f, budget);
                } else if (over > 0) {
                    p = q.fill(p0, static_cast<std::uint32_t>(std::min<std::int64_t>(b + over / static_cast<std::int64_t>(nch), 4095)));
                } else {
                    p = p0;
                }
                Coded c = q.finish(p);
                if (dbg == k) {
                    std::string sf = "[";
                    for (std::size_t i = 0; i < 21; ++i) sf += (i ? ", " : "") + std::to_string(p.sf[i]);
                    sf += ']';
                    std::fprintf(stderr,
                                 "RC gr%zu ch%zu resv=%lld need=%lld grant=%lld over=%lld ideal_gg=%d ideal_bits=%lld "
                                 "budget=%lld final_gg=%d bits=%u sf=%s\n",
                                 gr, ch, static_cast<long long>(resv_bits), static_cast<long long>(need),
                                 static_cast<long long>(grant), static_cast<long long>(over), p0.gg,
                                 static_cast<long long>(b), static_cast<long long>(budgets[ch]), p.gg,
                                 c.part2_3_length(), sf.c_str());
                }
                used += c.part2_3_length();
                coded[gr].push_back(c);
            }
            resv_bits += mean_gr - used;
        }
        if (!lsf) apply_scfsi(coded);
    } else {
        const std::size_t s_max = frame_bytes((*rates)[14], fs, false, lsf) - 4 - side_bytes;
        const auto max_bits = static_cast<std::uint32_t>(std::min<std::size_t>(8 * (s_max + r) / (ngr * nch), 4095));
        for (std::size_t gr = 0; gr < ngr; ++gr) {
            const Layout& layout = lay.for_block(bt[gr]);
            for (std::size_t ch = 0; ch < nch; ++ch) {
                Quantizer q(layout, bt[gr], lay.sfb_long, xr[gr][ch], stats[gr][ch].xmin);
                const Params ideal = q.ideal();
                Params p = q.fit(ideal, max_bits);
                // Outer loop only when the budget forced a coarser gain than the ideal.
                if (p.gg != ideal.gg) p = q.outer_loop(p, max_bits);
                coded[gr].push_back(q.finish(p));
            }
        }
        if (!lsf) apply_scfsi(coded);
        std::size_t bits = 0;
        for (const auto& g : coded)
            for (const Coded& c : g) bits += c.part2_3_length();
        const std::size_t bytes = (bits + 7) / 8;
        std::optional<std::size_t> found;
        for (std::size_t i = 1; i <= 14; ++i) {
            if (frame_bytes((*rates)[i], fs, false, lsf) - 4 - side_bytes + r >= bytes) {
                found = i;
                break;
            }
        }
        if (!found) throw std::logic_error("frame exceeds the largest bitrate");
        bitrate_index = *found;
        padding = false;
        slot = frame_bytes((*rates)[bitrate_index], fs, false, lsf) - 4 - side_bytes;
        min_kbps = std::min(min_kbps, (*rates)[bitrate_index]);
    }

    const std::uint32_t mode_ext = ms ? 2 : 0;
    const auto hdr = header(bitrate_index, sr, padding, mode, mode_ext);
    std::vector<std::uint8_t> head(hdr.begin(), hdr.end());
    const auto side = side_info(r, coded);
    head.insert(head.end(), side.begin(), side.end());
    const auto main = main_data(coded);
    writer->push_frame(head, main, slot);
}

std::vector<std::uint8_t> StreamEncoder::Impl::tag_frame() const {
    const std::size_t total = emitted;
    const std::size_t start_pad = TOTAL_LAG - DECODER_DELAY;
    const std::size_t end_pad = *n_frames * spf - start_pad - avail;
    std::vector<std::uint8_t> tag = tag_placeholder;
    TagInfo info;
    info.vbr = !cbr_index;
    info.frames = static_cast<std::uint32_t>(*n_frames);
    info.bytes = static_cast<std::uint32_t>(total);
    info.toc = toc(writer->frame_offsets, total);
    if (const auto* v = std::get_if<Vbr>(&cfg.rate)) {
        info.quality = v->quality * 10;
        info.bitrate = std::min<std::uint32_t>(min_kbps, 320);
    } else {
        info.quality = 0;
        info.bitrate = std::get<Cbr>(cfg.rate).kbps;
    }
    info.lowpass_hz = lowpass;
    info.enc_delay = static_cast<std::uint32_t>(start_pad);
    info.padding = static_cast<std::uint32_t>(end_pad);
    info.sample_rate = fs;
    info.music_crc = music_crc;
    write_tag(tag, side_bytes, info);
    return tag;
}

StreamEncoder::StreamEncoder(std::uint32_t sample_rate, std::size_t channels, const Config& cfg)
    : impl_(std::make_unique<Impl>(sample_rate, channels, cfg)) {}

StreamEncoder::~StreamEncoder() = default;
StreamEncoder::StreamEncoder(StreamEncoder&&) noexcept = default;
StreamEncoder& StreamEncoder::operator=(StreamEncoder&&) noexcept = default;

std::vector<std::uint8_t> StreamEncoder::encode(std::span<const float> left, std::span<const float> right) {
    if (!impl_) throw std::logic_error("StreamEncoder used after move");
    Impl& s = *impl_;
    if (s.n_frames) throw std::logic_error("StreamEncoder::encode after finish");
    if (s.in_ch == 1 ? !right.empty() : right.size() != left.size())
        throw std::invalid_argument(s.in_ch == 1 ? "mono stream: right channel must be empty"
                                                 : "stereo stream: left and right must have the same length");
    std::vector<std::uint8_t> out;
    for (std::size_t start = 0; start < left.size(); start += CHUNK) {
        const std::size_t len = std::min(CHUNK, left.size() - start);
        s.append(left.subspan(start, len), s.in_ch == 2 ? right.subspan(start, len) : std::span<const float>{});
        s.encode_frames();
        const auto bytes = s.drain();
        out.insert(out.end(), bytes.begin(), bytes.end());
    }
    return out;
}

std::vector<std::uint8_t> StreamEncoder::finish() {
    if (!impl_) throw std::logic_error("StreamEncoder used after move");
    Impl& s = *impl_;
    if (s.n_frames) throw std::logic_error("StreamEncoder::finish called twice");
    if (!s.resamplers.empty()) {
        std::vector<std::vector<float>> tail;
        for (Resampler& r : s.resamplers) {
            const std::vector<double> y = r.finish();
            std::vector<float> f(y.size());
            std::transform(y.begin(), y.end(), f.begin(), to_f32);
            tail.push_back(std::move(f));
        }
        s.append_coded(std::move(tail));
    }
    s.n_frames = (s.avail + TOTAL_LAG + s.spf - 1) / s.spf;
    s.encode_frames();
    return s.drain();
}

std::optional<std::vector<std::uint8_t>> StreamEncoder::tag_frame() const {
    if (!impl_ || !impl_->n_frames || !impl_->tag_index) return std::nullopt;
    return impl_->tag_frame();
}

bool StreamEncoder::finished() const { return impl_ && impl_->n_frames.has_value(); }

StreamStats StreamEncoder::stats() const {
    if (!impl_) return {};
    const Impl& s = *impl_;
    return StreamStats{.frames = s.frames_done, .bytes = s.emitted, .samples = s.avail, .lowpass = s.lowpass, .sample_rate = s.fs};
}

Encoded encode(const Audio& audio, const Config& cfg) {
    StreamEncoder enc(audio.sample_rate, audio.channels.size(), cfg);
    // Channels of different lengths: the mono downmix uses the shortest, stereo the first
    // channel's length (the second is cut or padded with silence).
    std::span<const float> left = audio.channels[0];
    std::span<const float> right;
    std::vector<float> fixed;
    if (audio.channels.size() == 2) {
        right = audio.channels[1];
        if (right.size() != left.size()) {
            if (cfg.channel_mode == ChannelMode::Mono) {
                const std::size_t n = std::min(left.size(), right.size());
                left = left.first(n);
                right = right.first(n);
            } else {
                fixed.assign(left.size(), 0.0f);
                std::copy_n(right.begin(), std::min(left.size(), right.size()), fixed.begin());
                right = fixed;
            }
        }
    }
    std::vector<std::uint8_t> bytes = enc.encode(left, right);
    const auto tail = enc.finish();
    bytes.insert(bytes.end(), tail.begin(), tail.end());
    if (const auto tag = enc.tag_frame()) std::copy(tag->begin(), tag->end(), bytes.begin());
    const StreamStats st = enc.stats();
    return Encoded{.bytes = std::move(bytes), .frames = st.frames, .lowpass = st.lowpass, .sample_rate = st.sample_rate};
}

}  // namespace mp3enc
