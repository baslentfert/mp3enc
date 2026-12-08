#include "psy.hpp"

#include <algorithm>
#include <cmath>
#include <limits>

#include "tuning.hpp"
#include "util.hpp"

namespace mp3enc {

namespace {

/// Small energy added in the tonality measure (full-scale units).
constexpr double TONALITY_EPS = 1e-14;

/// Schroeder spreading function in dB, dz = maskee − masker (bark).
double spreading_db(double dz) {
    const double t = dz + 0.474;
    return 15.81 + 7.5 * t - 17.5 * std::sqrt(1.0 + t * t);
}

double sum_squares(const std::array<double, 576>& xr, std::size_t a, std::size_t b) {
    double s = -0.0;  // Rust f64 Sum starts at −0.0
    for (std::size_t i = a; i < b; ++i) s += xr[i] * xr[i];
    return s;
}

}  // namespace

double bark(double f) { return 13.0 * std::atan(0.00076 * f) + 3.5 * std::atan(powi(f / 7500.0, 2)); }

double ath_db(double f_hz) {
    const double f = fmax(f_hz / 1000.0, 0.02);
    return 3.64 * std::pow(f, -0.8) - 6.5 * std::exp(-0.6 * powi(f - 3.3, 2)) + 0.001 * powi(f, 4);
}

Psy::PartTables::PartTables(const Layout& layout, double ath_off) : parts(layout.parts) {
    std::vector<double> z(parts, 0.0);
    ath.assign(parts, 0.0);
    for (const Band& b : layout.bands) {
        if (b.window != 0) continue;
        const double center = static_cast<double>(b.lo + b.hi) / 2.0 * layout.line_hz;
        z[b.part] = bark(center);
        double min_line = std::numeric_limits<double>::infinity();
        for (std::size_t i = b.lo; i < b.hi; ++i)
            min_line = fmin(min_line, std::pow(10.0, (ath_db((static_cast<double>(i) + 0.5) * layout.line_hz) + ath_off) / 10.0));
        ath[b.part] = static_cast<double>(b.hi - b.lo) * min_line;
    }
    spread.assign(parts * parts, 0.0);
    for (std::size_t b = 0; b < parts; ++b) {
        for (std::size_t j = 0; j < parts; ++j) {
            const double sf = spreading_db(z[b] - z[j]);
            spread[b * parts + j] = sf < -60.0 ? 0.0 : std::pow(10.0, sf / 10.0);
        }
    }
    norm.resize(parts);
    for (std::size_t b = 0; b < parts; ++b) {
        double s = -0.0;
        for (std::size_t j = 0; j < parts; ++j) s += spread[b * parts + j];
        norm[b] = 1.0 / s;
    }
    const Tuning& tn = tuning();
    tmn_db.resize(parts);
    tilt.resize(parts);
    for (std::size_t b = 0; b < parts; ++b) {
        tmn_db[b] = fmax(tn.tmn_bark + z[b], tn.tmn);
        tilt[b] = std::pow(10.0, tn.tilt * (z[b] - 10.0) / 10.0);
    }
}

Psy::Psy(const Layouts& layouts, double q_db, double ath_off)
    : long_(layouts.long_layout, ath_off), short_(layouts.short_layout, ath_off), q_gain_(std::pow(10.0, q_db / 10.0)) {
    for (const Band& b : layouts.long_layout.bands) long_bands_.emplace_back(b.start, b.end);
}

BandStats Psy::analyze(PsyState& state, const Layout& layout, const std::array<double, 576>& xr) const {
    const PartTables& tabs = layout.short_blocks ? short_ : long_;
    const Tuning& tn = tuning();
    const std::size_t nb = layout.bands.size();
    std::vector<double> en(nb);
    for (std::size_t b = 0; b < nb; ++b) en[b] = sum_squares(xr, layout.bands[b].start, layout.bands[b].end);

    // Tonality (long blocks only): flatness over the band widened by max(8, W) lines
    // on each side, via prefix sums of p and ln p.
    std::vector<double> tonality(nb, 0.0);
    if (!layout.short_blocks) {
        std::array<double, 577> cp{};
        std::array<double, 577> cl{};
        for (std::size_t i = 0; i < 576; ++i) {
            const double p = xr[i] * xr[i] + TONALITY_EPS;
            cp[i + 1] = cp[i] + p;
            cl[i + 1] = cl[i] + std::log(p);
        }
        for (std::size_t b = 0; b < nb; ++b) {
            const Band& band = layout.bands[b];
            const std::size_t ext = std::max(band.width(), tn.ton_ext);
            const std::size_t lo = band.start >= ext ? band.start - ext : 0;
            const std::size_t hi = std::min<std::size_t>(band.end + ext, 576);
            const auto n = static_cast<double>(hi - lo);
            const double geo_over_mean = std::exp((cl[hi] - cl[lo]) / n) / ((cp[hi] - cp[lo]) / n);
            const double sfm = 10.0 * std::log10(geo_over_mean);
            tonality[b] = clampf((-sfm - tn.ton_lo) / tn.ton_range, 0.0, 1.0);
        }
    }
    // Masker energy after the tonality-dependent offset: en · 10^(−o/10).
    std::vector<double> src(nb);
    for (std::size_t b = 0; b < nb; ++b) {
        const double t = tonality[b];
        const double o = t * tabs.tmn_db[layout.bands[b].part] + (1.0 - t) * tn.nmt;
        src[b] = en[b] * std::pow(10.0, -o / 10.0);
    }

    // Spreading within each window (long blocks: one window), renormalized.
    std::vector<double> thr(nb, 0.0);
    for (std::size_t b = 0; b < nb; ++b) {
        const Band& band = layout.bands[b];
        const double* row = &tabs.spread[band.part * tabs.parts];
        double s = -0.0;
        for (std::size_t m = 0; m < nb; ++m)
            if (layout.bands[m].window == band.window) s += src[m] * row[layout.bands[m].part];
        thr[b] = s * tabs.norm[band.part];
    }

    // Pre-echo control.
    if (layout.short_blocks) {
        // Per short band across windows: thr ≤ rise·(previous window's limited thr),
        // floored at en·10^(−short_snr/10). Window 0 looks at the previous granule.
        std::array<double, 13> before;
        before.fill(std::numeric_limits<double>::infinity());
        if (const auto* ps = std::get_if<std::array<double, 13>>(&state.prev)) {
            before = *ps;
        } else if (const auto* pl = std::get_if<std::array<double, 22>>(&state.prev)) {
            for (const Band& band : layout.bands) {
                if (band.window != 0) continue;
                // Short lines carry 3× the energy of long lines.
                const std::size_t line = 3 * (band.lo + band.hi) / 2;
                for (std::size_t l = 0; l < long_bands_.size(); ++l) {
                    const auto [a, e] = long_bands_[l];
                    if (line >= a && line < e) {
                        before[band.part] = 3.0 * (*pl)[l] / static_cast<double>(e - a) * static_cast<double>(band.width());
                        break;
                    }
                }
            }
        }
        const double floor = std::pow(10.0, -tn.short_snr / 10.0);
        const double rise = tn.short_echo;
        for (std::size_t w = 0; w < 3; ++w) {
            for (std::size_t sb = 0; sb < 13; ++sb) {
                const std::size_t b = 3 * sb + w;
                thr[b] = fmax(fmin(thr[b], rise * before[sb]), en[b] * floor);
                before[sb] = thr[b];
            }
        }
        state.prev = before;
    } else {
        if (const auto* prev = std::get_if<std::array<double, 22>>(&state.prev)) {
            for (std::size_t b = 0; b < thr.size() && b < 22; ++b) {
                // Floor the previous threshold (digital silence would otherwise pin it at 0).
                const double p = tn.echo_ath > 0.0 ? fmax((*prev)[b], tabs.ath[layout.bands[b].part]) : (*prev)[b];
                thr[b] = fmin(thr[b], tn.long_echo * p);
            }
        }
        std::array<double, 22> keep{};
        std::copy_n(thr.begin(), 22, keep.begin());
        state.prev = keep;
    }

    std::vector<double> xmin(nb);
    for (std::size_t b = 0; b < nb; ++b) {
        const std::size_t part = layout.bands[b].part;
        xmin[b] = fmax(thr[b] * tabs.tilt[part], tabs.ath[part]) * q_gain_;
    }
    return BandStats{std::move(en), std::move(xmin)};
}

double perceptual_entropy(const Layout& layout, const std::vector<double>& en, const std::vector<double>& xmin) {
    double s = -0.0;
    const std::size_t n = std::min({layout.bands.size(), en.size(), xmin.size()});
    for (std::size_t b = 0; b < n; ++b)
        s += static_cast<double>(layout.bands[b].width()) * 0.5 * std::log2(fmax(en[b] / xmin[b], 1.0));
    return s;
}

std::vector<double> band_energies(const Layout& layout, const std::array<double, 576>& xr) {
    std::vector<double> en;
    en.reserve(layout.bands.size());
    for (const Band& b : layout.bands) en.push_back(sum_squares(xr, b.start, b.end));
    return en;
}

}  // namespace mp3enc
