#include "quantize.hpp"

#include <algorithm>
#include <bit>
#include <cmath>
#include <limits>
#include <stdexcept>
#include <vector>

#include "tuning.hpp"
#include "util.hpp"

namespace mp3enc {

namespace {

constexpr std::int32_t Q_LO = -210;
constexpr std::int32_t Q_HI = 45;
/// Lowest q reachable: gg 0 − 210 − 4·(15 + 3).
constexpr std::int32_t Q_TABLE_MIN = -290;
constexpr std::size_t Q_COUNT = 336;
static_assert(Q_COUNT == Q_HI - Q_TABLE_MIN + 1);

struct Pow {
    /// ix^(4/3).
    std::array<double, MAX_IX + 1> pow43;
    /// 2^(q/4) and 2^(−3q/16), indexed by q − Q_TABLE_MIN.
    std::array<double, Q_COUNT> step;
    std::array<double, Q_COUNT> inv34;
};

const Pow& pow_tables() {
    static const Pow t = [] {
        Pow p{};
        for (std::uint32_t i = 0; i <= MAX_IX; ++i) p.pow43[i] = std::pow(static_cast<double>(i), 4.0 / 3.0);
        for (std::int32_t q = Q_TABLE_MIN; q <= Q_HI; ++q) {
            const auto k = static_cast<std::size_t>(q - Q_TABLE_MIN);
            p.step[k] = std::pow(2.0, static_cast<double>(q) / 4.0);
            p.inv34[k] = std::pow(2.0, -0.1875 * static_cast<double>(q));
        }
        return p;
    }();
    return t;
}

std::size_t q_index(std::int32_t q) { return static_cast<std::size_t>(q - Q_TABLE_MIN); }

std::uint32_t bits_needed(std::int32_t v) { return static_cast<std::uint32_t>(std::bit_width(static_cast<std::uint32_t>(std::max(v, 0)))); }

/// ceil(a / m) for m > 0 (Rust: −((−a).div_euclid(m))).
std::int32_t ceil_div(std::int32_t a, std::int32_t m) {
    const std::int32_t q = a / m;
    return (a % m != 0 && a > 0) ? q + 1 : q;
}

std::int32_t max_of(const Scalefactors& sf, std::size_t a, std::size_t b) {
    std::int32_t m = 0;  // Rust: max().unwrap_or(0) — only empty ranges give 0 without a value
    bool any = false;
    for (std::size_t i = a; i < b; ++i) {
        m = any ? std::max(m, sf[i]) : sf[i];
        any = true;
    }
    return m;
}

/// LSF scalefactor partitions (number of scalefactor slots per slen group), ISO 13818-3
/// Table B.6 without intensity stereo: [table][long = 0 | short = 1].
constexpr std::array<std::array<std::array<std::size_t, 4>, 2>, 3> LSF_NR{{
    {{{6, 5, 5, 5}, {9, 9, 9, 9}}},
    {{{6, 5, 7, 3}, {9, 9, 12, 6}}},
    {{{11, 10, 0, 0}, {18, 18, 0, 0}}},
}};
/// Largest slen per partition that each LSF table can signal.
constexpr std::array<std::array<std::uint32_t, 4>, 3> LSF_MAX_SLEN{{{4, 4, 3, 3}, {4, 4, 3, 0}, {3, 2, 0, 0}}};

}  // namespace

void Coded::apply_scfsi(const Coded& gr0) {
    if (block_type == 2 || gr0.block_type == 2) return;
    for (std::size_t g = 0; g < 4; ++g) {
        const auto [a, b] = SCFSI_GROUPS[g];
        scfsi[g] = std::equal(params.sf.begin() + static_cast<std::ptrdiff_t>(a),
                              params.sf.begin() + static_cast<std::ptrdiff_t>(b),
                              gr0.params.sf.begin() + static_cast<std::ptrdiff_t>(a));
    }
    const auto [c, bits] = scalefactor_compress(params.sf, false, scfsi);
    scalefac_compress = c;
    part2_bits = bits;
}

std::pair<std::size_t, std::uint32_t> scalefactor_compress(const Scalefactors& sf, bool short_blocks,
                                                           const std::array<bool, 4>& scfsi) {
    std::int32_t max1 = 0;
    std::int32_t max2 = 0;
    std::uint32_t n1 = 0;
    std::uint32_t n2 = 0;
    if (short_blocks) {
        max1 = max_of(sf, 0, 18);
        max2 = max_of(sf, 18, 36);
        n1 = 18;
        n2 = 18;
    } else {
        for (std::size_t g = 0; g < 4; ++g) {
            if (scfsi[g]) continue;
            const auto [a, b] = SCFSI_GROUPS[g];
            const std::int32_t m = max_of(sf, a, b);
            if (g < 2) {
                max1 = std::max(max1, m);
                n1 += static_cast<std::uint32_t>(b - a);
            } else {
                max2 = std::max(max2, m);
                n2 += static_cast<std::uint32_t>(b - a);
            }
        }
    }
    const std::uint32_t need1 = bits_needed(max1);
    const std::uint32_t need2 = bits_needed(max2);
    std::optional<std::pair<std::size_t, std::uint32_t>> best;
    for (std::size_t c = 0; c < 16; ++c) {
        if (SLEN1[c] < need1 || SLEN2[c] < need2) continue;
        const std::uint32_t bits = n1 * SLEN1[c] + n2 * SLEN2[c];
        if (!best || bits < best->second) best = {c, bits};  // first minimum wins (min_by_key)
    }
    if (!best) throw std::logic_error("scalefactors exceed their limits");
    return *best;
}

std::tuple<std::array<std::uint32_t, 4>, std::array<std::size_t, 4>, bool> lsf_slen(std::size_t cz, bool short_blocks) {
    auto c = static_cast<std::uint32_t>(cz);
    std::size_t t = 0;
    std::array<std::uint32_t, 4> slen{};
    bool preflag = false;
    if (c < 400) {
        slen = {(c >> 4) / 5, (c >> 4) % 5, (c & 15) >> 2, c & 3};
    } else if (c < 500) {
        c -= 400;
        t = 1;
        slen = {(c >> 2) / 5, (c >> 2) % 5, c & 3, 0};
    } else {
        c -= 500;
        t = 2;
        slen = {c / 3, c % 3, 0, 0};
        preflag = true;
    }
    return {slen, LSF_NR[t][short_blocks ? 1 : 0], preflag};
}

std::tuple<std::size_t, std::uint32_t, bool> lsf_scalefactor_compress(const Scalefactors& sf, bool short_blocks) {
    std::optional<std::tuple<std::size_t, std::uint32_t, bool>> best;
    for (std::size_t t = 0; t < 3; ++t) {
        if (t == 2 && short_blocks) continue;
        Scalefactors v = sf;
        if (t == 2) {
            bool below = false;
            for (std::size_t b = 11; b < 21; ++b) below = below || v[b] < PRETAB[b];
            if (below) continue;
            for (std::size_t b = 11; b < 21; ++b) v[b] -= PRETAB[b];
        }
        const auto& nr = LSF_NR[t][short_blocks ? 1 : 0];
        std::array<std::uint32_t, 4> slen{};
        std::size_t slot = 0;
        bool ok = true;
        for (std::size_t i = 0; i < 4; ++i) {
            const std::int32_t m = max_of(v, slot, slot + nr[i]);
            slot += nr[i];
            slen[i] = bits_needed(m);
            ok = ok && slen[i] <= LSF_MAX_SLEN[t][i];
        }
        if (!ok) continue;
        std::uint32_t bits = 0;
        for (std::size_t i = 0; i < 4; ++i) bits += static_cast<std::uint32_t>(nr[i]) * slen[i];
        std::size_t c = 0;
        switch (t) {
            case 0: c = ((slen[0] * 5 + slen[1]) << 4) + (slen[2] << 2) + slen[3]; break;
            case 1: c = 400 + (((slen[0] * 5 + slen[1]) << 2) + slen[2]); break;
            default: c = 500 + (slen[0] * 3 + slen[1]); break;
        }
        if (!best || bits < std::get<1>(*best)) best = std::tuple{c, bits, t == 2};
    }
    if (!best) throw std::logic_error("scalefactors exceed their limits");
    return *best;
}

Quantizer::Quantizer(const Layout& layout, std::uint8_t block_type, const std::array<std::size_t, 23>& sfb_long,
                     const std::array<double, 576>& xr, std::span<const double> xmin)
    : layout_(&layout), block_type_(block_type), sfb_long_(&sfb_long), xmin_(xmin) {
    for (std::size_t i = 0; i < 576; ++i) {
        const double a = std::abs(xr[i]);
        xabs_[i] = a;
        x34_[i] = std::sqrt(a) * std::sqrt(std::sqrt(a));  // |x|^0.75
        neg_[i] = xr[i] < 0.0;
    }
}

std::optional<double> Quantizer::band_noise(const Band& b, std::int32_t q) const {
    const Pow& p = pow_tables();
    const std::size_t k = q_index(q);
    const double inv = p.inv34[k];
    const double step = p.step[k];
    double noise = 0.0;
    for (std::size_t i = b.start; i < b.end; ++i) {
        const double v = x34_[i] * inv + 0.4054;
        if (v >= static_cast<double>(MAX_IX + 1)) return std::nullopt;
        const double d = xabs_[i] - p.pow43[as_int<std::size_t>(v)] * step;
        noise += d * d;
    }
    return noise;
}

std::int32_t Quantizer::band_q(const Band& b, double xmin) const {
    double en = 0.0;
    for (std::size_t i = b.start; i < b.end; ++i) en += xabs_[i] * xabs_[i];
    if (en <= xmin) return Q_HI;
    double max34 = 0.0;
    for (std::size_t i = b.start; i < b.end; ++i) max34 = fmax(max34, x34_[i]);
    // Smallest q without overflow: max34·2^(−3q/16) + 0.4054 < 8192.
    std::int32_t qmin = as_int<std::int32_t>(std::floor(-std::log2((static_cast<double>(MAX_IX) + 0.5) / max34) / 0.1875));
    qmin = std::clamp(qmin, Q_LO, Q_HI);
    while (qmin < Q_HI && !band_noise(b, qmin)) ++qmin;
    const auto ok = [&](std::int32_t q) {
        const auto n = band_noise(b, q);
        return n && *n <= xmin;
    };
    if (!ok(qmin)) return qmin;
    if (ok(Q_HI)) return Q_HI;
    std::int32_t lo = qmin;
    std::int32_t hi = Q_HI;
    while (hi - lo > 1) {
        const std::int32_t mid = (lo + hi) / 2;
        if (ok(mid)) lo = mid;
        else hi = mid;
    }
    return lo;
}

bool Quantizer::quantize(const Params& p) {
    const Pow& pt = pow_tables();
    for (const Band& b : layout_->bands) {
        const std::int32_t q = std::max(p.q(b), Q_TABLE_MIN);
        const double inv = pt.inv34[q_index(q)];
        for (std::size_t i = b.start; i < b.end; ++i) {
            const double v = x34_[i] * inv + 0.4054;
            if (v >= static_cast<double>(MAX_IX + 1)) return false;
            ix_[i] = as_int<std::uint32_t>(v);
        }
    }
    return true;
}

std::uint32_t Quantizer::part2_bits(const Params& p) const {
    if (layout_->lsf) return std::get<1>(lsf_scalefactor_compress(p.sf, layout_->short_blocks));
    return scalefactor_compress(p.sf, layout_->short_blocks, {}).second;
}

std::optional<std::uint32_t> Quantizer::bits(const Params& p) {
    if (!quantize(p)) return std::nullopt;
    return part2_bits(p) + huffman_analyze(ix_, block_type_, *sfb_long_, short_region0()).bits;
}

Params Quantizer::ideal() {
    const auto& bands = layout_->bands;
    std::vector<std::int32_t> qb;
    qb.reserve(bands.size());
    for (std::size_t i = 0; i < bands.size() && i < xmin_.size(); ++i) qb.push_back(band_q(bands[i], xmin_[i]));

    // Gain set by the coarsest band that actually needs coding (bands whose energy is
    // below the mask, q = 45, do not pin the gain).
    std::int32_t maxq = std::numeric_limits<std::int32_t>::min();
    std::int32_t tail = std::numeric_limits<std::int32_t>::max();
    std::int32_t any_sf_band = std::numeric_limits<std::int32_t>::min();
    for (std::size_t i = 0; i < qb.size(); ++i) {
        const std::int32_t q = qb[i];
        if (bands[i].sf) {
            any_sf_band = std::max(any_sf_band, q);
            if (q < Q_HI) maxq = std::max(maxq, q);
        } else {
            tail = std::min(tail, q + 210 + tuning().tail_slack);
        }
    }
    if (maxq == std::numeric_limits<std::int32_t>::min()) maxq = any_sf_band;

    // Every scalefac_scale / preflag combination meets the mask; take the cheapest.
    const std::size_t npre = (layout_->short_blocks || layout_->lsf) ? 1 : 2;
    std::optional<std::pair<std::uint32_t, Params>> best;
    for (const bool scale : {false, true}) {
        for (std::size_t pi = 0; pi < npre; ++pi) {
            Params p = candidate(qb, maxq, tail, scale, pi == 1);
            while (!quantize(p) && p.gg < 255) ++p.gg;
            const std::uint32_t b = bits(p).value_or(std::numeric_limits<std::uint32_t>::max());
            if (!best || b < best->first) best = {b, p};
        }
    }
    return best.value().second;
}

Params Quantizer::candidate(std::span<const std::int32_t> qb, std::int32_t maxq, std::int32_t tail, bool scale,
                            bool pre) const {
    const auto& bands = layout_->bands;
    const std::int32_t m = scale ? 4 : 2;
    const auto pt = [pre](const Band& b) { return pre ? b.pretab : 0; };
    std::int32_t lim = std::numeric_limits<std::int32_t>::max();
    for (std::size_t i = 0; i < qb.size(); ++i)
        if (bands[i].sf) lim = std::min(lim, qb[i] + 210 + m * (bands[i].sfmax + pt(bands[i])));
    const std::int32_t gg = std::clamp(std::min(std::min(maxq + 210, lim), tail), 0, 255);
    Params p;
    p.gg = gg;
    p.scalefac_scale = scale;
    p.preflag = pre;
    for (std::size_t i = 0; i < qb.size(); ++i) {
        const Band& b = bands[i];
        if (b.sf) p.sf[*b.sf] = std::clamp(ceil_div(gg - 210 - qb[i], m) - pt(b), 0, b.sfmax);
    }
    return p;
}

bool Quantizer::feasible(const Params& p, std::uint32_t max_bits) {
    const auto b = bits(p);
    return b && *b <= max_bits;
}

Params Quantizer::search_gg(const Params& p, std::int32_t lo, std::int32_t hi, std::uint32_t max_bits) {
    Params t = p;
    t.gg = lo;
    if (feasible(t, max_bits)) return t;
    while (hi - lo > 1) {
        t.gg = (lo + hi) / 2;
        if (feasible(t, max_bits)) hi = t.gg;
        else lo = t.gg;
    }
    t.gg = hi;
    return t;
}

Params Quantizer::fit(const Params& p, std::uint32_t max_bits) {
    if (feasible(p, max_bits)) return p;
    Params t = p;
    t.gg = 255;
    if (!feasible(t, max_bits)) {
        // Scalefactors too costly: fall back to flat quantization.
        t = Params{.gg = 255, .sf = {}, .scalefac_scale = false, .preflag = false};
        return search_gg(t, 0, 255, max_bits);
    }
    return search_gg(p, p.gg, 255, max_bits);
}

std::pair<double, std::optional<std::size_t>> Quantizer::over_noise(const Params& p) const {
    double sum = 0.0;
    std::optional<std::pair<std::size_t, double>> worst;
    const auto& bands = layout_->bands;
    for (std::size_t i = 0; i < bands.size(); ++i) {
        const Band& b = bands[i];
        const std::int32_t q = std::clamp(p.q(b), Q_TABLE_MIN, Q_HI);
        const auto noise = band_noise(b, q);
        if (!noise) continue;
        const double ratio = *noise / fmax(xmin_[i], 1e-30);
        if (ratio <= 1.0) continue;
        const double db = 10.0 * std::log10(ratio);
        sum += db;
        if (b.sf && p.sf[*b.sf] < b.sfmax && (!worst || db > worst->second)) worst = {*b.sf, db};
    }
    return {sum, worst ? std::optional<std::size_t>(worst->first) : std::nullopt};
}

Params Quantizer::outer_loop(const Params& p, std::uint32_t max_bits) {
    const auto iters = as_int<std::size_t>(tuning().outer_iter);
    Params best = p;
    auto [best_over, worst] = over_noise(p);
    Params cur = p;
    for (std::size_t it = 0; it < iters; ++it) {
        if (!worst) break;
        if (best_over <= 0.0) break;
        cur.sf[*worst] += 1;
        Params top = cur;
        top.gg = 255;
        if (!feasible(top, max_bits)) break;
        cur = search_gg(cur, cur.gg, 255, max_bits);
        const auto [over, w] = over_noise(cur);
        worst = w;
        if (over < best_over) {
            best_over = over;
            best = cur;
        }
    }
    return best;
}

Params Quantizer::fill(const Params& p, std::uint32_t target) {
    if (!feasible(p, target)) return fit(p, target);
    return search_gg(p, std::max(p.gg - 60, 0), p.gg, target);
}

Coded Quantizer::finish(const Params& p) {
    if (!quantize(p)) throw std::logic_error("finish() called with overflowing parameters");
    Coded c;
    c.huff = huffman_analyze(ix_, block_type_, *sfb_long_, short_region0());
    c.params = p;
    if (layout_->lsf) {
        const auto [sc, bits, preflag] = lsf_scalefactor_compress(p.sf, layout_->short_blocks);
        if (preflag) {
            // Same step sizes, signalled through pretab.
            for (std::size_t b = 11; b < 21; ++b) c.params.sf[b] -= PRETAB[b];
            c.params.preflag = true;
        }
        c.scalefac_compress = sc;
        c.part2_bits = bits;
    } else {
        std::tie(c.scalefac_compress, c.part2_bits) = scalefactor_compress(p.sf, layout_->short_blocks, {});
    }
    c.block_type = block_type_;
    c.ix = ix_;
    c.neg = neg_;
    return c;
}

}  // namespace mp3enc
