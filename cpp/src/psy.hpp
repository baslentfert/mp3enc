// MDCT-domain psychoacoustic model (DESIGN §5). Spectrum units: full scale = 1.0.
#pragma once

#include <array>
#include <cstddef>
#include <utility>
#include <variant>
#include <vector>

#include "bands.hpp"

namespace mp3enc {

double bark(double f);
/// Absolute threshold of hearing in dB SPL (Terhardt), f in Hz.
double ath_db(double f_hz);

/// Per-channel model state: thresholds (pre-ATH, after pre-echo limiting) of the previous
/// granule — none, long (22 bands) or the limited thresholds of the last short window (13).
struct PsyState {
    std::variant<std::monostate, std::array<double, 22>, std::array<double, 13>> prev;
};

/// Band energies and allowed noise, indexed like Layout::bands.
struct BandStats {
    std::vector<double> en;
    std::vector<double> xmin;
};

class Psy {
public:
    Psy(const Layouts& layouts, double q_db, double ath_off);

    BandStats analyze(PsyState& state, const Layout& layout, const std::array<double, 576>& xr) const;

private:
    /// Precomputed per-part tables for one layout.
    struct PartTables {
        std::size_t parts = 0;
        /// Linear spreading factor, [maskee * parts + masker].
        std::vector<double> spread;
        /// 1 / Σ_j spread[b][j] (model-2 style renormalization).
        std::vector<double> norm;
        /// ATH energy per part (band width × min line ATH).
        std::vector<double> ath;
        /// Tonal masking offset in dB per part.
        std::vector<double> tmn_db;
        /// Spectral tilt of the allowed noise: 10^(tilt·(z − 10)/10).
        std::vector<double> tilt;

        PartTables(const Layout& layout, double ath_off);
    };

    PartTables long_;
    PartTables short_;
    /// 10^(Q_DB/10).
    double q_gain_;
    /// Long band line ranges (to map a long threshold onto short bands).
    std::vector<std::pair<std::size_t, std::size_t>> long_bands_;
};

/// Perceptual entropy estimate: Σ W_b · ½·log2(max(1, en_b / xmin_b)).
double perceptual_entropy(const Layout& layout, const std::vector<double>& en, const std::vector<double>& xmin);

/// Band energies of a spectrum.
std::vector<double> band_energies(const Layout& layout, const std::array<double, 576>& xr);

}  // namespace mp3enc
