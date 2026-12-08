//! Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
//! they can be overridden at run time with `MP3_TUNE="name=value,name=value"`.

use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Tuning {
    /// ATH offset in dB (full-scale = 1.0 spectrum).
    pub ath: f64,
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
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            ath: -110.0,
            tmn: 29.0,
            tmn_bark: 14.5,
            nmt: 6.0,
            ton_lo: 6.0,
            ton_range: 24.0,
            ton_ext: 8,
            long_echo: 2.0,
            short_echo: 2.0,
            short_snr: 30.0,
            tail_slack: 8,
            attack_ratio: 10.0,
            ms_bias: 1.0,
            cbr_q: 0.0,
            resv_frac: 0.6,
            lp_scale: 1.0,
        }
    }
}

impl Tuning {
    fn from_env() -> Tuning {
        let mut t = Tuning::default();
        let Ok(spec) = std::env::var("MP3_TUNE") else { return t };
        for item in spec.split(',').filter(|s| !s.is_empty()) {
            let (k, v) = item.split_once('=').unwrap_or_else(|| panic!("MP3_TUNE: bad item {item}"));
            let x: f64 = v.trim().parse().unwrap_or_else(|_| panic!("MP3_TUNE: bad value {item}"));
            match k.trim() {
                "ath" => t.ath = x,
                "tmn" => t.tmn = x,
                "tmn_bark" => t.tmn_bark = x,
                "nmt" => t.nmt = x,
                "ton_lo" => t.ton_lo = x,
                "ton_range" => t.ton_range = x,
                "ton_ext" => t.ton_ext = x.round().max(0.0) as usize,
                "long_echo" => t.long_echo = x,
                "short_echo" => t.short_echo = x,
                "short_snr" => t.short_snr = x,
                "tail_slack" => t.tail_slack = x.round() as i32,
                "attack_ratio" => t.attack_ratio = x,
                "ms_bias" => t.ms_bias = x,
                "cbr_q" => t.cbr_q = x,
                "resv_frac" => t.resv_frac = x,
                "lp_scale" => t.lp_scale = x,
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
