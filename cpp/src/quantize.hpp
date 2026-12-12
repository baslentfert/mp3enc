// Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
// to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0.
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <optional>
#include <span>
#include <tuple>
#include <utility>

#include "bands.hpp"
#include "huffman.hpp"

namespace mp3enc {

inline constexpr std::uint32_t MAX_IX = 8191;

inline constexpr std::array<std::uint32_t, 16> SLEN1{0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4};
inline constexpr std::array<std::uint32_t, 16> SLEN2{0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3};
/// scfsi groups of long-block scalefactor bands.
inline constexpr std::array<std::pair<std::size_t, std::size_t>, 4> SCFSI_GROUPS{{{0, 6}, {6, 11}, {11, 16}, {16, 21}}};

using Scalefactors = std::array<std::int32_t, 39>;

/// Quantizer parameters of one granule/channel.
struct Params {
    std::int32_t gg = 0;
    /// Scalefactors by slot (long: sfb 0..20, short: 3·sfb + window).
    Scalefactors sf{};
    bool scalefac_scale = false;
    bool preflag = false;

    bool operator==(const Params&) const = default;

    [[nodiscard]] std::int32_t m() const { return scalefac_scale ? 4 : 2; }

    /// Quantizer step exponent of a band.
    [[nodiscard]] std::int32_t q(const Band& b) const {
        if (b.sf) return gg - 210 - m() * (sf[*b.sf] + (preflag ? 1 : 0) * b.pretab);
        return gg - 210;
    }
};

/// A fully coded granule/channel.
struct Coded {
    std::uint8_t block_type = 0;
    Params params;
    Spectrum ix{};
    Signs neg{};
    HuffInfo huff;
    std::size_t scalefac_compress = 0;
    std::uint32_t part2_bits = 0;
    /// Only meaningful for granule 1.
    std::array<bool, 4> scfsi{};

    [[nodiscard]] std::uint32_t part2_3_length() const { return part2_bits + huff.bits; }

    /// Apply scfsi against granule 0 of the same channel (both must be non-short).
    void apply_scfsi(const Coded& gr0);
};

/// Choose scalefac_compress with minimal part2 bits; returns (index, bits).
std::pair<std::size_t, std::uint32_t> scalefactor_compress(const Scalefactors& sf, bool short_blocks,
                                                           const std::array<bool, 4>& scfsi);

/// Decode an LSF scalefac_compress (0..511, no intensity stereo) into
/// (slen per partition, slots per partition, preflag).
std::tuple<std::array<std::uint32_t, 4>, std::array<std::size_t, 4>, bool> lsf_slen(std::size_t c, bool short_blocks);

/// Cheapest LSF scalefactor encoding for the canonical scalefactors `sf` (preflag not applied).
/// Returns (scalefac_compress, part2 bits, preflag).
std::tuple<std::size_t, std::uint32_t, bool> lsf_scalefactor_compress(const Scalefactors& sf, bool short_blocks);

/// Quantization of one granule/channel spectrum.
class Quantizer {
public:
    Quantizer(const Layout& layout, std::uint8_t block_type, const std::array<std::size_t, 23>& sfb_long,
              const std::array<double, 576>& xr, std::span<const double> xmin);

    /// Total bits (part2 + part3) for parameters, or nullopt on overflow.
    std::optional<std::uint32_t> bits(const Params& p);
    /// Ideal (noise-shaped) parameters, DESIGN §7.
    Params ideal();
    /// Raise the global gain (sf fixed) until the granule fits `max_bits`.
    Params fit(const Params& p, std::uint32_t max_bits);
    /// Outer loop (as in ISO/LAME); `p` must already fit `max_bits`.
    Params outer_loop(const Params& p, std::uint32_t max_bits);
    /// Lower the global gain (sf fixed) to use up to `target` bits.
    Params fill(const Params& p, std::uint32_t target);
    /// Final quantization and Huffman analysis.
    Coded finish(const Params& p);

private:
    [[nodiscard]] std::optional<double> band_noise(const Band& b, std::int32_t q) const;
    [[nodiscard]] std::int32_t band_q(const Band& b, double xmin) const;
    bool quantize(const Params& p);
    /// End of Huffman region0 in short blocks: 3 · sfbShort[3] (band 3 of window 0).
    [[nodiscard]] std::size_t short_region0() const {
        return layout_->short_blocks ? 3 * layout_->bands[9].lo : 36;
    }
    [[nodiscard]] std::uint32_t part2_bits(const Params& p) const;
    [[nodiscard]] Params candidate(std::span<const std::int32_t> qb, std::int32_t maxq, std::int32_t tail, bool scale,
                                   bool pre) const;
    bool feasible(const Params& p, std::uint32_t max_bits);
    Params search_gg(const Params& p, std::int32_t lo, std::int32_t hi, std::uint32_t max_bits);
    std::pair<double, std::optional<std::size_t>> over_noise(const Params& p) const;

    const Layout* layout_;
    std::uint8_t block_type_;
    const std::array<std::size_t, 23>* sfb_long_;
    std::span<const double> xmin_;
    std::array<double, 576> xabs_{};
    std::array<double, 576> x34_{};
    Signs neg_{};
    Spectrum ix_{};
};

}  // namespace mp3enc
