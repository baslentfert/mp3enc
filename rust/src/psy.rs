//! MDCT-domain psychoacoustic model (DESIGN §5). Spectrum units: full scale = 1.0.

use crate::bands::{Layout, Layouts};

/// *(tuned)* ATH level offset (full-scale units; −100.3 maps 96 dB SPL to a full-scale sine).
pub const ATH_OFFSET_DB: f64 = -110.0;
/// Small energy added in the tonality measure (full-scale units).
const TONALITY_EPS: f64 = 1e-14;
/// Short-block pre-echo limit never asks for more than this SNR (dB) in a band.
pub const SHORT_MAX_SNR: f64 = 30.0;

pub fn bark(f: f64) -> f64 {
    13.0 * (0.00076 * f).atan() + 3.5 * (f / 7500.0).powi(2).atan()
}

/// Absolute threshold of hearing in dB SPL (Terhardt), f in Hz.
pub fn ath_db(f_hz: f64) -> f64 {
    let f = (f_hz / 1000.0).max(0.02);
    3.64 * f.powf(-0.8) - 6.5 * (-0.6 * (f - 3.3).powi(2)).exp() + 0.001 * f.powi(4)
}

/// Schroeder spreading function in dB, dz = maskee − masker (bark).
fn spreading_db(dz: f64) -> f64 {
    let t = dz + 0.474;
    15.81 + 7.5 * t - 17.5 * (1.0 + t * t).sqrt()
}

/// Precomputed per-part tables for one layout.
struct PartTables {
    parts: usize,
    /// Linear spreading factor, `[maskee * parts + masker]`.
    spread: Vec<f64>,
    /// 1 / Σ_j spread[b][j] (model-2 style renormalization).
    norm: Vec<f64>,
    /// ATH energy per part (band width × min line ATH).
    ath: Vec<f64>,
    /// Tonal masking offset in dB per part: max(29, 14.5 + z).
    tmn_db: Vec<f64>,
    /// Spectral tilt of the allowed noise: 10^(tilt·(z − 10)/10) (1.0 when tilt = 0).
    tilt: Vec<f64>,
}

impl PartTables {
    fn new(layout: &Layout, ath_off: f64) -> PartTables {
        let parts = layout.parts;
        let mut z = vec![0.0; parts];
        let mut ath = vec![0.0; parts];
        for b in layout.bands.iter().filter(|b| b.window == 0) {
            let center = (b.lo + b.hi) as f64 / 2.0 * layout.line_hz;
            z[b.part] = bark(center);
            let min_line = (b.lo..b.hi)
                .map(|i| 10f64.powf((ath_db((i as f64 + 0.5) * layout.line_hz) + ath_off) / 10.0))
                .fold(f64::INFINITY, f64::min);
            ath[b.part] = (b.hi - b.lo) as f64 * min_line;
        }
        let mut spread = vec![0.0; parts * parts];
        for b in 0..parts {
            for j in 0..parts {
                let sf = spreading_db(z[b] - z[j]);
                spread[b * parts + j] = if sf < -60.0 { 0.0 } else { 10f64.powf(sf / 10.0) };
            }
        }
        let norm = (0..parts).map(|b| 1.0 / spread[b * parts..(b + 1) * parts].iter().sum::<f64>()).collect();
        let tn = crate::tuning::get();
        let tmn_db = z.iter().map(|&zb| (tn.tmn_bark + zb).max(tn.tmn)).collect();
        let tilt = z.iter().map(|&zb| 10f64.powf(tn.tilt * (zb - 10.0) / 10.0)).collect();
        PartTables { parts, spread, norm, ath, tmn_db, tilt }
    }
}

pub struct Psy {
    long: PartTables,
    short: PartTables,
    /// 10^(Q_DB/10).
    q_gain: f64,
    /// Long band line ranges (to map a long threshold onto short bands).
    long_bands: Vec<(usize, usize)>,
}

/// Per-channel model state.
#[derive(Default)]
pub struct PsyState {
    prev: PrevThr,
}

/// Thresholds (pre-ATH, after pre-echo limiting) of the previous granule.
#[derive(Default)]
enum PrevThr {
    #[default]
    None,
    Long([f64; 22]),
    /// Limited thresholds of the last short window (window 2), per short band.
    Short([f64; 13]),
}

/// Band energies and allowed noise, indexed like `Layout::bands`.
#[derive(Clone, Default)]
pub struct BandStats {
    pub en: Vec<f64>,
    pub xmin: Vec<f64>,
}

impl Psy {
    pub fn new(layouts: &Layouts, q_db: f64, ath_off: f64) -> Psy {
        Psy {
            long: PartTables::new(&layouts.long, ath_off),
            short: PartTables::new(&layouts.short, ath_off),
            q_gain: 10f64.powf(q_db / 10.0),
            long_bands: layouts.long.bands.iter().map(|b| (b.start, b.end)).collect(),
        }
    }

