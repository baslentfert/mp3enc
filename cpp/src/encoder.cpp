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
    if (!sample_rate_index(fs_in)) return {fs_in, lp};  // rejected by encode_at with a clear message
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

std::vector<double> to_f64(const std::vector<float>& c) { return {c.begin(), c.end()}; }

/// scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused).
void apply_scfsi(FrameGranules& coded) {
    for (std::size_t ch = 0; ch < coded[1].size() && ch < coded[0].size(); ++ch) coded[1][ch].apply_scfsi(coded[0][ch]);
}

Encoded encode_at(const Audio& audio, const Config& cfg) {
    const Tuning& tn = tuning();
    const std::uint32_t fs = audio.sample_rate;
    const auto sr_opt = sample_rate_index(fs);
    if (!sr_opt)
        throw Error("sample rate " + std::to_string(fs) +
                    " Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)");
    const std::size_t sr = *sr_opt;
    if (audio.channels.empty() || audio.channels.size() > 2)
        throw Error(std::to_string(audio.channels.size()) + " channels not supported (1 or 2 only)");
    // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    const bool lsf = sr >= 3;
    const std::size_t ngr = lsf ? 1 : 2;
    const std::size_t spf = 576 * ngr;
    const auto& rates = bitrates(lsf);
    const std::size_t resv_max = lsf ? RESV_MAX_LSF : RESV_MAX;
    std::optional<std::size_t> cbr_index;
    if (const auto* c = std::get_if<Cbr>(&cfg.rate)) {
        const auto it = std::find_if(rates.begin(), rates.end(), [&](std::uint32_t b) { return b == c->kbps && b != 0; });
        if (it == rates.end())
            throw Error("invalid bitrate " + std::to_string(c->kbps) + " kbps at " + std::to_string(fs) + " Hz");
        cbr_index = static_cast<std::size_t>(it - rates.begin());
    } else if (const std::uint32_t v = std::get<Vbr>(cfg.rate).quality; v > 9) {
        throw Error("invalid VBR quality " + std::to_string(v) + " (0..9)");
    }

    // Coded channels in int16 units.
    std::vector<std::vector<double>> pcm;
    Mode mode = Mode::Mono;
    if (audio.channels.size() == 1) {
        pcm.push_back(to_f64(audio.channels[0]));
    } else if (cfg.channel_mode == ChannelMode::Mono) {
        const auto& l = audio.channels[0];
        const auto& r = audio.channels[1];
        std::vector<double> m(std::min(l.size(), r.size()));
        for (std::size_t i = 0; i < m.size(); ++i) m[i] = (static_cast<double>(l[i]) + static_cast<double>(r[i])) / 2.0;
        pcm.push_back(std::move(m));
    } else {
        for (const auto& c : audio.channels) pcm.push_back(to_f64(c));
        mode = cfg.channel_mode == ChannelMode::Stereo ? Mode::Stereo : Mode::Joint;
    }
    const std::size_t nch = pcm.size();
    const std::size_t n = pcm[0].size();
    const std::size_t side_bytes = side_info_bytes(nch, lsf);

    const std::size_t n_frames = (n + TOTAL_LAG + spf - 1) / spf;
    const std::size_t n_gr = ngr * n_frames;
    const std::size_t start_pad = TOTAL_LAG - DECODER_DELAY;
    const std::size_t end_pad = n_frames * spf - start_pad - n;

    const auto attacks = detect_attacks(pcm, n_gr + 1);
    const auto types = block_types(attacks, n_gr);

    const double lowpass = fmin(cfg.lowpass.value_or(default_lowpass(cfg.rate, nch) * tn.lp_scale), 0.98 * static_cast<double>(fs) / 2.0);
    const Layouts layouts(sr, fs);
    const Mdct mdct(fs, lowpass, layouts.sfb_short);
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
    const Psy psy(layouts, q_db, ath);

    // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
    std::optional<std::size_t> tag_index;
    if (cfg.write_tag) {
        std::size_t i = cbr_index.value_or(9);
        while (frame_bytes(rates.at(i), fs, false, lsf) < 4 + side_bytes + TAG_BYTES) ++i;
        tag_index = i;
    }
    const std::size_t tag_len = tag_index ? frame_bytes(rates[*tag_index], fs, false, lsf) : 0;

    StreamWriter writer(tag_len, resv_max);
    std::vector<ChannelState> chans(nch);
    std::optional<CbrFrames> cbr;
    if (cbr_index) cbr = CbrFrames{.kbps = rates[*cbr_index], .fs = fs, .rem = 0, .lsf = lsf};
    std::uint32_t min_kbps = std::numeric_limits<std::uint32_t>::max();
    const auto dbg = debug_frame();

    constexpr double scale = 1.0 / 32768.0;
    std::array<double, 576> pcm_buf{};
    using Spec = std::array<double, 576>;
    for (std::size_t k = 0; k < n_frames; ++k) {
        // Analysis and psychoacoustics for all granules of the frame.
        std::array<std::array<Spec, 2>, 2> xr{};  // [gr][ch]
        std::array<std::vector<BandStats>, 2> stats;
        std::array<std::uint8_t, 2> bt{};
        for (std::size_t gr = 0; gr < ngr; ++gr) {
            const std::size_t g = ngr * k + gr;
            bt[gr] = types[g];
            for (std::size_t ch = 0; ch < nch; ++ch) {
                ChannelState& st = chans[ch];
                const auto& src = pcm[ch];
                for (std::size_t i = 0; i < 576; ++i) {
                    const std::size_t j = 576 * g + i;
                    pcm_buf[i] = j < src.size() ? src[j] * scale : 0.0;
                }
                Subbands sb{};
                st.fb.granule(pcm_buf, sb);
                mdct.transform(st.prev_sb, sb, bt[gr], xr[gr][ch]);
                st.prev_sb = sb;
                stats[gr].push_back(psy.analyze(st.psy, layouts.for_block(bt[gr]), xr[gr][ch]));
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
                const Layout& layout = layouts.for_block(bt[gr]);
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
        const std::size_t r = writer.available();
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
                const Layout& layout = layouts.for_block(bt[gr]);
                std::vector<Quantizer> qs;
                qs.reserve(nch);
                for (std::size_t ch = 0; ch < nch; ++ch)
                    qs.emplace_back(layout, bt[gr], layouts.sfb_long, xr[gr][ch], stats[gr][ch].xmin);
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
            const std::size_t s_max = frame_bytes(rates[14], fs, false, lsf) - 4 - side_bytes;
            const auto max_bits = static_cast<std::uint32_t>(std::min<std::size_t>(8 * (s_max + r) / (ngr * nch), 4095));
            for (std::size_t gr = 0; gr < ngr; ++gr) {
                const Layout& layout = layouts.for_block(bt[gr]);
                for (std::size_t ch = 0; ch < nch; ++ch) {
                    Quantizer q(layout, bt[gr], layouts.sfb_long, xr[gr][ch], stats[gr][ch].xmin);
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
                if (frame_bytes(rates[i], fs, false, lsf) - 4 - side_bytes + r >= bytes) {
                    found = i;
                    break;
                }
            }
            if (!found) throw std::logic_error("frame exceeds the largest bitrate");
            bitrate_index = *found;
            padding = false;
            slot = frame_bytes(rates[bitrate_index], fs, false, lsf) - 4 - side_bytes;
            min_kbps = std::min(min_kbps, rates[bitrate_index]);
        }

        const std::uint32_t mode_ext = ms ? 2 : 0;
        const auto hdr = header(bitrate_index, sr, padding, mode, mode_ext);
        std::vector<std::uint8_t> head(hdr.begin(), hdr.end());
        const auto side = side_info(r, coded);
        head.insert(head.end(), side.begin(), side.end());
        const auto main = main_data(coded);
        writer.push_frame(head, main, slot);
    }

    std::vector<std::uint8_t> bytes = std::move(writer.out);
    if (tag_index) {
        const std::size_t total = bytes.size();
        const auto hdr = header(*tag_index, sr, false, mode, 0);
        std::copy(hdr.begin(), hdr.end(), bytes.begin());
        TagInfo info;
        info.vbr = !cbr_index;
        info.frames = static_cast<std::uint32_t>(n_frames);
        info.bytes = static_cast<std::uint32_t>(total);
        info.toc = toc(writer.frame_offsets, total);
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
        info.music_crc = crc16_arc(std::span(bytes).subspan(tag_len));
        write_tag(std::span(bytes).first(tag_len), side_bytes, info);
    }
    return Encoded{.bytes = std::move(bytes), .frames = n_frames, .lowpass = lowpass, .sample_rate = fs};
}

}  // namespace

Encoded encode(const Audio& audio, const Config& cfg) {
    // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer:
    // NaN becomes 0, everything else is clamped to ±SAMPLE_LIMIT (comparisons in float).
    const auto out_of_range = [](float s) { return !(std::fabs(s) <= SAMPLE_LIMIT); };
    if (std::ranges::any_of(audio.channels, [&](const auto& c) { return std::ranges::any_of(c, out_of_range); })) {
        Audio clean;
        clean.sample_rate = audio.sample_rate;
        for (const auto& c : audio.channels) {
            std::vector<float> out(c.size());
            std::transform(c.begin(), c.end(), out.begin(), [](float s) {
                return std::isnan(s) ? 0.0f : std::clamp(s, -SAMPLE_LIMIT, SAMPLE_LIMIT);
            });
            clean.channels.push_back(std::move(out));
        }
        return encode(clean, cfg);
    }
    // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first (finer
    // frequency resolution, less overhead per second).
    const std::size_t coded_ch = (audio.channels.size() == 1 || cfg.channel_mode == ChannelMode::Mono) ? 1 : 2;
    const auto [to, lp] = choose_rate(audio.sample_rate, cfg, coded_ch);
    Config at = cfg;
    at.lowpass = lp;
    if (to != audio.sample_rate) {
        const double cutoff = fmin(lp, 15500.0 * static_cast<double>(to) / 32000.0);
        Audio res;
        res.sample_rate = to;
        for (const auto& c : audio.channels) {
            const std::vector<double> x = to_f64(c);
            const std::vector<double> y = resample(x, audio.sample_rate, to, cutoff);
            std::vector<float> out(y.size());
            std::transform(y.begin(), y.end(), out.begin(), to_f32);
            res.channels.push_back(std::move(out));
        }
        return encode_at(res, at);
    }
    return encode_at(audio, at);
}

}  // namespace mp3enc
