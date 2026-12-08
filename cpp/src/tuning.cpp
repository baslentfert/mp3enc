#include "tuning.hpp"

#include <algorithm>
#include <cerrno>
#include <cstdlib>
#include <stdexcept>
#include <string>

#include "util.hpp"

namespace mp3enc {

double Tuning::ath_at(double kbps_per_ch) const {
    const double t = clampf((kbps_per_ch - ath_k0) / fmax(ath_k1 - ath_k0, 1e-9), 0.0, 1.0);
    return ath + t * (ath_hi - ath);
}

namespace {

std::string_view trim(std::string_view s) {
    const auto ws = [](char c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v'; };
    while (!s.empty() && ws(s.front())) s.remove_prefix(1);
    while (!s.empty() && ws(s.back())) s.remove_suffix(1);
    return s;
}

bool parse_double(std::string_view s, double& out) {
    if (s.empty() || s.front() == ' ') return false;
    const std::string str(s);
    char* end = nullptr;
    errno = 0;
    out = std::strtod(str.c_str(), &end);
    return end == str.c_str() + str.size();
}

}  // namespace

Tuning Tuning::parse(std::string_view spec) {
    Tuning t;
    while (!spec.empty()) {
        const auto comma = spec.find(',');
        const std::string_view item = spec.substr(0, comma);
        spec = comma == std::string_view::npos ? std::string_view{} : spec.substr(comma + 1);
        if (item.empty()) continue;
        const auto eq = item.find('=');
        if (eq == std::string_view::npos) throw std::invalid_argument("MP3_TUNE: bad item " + std::string(item));
        const std::string_view k = trim(item.substr(0, eq));
        double x = 0.0;
        if (!parse_double(trim(item.substr(eq + 1)), x))
            throw std::invalid_argument("MP3_TUNE: bad value " + std::string(item));
        if (k == "ath") t.ath = x;
        else if (k == "ath_hi") t.ath_hi = x;
        else if (k == "ath_k0") t.ath_k0 = x;
        else if (k == "ath_k1") t.ath_k1 = x;
        else if (k == "tmn") t.tmn = x;
        else if (k == "tmn_bark") t.tmn_bark = x;
        else if (k == "nmt") t.nmt = x;
        else if (k == "ton_lo") t.ton_lo = x;
        else if (k == "ton_range") t.ton_range = x;
        else if (k == "ton_ext") t.ton_ext = as_int<std::size_t>(fmax(std::round(x), 0.0));
        else if (k == "long_echo") t.long_echo = x;
        else if (k == "short_echo") t.short_echo = x;
        else if (k == "short_snr") t.short_snr = x;
        else if (k == "echo_ath") t.echo_ath = x;
        else if (k == "tail_slack") t.tail_slack = as_int<std::int32_t>(std::round(x));
        else if (k == "attack_ratio") t.attack_ratio = x;
        else if (k == "ms_bias") t.ms_bias = x;
        else if (k == "cbr_q") t.cbr_q = x;
        else if (k == "resv_frac") t.resv_frac = x;
        else if (k == "lp_scale") t.lp_scale = x;
        else if (k == "tilt") t.tilt = x;
        else if (k == "vbr_base") t.vbr_base = x;
        else if (k == "resample_lp") t.resample_lp = x;
        else if (k == "outer_iter") t.outer_iter = x;
        else if (k == "lsf_kbps") t.lsf_kbps = x;
        else if (k == "lsf_vbr") t.lsf_vbr = x;
        else if (k == "lsf_q") t.lsf_q = x;
        else throw std::invalid_argument("MP3_TUNE: unknown parameter " + std::string(k));
    }
    return t;
}

const Tuning& tuning() {
    static const Tuning t = [] {
        const char* spec = std::getenv("MP3_TUNE");
        return spec ? Tuning::parse(spec) : Tuning{};
    }();
    return t;
}

}  // namespace mp3enc
