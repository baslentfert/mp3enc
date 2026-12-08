// Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
// they can be overridden at run time with MP3_TUNE="name=value,name=value".
#pragma once

#include <cstddef>
#include <cstdint>
#include <string_view>

namespace mp3enc {

struct Tuning {
    // Tuned on PEAQ ODG over EBU SQAM (tools/tune.py, CBR 96 + 128 kbps).
    /// ATH offset in dB (full-scale = 1.0 spectrum).
    double ath = -106.0;
    /// ATH offset at high rates: `ath` up to ath_k0 kbps per channel, `ath_hi` from ath_k1,
    /// linear in between. CBR only.
    double ath_hi = -160.0;
    double ath_k0 = 48.0;
    double ath_k1 = 64.0;
    /// Tonal masking offset: max(tmn, tmn_bark + z) dB.
    double tmn = 30.8;
    double tmn_bark = 12.5;
    /// Noise masking offset in dB.
    double nmt = 13.125;
    /// Tonality = clamp((−sfm − ton_lo) / ton_range, 0, 1).
    double ton_lo = 5.4;
    double ton_range = 27.6;
    /// Neighbourhood extension (lines) for the flatness measure.
    std::size_t ton_ext = 27;
    /// Pre-echo control: max threshold rise per long granule / per short window.
    double long_echo = 2.25;
    double short_echo = 3.9;
    /// Short blocks never demand more than this SNR (dB) per band.
    double short_snr = 27.6;
    /// Floor the previous granule's threshold at the ATH for pre-echo limiting (0 = off).
    double echo_ath = 1.0;
    /// Extra step allowance for the band without scalefactor.
    std::int32_t tail_slack = 8;
    double attack_ratio = 2.0;
    /// MS is chosen when PE_MS < ms_bias · PE_LR.
    double ms_bias = 1.25;
    /// CBR quality offset in dB.
    double cbr_q = -6.972;
    /// Share of the reservoir granule 0 may take.
    double resv_frac = 0.6;
    /// Multiplier on the default lowpass frequency.
    double lp_scale = 1.024;
    /// Allowed-noise tilt in dB per bark relative to bark 10 (positive: more noise up high).
    double tilt = 0.95;
    /// VBR quality offset (shifts every level of the Q_DB tables).
    double vbr_base = -15.5;
    /// CBR encodes at 32 kHz when the lowpass is at or below this (Hz); 0 disables.
    double resample_lp = 17500.0;
    /// Outer-loop iterations after a budget fit (0 = off).
    double outer_iter = 8.0;
    /// CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables).
    double lsf_kbps = 40.0;
    /// VBR encodes as MPEG-2 LSF from this V level up (10 disables).
    double lsf_vbr = 6.0;
    /// Extra VBR Q_DB when coding at an LSF rate.
    double lsf_q = 0.0;

    /// ATH offset in dB for a stream of `kbps_per_ch` kbps per coded channel.
    [[nodiscard]] double ath_at(double kbps_per_ch) const;

    /// Defaults overridden by a MP3_TUNE-style spec; throws std::invalid_argument on bad input
    /// (the Rust version panics).
    static Tuning parse(std::string_view spec);
};

/// Process-wide tuning (defaults + MP3_TUNE), read once.
const Tuning& tuning();

}  // namespace mp3enc
