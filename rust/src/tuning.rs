//! Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
//! they can be overridden at run time with `MP3_TUNE="name=value,name=value"`.

use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Tuning {
    /// ATH offset in dB (full-scale = 1.0 spectrum).
    pub ath: f64,
    /// ATH offset at high rates: `ath` up to ath_k0 kbps per channel, `ath_hi` from ath_k1,
    /// linear in between. CBR only.
    pub ath_hi: f64,
    pub ath_k0: f64,
    pub ath_k1: f64,
    /// Tonal masking offset: max(tmn, tmn_bark + z) dB.
    pub tmn: f64,
    pub tmn_bark: f64,
    /// Noise masking offset in dB.
    pub nmt: f64,
    /// Tonality = clamp((−sfm − ton_lo) / ton_range, 0, 1).
    pub ton_lo: f64,
    pub ton_range: f64,
    /// Neighbourhood extension (lines) for the flatness measure.
    pub ton_ext: usize,
    /// Pre-echo control: max threshold rise per long granule / per short window.
    pub long_echo: f64,
    pub short_echo: f64,
    /// Short blocks never demand more than this SNR (dB) per band.
    pub short_snr: f64,
    /// Floor the previous granule's threshold at the ATH for pre-echo limiting (0 = off).
    pub echo_ath: f64,
    /// Extra step allowance for the band without scalefactor.
    pub tail_slack: i32,
    pub attack_ratio: f64,
    /// MS is chosen when PE_MS < ms_bias · PE_LR.
    pub ms_bias: f64,
    /// CBR quality offset in dB (VBR uses −13 + 1.5·V).
    pub cbr_q: f64,
    /// Share of the reservoir granule 0 may take.
    pub resv_frac: f64,
    /// Multiplier on the default lowpass frequency.
    pub lp_scale: f64,
    /// Allowed-noise tilt in dB per bark relative to bark 10 (positive: more noise up high).
    pub tilt: f64,
    /// VBR quality offset: Q_DB = vbr_base + 3.3·V.
    pub vbr_base: f64,
    /// CBR encodes at 32 kHz when the lowpass is at or below this (Hz); 0 disables.
    pub resample_lp: f64,
    /// Outer-loop iterations after a budget fit (0 = off).
    pub outer_iter: f64,
    /// CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables).
    pub lsf_kbps: f64,
    /// VBR encodes as MPEG-2 LSF from this V level up (10 disables).
    pub lsf_vbr: f64,
    /// Extra VBR Q_DB when coding at an LSF rate.
    pub lsf_q: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            // Tuned on PEAQ ODG over EBU SQAM (tools/tune.py, CBR 96 + 128 kbps).
            ath: -106.0,
            ath_hi: -160.0,
            ath_k0: 48.0,
            ath_k1: 64.0,
            tmn: 30.8,
            tmn_bark: 12.5,
            nmt: 13.125,
            ton_lo: 5.4,
            ton_range: 27.6,
            ton_ext: 27,
            long_echo: 2.25,
            short_echo: 3.9,
            short_snr: 27.6,
            echo_ath: 1.0,
            tail_slack: 8,
            attack_ratio: 2.0,
            ms_bias: 1.25,
            cbr_q: -6.972,
            resv_frac: 0.6,
            lp_scale: 1.024,
            tilt: 0.95,
            vbr_base: -15.5,
            resample_lp: 17500.0,
            outer_iter: 8.0,
            lsf_kbps: 40.0,
            lsf_vbr: 6.0,
            lsf_q: 0.0,
        }
    }
}

impl Tuning {
    /// ATH offset in dB for a stream of `kbps_per_ch` kbps per coded channel.
    pub fn ath_at(&self, kbps_per_ch: f64) -> f64 {
        let t = ((kbps_per_ch - self.ath_k0) / (self.ath_k1 - self.ath_k0).max(1e-9)).clamp(0.0, 1.0);
        self.ath + t * (self.ath_hi - self.ath)
    }

    fn from_env() -> Tuning {
        let mut t = Tuning::default();
        let Ok(spec) = std::env::var("MP3_TUNE") else { return t };
        for item in spec.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = item.split_once('=').unwrap_or_else(|| panic!("MP3_TUNE: bad item {item}"));
            let x: f64 = v.trim().parse().unwrap_or_else(|_| panic!("MP3_TUNE: bad value {item}"));
            match k.trim() {
                "ath" => t.ath = x,
                "ath_hi" => t.ath_hi = x,
                "ath_k0" => t.ath_k0 = x,
                "ath_k1" => t.ath_k1 = x,
                "tmn" => t.tmn = x,
                "tmn_bark" => t.tmn_bark = x,
                "nmt" => t.nmt = x,
                "ton_lo" => t.ton_lo = x,
                "ton_range" => t.ton_range = x,
                "ton_ext" => t.ton_ext = x.round().max(0.0) as usize,
                "long_echo" => t.long_echo = x,
                "short_echo" => t.short_echo = x,
                "short_snr" => t.short_snr = x,
                "echo_ath" => t.echo_ath = x,
                "tail_slack" => t.tail_slack = x.round() as i32,
                "attack_ratio" => t.attack_ratio = x,
                "ms_bias" => t.ms_bias = x,
                "cbr_q" => t.cbr_q = x,
                "resv_frac" => t.resv_frac = x,
                "lp_scale" => t.lp_scale = x,
                "tilt" => t.tilt = x,
                "vbr_base" => t.vbr_base = x,
                "resample_lp" => t.resample_lp = x,
                "outer_iter" => t.outer_iter = x,
                "lsf_kbps" => t.lsf_kbps = x,
                "lsf_vbr" => t.lsf_vbr = x,
                "lsf_q" => t.lsf_q = x,
                other => panic!("MP3_TUNE: unknown parameter {other}"),
            }
        }
        t
    }
}

pub fn get() -> &'static Tuning {
    static T: OnceLock<Tuning> = OnceLock::new();
    T.get_or_init(Tuning::from_env)
}
