#include "bitstream.hpp"

#include <cassert>

#include "bitwriter.hpp"
#include "huffman.hpp"

namespace mp3enc {

std::size_t side_info_bytes(std::size_t nch, bool lsf) {
    if (!lsf) return nch == 1 ? 17 : 32;
    return nch == 1 ? 9 : 17;
}

std::size_t frame_bytes(std::uint32_t kbps, std::uint32_t fs, bool padding, bool lsf) {
    const std::uint32_t k = lsf ? 72'000 : 144'000;
    return static_cast<std::size_t>(k * kbps / fs) + (padding ? 1 : 0);
}

std::array<std::uint8_t, 4> header(std::size_t bitrate_index, std::size_t sr_index, bool padding, Mode mode,
                                   std::uint32_t mode_ext) {
    // Version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
    constexpr std::array<std::uint32_t, 3> VERSION{3, 2, 0};
    BitWriter bw;
    bw.put(0x7FF, 11);  // sync
    bw.put(VERSION[sr_index / 3], 2);
    bw.put(1, 2);             // layer III
    bw.put(1, 1);             // no CRC
    bw.put(static_cast<std::uint32_t>(bitrate_index), 4);
    bw.put(static_cast<std::uint32_t>(sr_index % 3), 2);
    bw.put(padding ? 1 : 0, 1);
    bw.put(0, 1);  // private
    bw.put(static_cast<std::uint32_t>(mode), 2);
    bw.put(mode_ext, 2);
    bw.put(0, 1);  // copyright
    bw.put(1, 1);  // original
    bw.put(0, 2);  // emphasis
    const auto b = std::move(bw).into_bytes();
    return {b[0], b[1], b[2], b[3]};
}

std::vector<std::uint8_t> side_info(std::size_t main_data_begin, const FrameGranules& gr) {
    const std::size_t nch = gr[0].size();
    const bool lsf = gr.size() == 1;
    BitWriter bw;
    if (lsf) {
        bw.put(static_cast<std::uint32_t>(main_data_begin), 8);
        bw.put(0, nch == 1 ? 1 : 2);
    } else {
        bw.put(static_cast<std::uint32_t>(main_data_begin), 9);
        bw.put(0, nch == 1 ? 5 : 3);
        for (const Coded& c : gr[1])
            for (const bool s : c.scfsi) bw.put(s ? 1 : 0, 1);
    }
    for (const auto& granule : gr) {
        for (const Coded& c : granule) {
            const HuffInfo& h = c.huff;
            bw.put(c.part2_3_length(), 12);
            bw.put(static_cast<std::uint32_t>(h.big_values), 9);
            bw.put(static_cast<std::uint32_t>(c.params.gg), 8);
            bw.put(static_cast<std::uint32_t>(c.scalefac_compress), lsf ? 9 : 4);
            if (c.block_type != 0) {
                bw.put(1, 1);
                bw.put(c.block_type, 2);
                bw.put(0, 1);  // mixed_block_flag
                bw.put(static_cast<std::uint32_t>(h.table_select[0]), 5);
                bw.put(static_cast<std::uint32_t>(h.table_select[1]), 5);
                bw.put(0, 9);  // subblock_gain[3]
            } else {
                bw.put(0, 1);
                for (const std::size_t t : h.table_select) bw.put(static_cast<std::uint32_t>(t), 5);
                bw.put(static_cast<std::uint32_t>(h.region0_count), 4);
                bw.put(static_cast<std::uint32_t>(h.region1_count), 3);
            }
            if (!lsf) bw.put(c.params.preflag ? 1 : 0, 1);  // LSF: implied by scalefac_compress >= 500
            bw.put(c.params.scalefac_scale ? 1 : 0, 1);
            bw.put(static_cast<std::uint32_t>(h.count1_table), 1);
        }
    }
    auto out = std::move(bw).into_bytes();
    assert(out.size() == side_info_bytes(nch, lsf));
    return out;
}

namespace {

/// LSF scalefactors: slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2).
void write_scalefactors_lsf(BitWriter& bw, const Coded& c) {
    const auto [slen, nr, preflag] = lsf_slen(c.scalefac_compress, c.block_type == 2);
    std::size_t slot = 0;
    for (std::size_t i = 0; i < 4; ++i) {
        for (std::size_t k = 0; k < nr[i]; ++k) {
            bw.put(static_cast<std::uint32_t>(c.params.sf[slot]), slen[i]);
            ++slot;
        }
    }
}

/// Scalefactors (part2) of one granule/channel. `scfsi` is all-false for granule 0.
void write_scalefactors(BitWriter& bw, const Coded& c, const std::array<bool, 4>& scfsi) {
    const std::uint32_t s1 = SLEN1[c.scalefac_compress];
    const std::uint32_t s2 = SLEN2[c.scalefac_compress];
    const auto& sf = c.params.sf;
    if (c.block_type == 2) {
        for (std::size_t slot = 0; slot < 36; ++slot) bw.put(static_cast<std::uint32_t>(sf[slot]), slot < 18 ? s1 : s2);
    } else {
        for (std::size_t g = 0; g < 4; ++g) {
            if (scfsi[g]) continue;
            const auto [a, b] = SCFSI_GROUPS[g];
            for (std::size_t i = a; i < b; ++i) bw.put(static_cast<std::uint32_t>(sf[i]), g < 2 ? s1 : s2);
        }
    }
}

}  // namespace

std::vector<std::uint8_t> main_data(const FrameGranules& gr) {
    const bool lsf = gr.size() == 1;
    BitWriter bw;
    for (std::size_t g = 0; g < gr.size(); ++g) {
        for (const Coded& c : gr[g]) {
            [[maybe_unused]] const std::size_t start = bw.bit_len();
            if (lsf) {
                write_scalefactors_lsf(bw, c);
            } else {
                write_scalefactors(bw, c, g == 1 ? c.scfsi : std::array<bool, 4>{});
            }
            assert(bw.bit_len() - start == c.part2_bits);
            huffman_write(bw, c.ix, c.neg, c.huff);
            assert(bw.bit_len() - start == c.part2_3_length());
        }
    }
    return std::move(bw).into_bytes();
}

}  // namespace mp3enc