    pub fn analyze(&self, state: &mut PsyState, layout: &Layout, xr: &[f64; 576]) -> BandStats {
        let tabs = if layout.short { &self.short } else { &self.long };
        let nb = layout.bands.len();
        let mut en = vec![0.0; nb];
        for (e, band) in en.iter_mut().zip(layout.bands.iter()) {
            *e = xr[band.start..band.end].iter().map(|x| x * x).sum();
        }

        // Tonality (long blocks only): flatness over the band widened by max(8, W) lines
        // on each side, via prefix sums of p and ln p.
        let mut tonality = vec![0.0; nb];
        if !layout.short {
            let mut cp = [0.0f64; 577];
            let mut cl = [0.0f64; 577];
            for i in 0..576 {
                let p = xr[i] * xr[i] + TONALITY_EPS;
                cp[i + 1] = cp[i] + p;
                cl[i + 1] = cl[i] + p.ln();
            }
            for (t, band) in tonality.iter_mut().zip(layout.bands.iter()) {
                let ext = band.width().max(crate::tuning::get().ton_ext);
                let lo = band.start.saturating_sub(ext);
                let hi = (band.end + ext).min(576);
                let n = (hi - lo) as f64;
                let geo_over_mean = ((cl[hi] - cl[lo]) / n).exp() / ((cp[hi] - cp[lo]) / n);
                let sfm = 10.0 * geo_over_mean.log10();
                *t = ((-sfm - crate::tuning::get().ton_lo) / crate::tuning::get().ton_range).clamp(0.0, 1.0);
            }
        }
        // Masker energy after the tonality-dependent offset: en · 10^(−o/10).
        let src: Vec<f64> = layout
            .bands
            .iter()
            .zip(en.iter().zip(tonality.iter()))
            .map(|(band, (&e, &t))| {
                let o = t * tabs.tmn_db[band.part] + (1.0 - t) * crate::tuning::get().nmt;
                e * 10f64.powf(-o / 10.0)
            })
            .collect();

        // Spreading within each window (long blocks: one window), renormalized.
        let mut thr = vec![0.0; nb];
        for (b, band) in layout.bands.iter().enumerate() {
            let row = &tabs.spread[band.part * tabs.parts..(band.part + 1) * tabs.parts];
            let s: f64 = layout
                .bands
                .iter()
                .zip(src.iter())
                .filter(|(m, _)| m.window == band.window)
                .map(|(m, s)| s * row[m.part])
                .sum();
            thr[b] = s * tabs.norm[band.part];
        }

        // Pre-echo control.
        if layout.short {
            // Per short band across windows: thr ≤ 2·(previous window's limited thr),
            // floored at en·10^(−SHORT_MAX_SNR/10). Window 0 looks at the previous granule.
            let mut before = [f64::INFINITY; 13];
            match &state.prev {
                PrevThr::Short(p) => before = *p,
                PrevThr::Long(p) => {
                    for band in layout.bands.iter().filter(|b| b.window == 0) {
                        // Short lines carry 3× the energy of long lines.
                        let line = 3 * (band.lo + band.hi) / 2;
                        if let Some(l) = self.long_bands.iter().position(|&(a, e)| line >= a && line < e) {
                            let (a, e) = self.long_bands[l];
                            before[band.part] = 3.0 * p[l] / (e - a) as f64 * band.width() as f64;
                        }
                    }
                }
                PrevThr::None => {}
            }
            let floor = 10f64.powf(-crate::tuning::get().short_snr / 10.0);
            let rise = crate::tuning::get().short_echo;
            for w in 0..3 {
                for (sb, bf) in before.iter_mut().enumerate() {
                    let b = 3 * sb + w;
                    thr[b] = thr[b].min(rise * *bf).max(en[b] * floor);
                    *bf = thr[b];
                }
            }
            state.prev = PrevThr::Short(before);
        } else {
            let tn = crate::tuning::get();
            if let PrevThr::Long(prev) = &state.prev {
                for (b, (t, p)) in thr.iter_mut().zip(prev.iter()).enumerate() {
                    // Floor the previous threshold (digital silence would otherwise pin it at 0).
                    let p = if tn.echo_ath > 0.0 { p.max(tabs.ath[layout.bands[b].part]) } else { *p };
                    *t = t.min(tn.long_echo * p);
                }
            }
            let mut keep = [0.0; 22];
            keep.copy_from_slice(&thr);
            state.prev = PrevThr::Long(keep);
        }

        let xmin = layout
            .bands
            .iter()
            .zip(thr.iter())
            .map(|(band, &t)| (t * tabs.tilt[band.part]).max(tabs.ath[band.part]) * self.q_gain)
            .collect();
        BandStats { en, xmin }
    }
}

/// Perceptual entropy estimate: Σ W_b · ½·log2(max(1, en_b / xmin_b)).
pub fn perceptual_entropy(layout: &Layout, en: &[f64], xmin: &[f64]) -> f64 {
    layout
        .bands
        .iter()
        .zip(en.iter().zip(xmin.iter()))
        .map(|(b, (&e, &x))| b.width() as f64 * 0.5 * (e / x).max(1.0).log2())
        .sum()
}

/// Band energies of a spectrum.
pub fn band_energies(layout: &Layout, xr: &[f64; 576]) -> Vec<f64> {
    layout.bands.iter().map(|b| xr[b.start..b.end].iter().map(|x| x * x).sum()).collect()
}
