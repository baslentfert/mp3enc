#include "huffman.hpp"

#include <algorithm>
#include <limits>
#include <optional>
#include <utility>

#include "tables.hpp"

namespace mp3enc {

namespace {

/// Tables without linbits that may code values up to xlen − 1.
constexpr std::array<std::size_t, 13> SMALL{1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15};
constexpr std::uint32_t INF = 1U << 24;

using PairBits = std::array<std::array<std::uint8_t, 256>, 32>;

/// [t][x'·16 + y'] = codeword length + sign bits for clamped values x', y' ≤ 15.
const PairBits& pair_bits() {
    static const PairBits t = [] {
        PairBits p{};
        for (auto& row : p) row.fill(255);
        for (std::size_t tab = 1; tab < 32; ++tab) {
            const auto& h = HUFFMAN[tab];
            for (std::size_t x = 0; x < h.xlen; ++x)
                for (std::size_t y = 0; y < h.xlen; ++y)
                    p[tab][x * 16 + y] = static_cast<std::uint8_t>(h.lens[x * h.xlen + y] + (x > 0 ? 1 : 0) + (y > 0 ? 1 : 0));
        }
        return p;
    }();
    return t;
}

using Costs = std::array<std::uint32_t, 32>;

/// Cost of lines [a, b) with every table (INF where the table cannot code them).
/// Returns the maximum value in the range.
std::uint32_t segment_costs(const Spectrum& ix, std::size_t a, std::size_t b, Costs& out) {
    if (a >= b) {
        out.fill(0);
        return 0;
    }
    out.fill(INF);
    std::uint32_t max = 0;
    for (std::size_t i = a; i < b; ++i) max = std::max(max, ix[i]);
    if (max == 0) out[0] = 0;
    const auto& pb = pair_bits();
    if (max <= 15) {
        for (const std::size_t t : SMALL) {
            if (max >= HUFFMAN[t].xlen) continue;
            const auto& row = pb[t];
            std::uint32_t sum = 0;
            for (std::size_t i = a; i + 1 < b; i += 2) sum += row[ix[i] * 16 + ix[i + 1]];
            out[t] = sum;
        }
    }
    std::uint32_t b16 = 0;
    std::uint32_t b24 = 0;
    std::uint32_t n15 = 0;
    for (std::size_t i = a; i + 1 < b; i += 2) {
        const std::uint32_t x = std::min<std::uint32_t>(ix[i], 15);
        const std::uint32_t y = std::min<std::uint32_t>(ix[i + 1], 15);
        const std::size_t k = x * 16 + y;
        b16 += pb[16][k];
        b24 += pb[24][k];
        n15 += (ix[i] >= 15 ? 1U : 0U) + (ix[i + 1] >= 15 ? 1U : 0U);
    }
    for (std::size_t t = 16; t < 32; ++t) {
        const std::uint32_t lb = HUFFMAN[t].linbits;
        if (max < 15 + (1U << lb)) out[t] = (t < 24 ? b16 : b24) + lb * n15;
    }
    return max;
}

/// Cheapest table for a region with maximum value `max`, given per-table costs.
template <class CostFn>
std::pair<std::size_t, std::uint32_t> best_table(std::uint32_t max, CostFn cost) {
    if (max == 0) return {0, 0};
    std::pair<std::size_t, std::uint32_t> best{0, INF};
    const auto consider = [&](std::size_t t) {
        const std::uint32_t c = cost(t);
        if (c < best.second) best = {t, c};
    };
    // Escape tables (16..31) may also be cheapest for values ≤ 15; INF costs rule out tables
    // that cannot code `max`.
    if (max <= 15)
        for (const std::size_t t : SMALL) consider(t);
    for (std::size_t t = 16; t < 32; ++t) consider(t);
    return best;
}

void write_value_extra(BitWriter& bw, std::uint32_t v, bool neg, std::uint32_t linbits) {
    if (linbits > 0 && v >= 15) bw.put(v - 15, linbits);
    if (v != 0) bw.put(neg ? 1 : 0, 1);
}

}  // namespace

HuffInfo huffman_analyze(const Spectrum& ix, std::uint8_t block_type, const std::array<std::size_t, 23>& sfb_long,
                         std::size_t short_region0) {
    std::size_t i = 576;
    while (i > 1 && ix[i - 1] == 0 && ix[i - 2] == 0) i -= 2;
    const std::size_t count1_end = i;
    while (i > 3 && ix[i - 1] <= 1 && ix[i - 2] <= 1 && ix[i - 3] <= 1 && ix[i - 4] <= 1) i -= 4;
    const std::size_t big_end = i;

    // count1 region: table A vs table B (fixed 4 bits).
    std::uint32_t ca = 0;
    std::uint32_t cb = 0;
    const auto hl32 = HUFFMAN[32].lens;
    for (std::size_t q = big_end; q + 3 < count1_end; q += 4) {
        const std::size_t idx = 8 * ix[q] + 4 * ix[q + 1] + 2 * ix[q + 2] + ix[q + 3];
        const std::uint32_t signs = ix[q] + ix[q + 1] + ix[q + 2] + ix[q + 3];
        ca += hl32[idx] + signs;
        cb += 4 + signs;
    }
    const std::size_t count1_table = cb < ca ? 1 : 0;

    HuffInfo info;
    info.big_values = big_end / 2;
    info.count1_end = count1_end;
    info.count1_table = count1_table;
    Costs costs{};
    std::uint32_t big_bits = 0;
    if (block_type != 0) {
        // Window switching: region0 = lines 0..sfbShort[3]·3 (short) or 0..sfbLong[8]
        // (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
        const std::size_t r1 = std::min<std::size_t>(block_type == 2 ? short_region0 : sfb_long[8], big_end);
        const std::uint32_t m0 = segment_costs(ix, 0, r1, costs);
        const auto [t0, c0] = best_table(m0, [&](std::size_t t) { return costs[t]; });
        const std::uint32_t m1 = segment_costs(ix, r1, big_end, costs);
        const auto [t1, c1] = best_table(m1, [&](std::size_t t) { return costs[t]; });
        info.table_select = {t0, t1, 0};
        info.region1_start = r1;
        info.region2_start = big_end;
        big_bits = c0 + c1;
    } else {
        // Segments = scalefactor bands clipped to the big-values region.
        std::size_t nseg = 0;
        while (nseg < 22 && sfb_long[nseg] < big_end) ++nseg;
        std::array<std::array<std::uint32_t, 23>, 32> prefix{};
        std::array<std::uint32_t, 22> seg_max{};
        for (std::size_t s = 0; s < nseg; ++s) {
            seg_max[s] = segment_costs(ix, sfb_long[s], std::min(sfb_long[s + 1], big_end), costs);
            for (std::size_t t = 0; t < 32; ++t) prefix[t][s + 1] = prefix[t][s] + costs[t];
        }
        std::array<std::array<std::optional<std::pair<std::size_t, std::uint32_t>>, 23>, 23> memo{};
        const auto region = [&](std::size_t a, std::size_t b) -> std::pair<std::size_t, std::uint32_t> {
            if (a >= b) return {0, 0};
            auto& m = memo[a][b];
            if (!m) {
                std::uint32_t max = 0;
                for (std::size_t s = a; s < b; ++s) max = std::max(max, seg_max[s]);
                m = best_table(max, [&](std::size_t t) { return prefix[t][b] - prefix[t][a]; });
            }
            return *m;
        };
        std::uint32_t best_c = std::numeric_limits<std::uint32_t>::max();
        std::size_t best_r0 = 0;
        std::size_t best_r1 = 0;
        std::array<std::size_t, 3> best_ts{};
        for (std::size_t r0 = 0; r0 < 16; ++r0) {
            for (std::size_t r1 = 0; r1 < 8; ++r1) {
                if (r0 + r1 + 2 > 22) continue;
                const std::size_t a1 = std::min(r0 + 1, nseg);
                const std::size_t a2 = std::min(r0 + r1 + 2, nseg);
                const auto [t0, c0] = region(0, a1);
                const auto [t1, c1] = region(a1, a2);
                const auto [t2, c2] = region(a2, nseg);
                const std::uint32_t c = c0 + c1 + c2;
                if (c < best_c) {
                    best_c = c;
                    best_r0 = r0;
                    best_r1 = r1;
                    best_ts = {t0, t1, t2};
                }
            }
        }
        info.table_select = best_ts;
        info.region0_count = best_r0;
        info.region1_count = best_r1;
        info.region1_start = std::min(sfb_long[best_r0 + 1], big_end);
        info.region2_start = std::min(sfb_long[best_r0 + best_r1 + 2], big_end);
        big_bits = best_c;
    }
    info.bits = big_bits + std::min(ca, cb);
    return info;
}

void huffman_write(BitWriter& bw, const Spectrum& ix, const Signs& neg, const HuffInfo& info) {
    const std::size_t big_end = 2 * info.big_values;
    for (std::size_t i = 0; i < big_end; i += 2) {
        const std::size_t t = i < info.region1_start   ? info.table_select[0]
                              : i < info.region2_start ? info.table_select[1]
                                                       : info.table_select[2];
        if (t == 0) continue;
        const auto& h = HUFFMAN[t];
        const std::uint32_t x = ix[i];
        const std::uint32_t y = ix[i + 1];
        const std::uint32_t xc = h.linbits > 0 ? std::min<std::uint32_t>(x, 15) : x;
        const std::uint32_t yc = h.linbits > 0 ? std::min<std::uint32_t>(y, 15) : y;
        const std::size_t idx = xc * h.xlen + yc;
        bw.put(h.codes[idx], h.lens[idx]);
        write_value_extra(bw, x, neg[i], h.linbits);
        write_value_extra(bw, y, neg[i + 1], h.linbits);
    }
    const auto& h = HUFFMAN[32 + info.count1_table];
    for (std::size_t i = big_end; i < info.count1_end; i += 4) {
        const std::size_t idx = 8 * ix[i] + 4 * ix[i + 1] + 2 * ix[i + 2] + ix[i + 3];
        bw.put(h.codes[idx], h.lens[idx]);
        for (std::size_t k = 0; k < 4; ++k)
            if (ix[i + k] != 0) bw.put(neg[i + k] ? 1 : 0, 1);
    }
}

}  // namespace mp3enc
