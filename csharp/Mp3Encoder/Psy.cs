namespace Mp3Encoder;

/// <summary>Band energies and allowed noise, indexed like Layout.Bands.</summary>
public sealed class BandStats
{
    public double[] En = [];
    public double[] Xmin = [];
}

/// <summary>Per-channel model state: thresholds (pre-ATH, after pre-echo limiting) of the previous granule.</summary>
public sealed class PsyState
{
    internal enum PrevKind { None, Long, Short }

    internal PrevKind Kind = PrevKind.None;
    /// <summary>Long: 22 thresholds. Short: limited thresholds of the last short window per short band (13).</summary>
    internal readonly double[] Long = new double[22];
    internal readonly double[] Short = new double[13];
}

/// <summary>MDCT-domain psychoacoustic model (DESIGN §5). Spectrum units: full scale = 1.0.</summary>
public sealed class Psy
{
    /// <summary>Small energy added in the tonality measure (full-scale units).</summary>
    private const double TonalityEps = 1e-14;

    public static double Bark(double f)
    {
        double r = f / 7500.0;
        return 13.0 * Math.Atan(0.00076 * f) + 3.5 * Math.Atan(r * r);
    }

    /// <summary>Absolute threshold of hearing in dB SPL (Terhardt), f in Hz.</summary>
    public static double AthDb(double fHz)
    {
        double f = RustMath.FMax(fHz / 1000.0, 0.02);
        double d = f - 3.3;
        double f2 = f * f;
        // Rust powi(2) = d·d, powi(4) = (f·f)·(f·f).
        return 3.64 * Math.Pow(f, -0.8) - 6.5 * Math.Exp(-0.6 * (d * d)) + 0.001 * (f2 * f2);
    }

    /// <summary>Schroeder spreading function in dB, dz = maskee − masker (bark).</summary>
    private static double SpreadingDb(double dz)
    {
        double t = dz + 0.474;
        return 15.81 + 7.5 * t - 17.5 * Math.Sqrt(1.0 + t * t);
    }

    /// <summary>Precomputed per-part tables for one layout.</summary>
    private sealed class PartTables
    {
        public readonly int Parts;
        /// <summary>Linear spreading factor, [maskee * parts + masker].</summary>
        public readonly double[] Spread;
        /// <summary>1 / Σ_j spread[b][j] (model-2 style renormalization).</summary>
        public readonly double[] Norm;
        /// <summary>ATH energy per part (band width × min line ATH).</summary>
        public readonly double[] Ath;
        /// <summary>Tonal masking offset in dB per part.</summary>
        public readonly double[] TmnDb;
        /// <summary>Spectral tilt of the allowed noise: 10^(tilt·(z − 10)/10).</summary>
        public readonly double[] Tilt;

        public PartTables(Layout layout, double athOff)
        {
            int parts = layout.Parts;
            Parts = parts;
            var z = new double[parts];
            Ath = new double[parts];
            foreach (var b in layout.Bands)
            {
                if (b.Window != 0) continue;
                double center = (b.Lo + b.Hi) / 2.0 * layout.LineHz;
                z[b.Part] = Bark(center);
                double minLine = double.PositiveInfinity;
                for (int i = b.Lo; i < b.Hi; i++)
                    minLine = RustMath.FMin(minLine, LibM.Exp10((AthDb((i + 0.5) * layout.LineHz) + athOff) / 10.0));
                Ath[b.Part] = (b.Hi - b.Lo) * minLine;
            }
            Spread = new double[parts * parts];
            for (int b = 0; b < parts; b++)
                for (int j = 0; j < parts; j++)
                {
                    double sf = SpreadingDb(z[b] - z[j]);
                    Spread[b * parts + j] = sf < -60.0 ? 0.0 : LibM.Exp10(sf / 10.0);
                }
            Norm = new double[parts];
            for (int b = 0; b < parts; b++)
            {
                double s = -0.0;
                for (int j = 0; j < parts; j++) s += Spread[b * parts + j];
                Norm[b] = 1.0 / s;
            }
            var tn = Tuning.Get();
            TmnDb = new double[parts];
            Tilt = new double[parts];
            for (int b = 0; b < parts; b++)
            {
                TmnDb[b] = RustMath.FMax(tn.TmnBark + z[b], tn.Tmn);
                Tilt[b] = LibM.Exp10(tn.Tilt * (z[b] - 10.0) / 10.0);
            }
        }
    }

    private readonly PartTables _long;
    private readonly PartTables _short;
    /// <summary>10^(Q_DB/10).</summary>
    private readonly double _qGain;
    /// <summary>Long band line ranges (to map a long threshold onto short bands).</summary>
    private readonly (int Start, int End)[] _longBands;

    public Psy(Layouts layouts, double qDb, double athOff)
    {
        _long = new PartTables(layouts.Long, athOff);
        _short = new PartTables(layouts.Short, athOff);
        _qGain = LibM.Exp10(qDb / 10.0);
        _longBands = new (int, int)[layouts.Long.Bands.Length];
        for (int i = 0; i < _longBands.Length; i++)
            _longBands[i] = (layouts.Long.Bands[i].Start, layouts.Long.Bands[i].End);
    }

    public BandStats Analyze(PsyState state, Layout layout, ReadOnlySpan<double> xr)
    {
        var tn = Tuning.Get();
        var tabs = layout.Short ? _short : _long;
        var bands = layout.Bands;
        int nb = bands.Length;
        var en = new double[nb];
        for (int b = 0; b < nb; b++)
        {
            double s = -0.0;
            for (int i = bands[b].Start; i < bands[b].End; i++) s += xr[i] * xr[i];
            en[b] = s;
        }

        // Tonality (long blocks only): flatness over the band widened by max(ext, W) lines
        // on each side, via prefix sums of p and ln p.
        Span<double> tonality = stackalloc double[nb];
        tonality.Clear();
        if (!layout.Short)
        {
            Span<double> cp = stackalloc double[577];
            Span<double> cl = stackalloc double[577];
            cp[0] = 0.0;
            cl[0] = 0.0;
            for (int i = 0; i < 576; i++)
            {
                double p = xr[i] * xr[i] + TonalityEps;
                cp[i + 1] = cp[i] + p;
                cl[i + 1] = cl[i] + Math.Log(p);
            }
            for (int b = 0; b < nb; b++)
            {
                ref readonly Band band = ref bands[b];
                int ext = Math.Max(band.Width, tn.TonExt);
                int lo = Math.Max(band.Start - ext, 0);
                int hi = Math.Min(band.End + ext, 576);
                double n = hi - lo;
                double geoOverMean = Math.Exp((cl[hi] - cl[lo]) / n) / ((cp[hi] - cp[lo]) / n);
                double sfm = 10.0 * Math.Log10(geoOverMean);
                tonality[b] = Math.Clamp((-sfm - tn.TonLo) / tn.TonRange, 0.0, 1.0);
            }
        }
        // Masker energy after the tonality-dependent offset: en · 10^(−o/10).
        Span<double> src = stackalloc double[nb];
        for (int b = 0; b < nb; b++)
        {
            double t = tonality[b];
            double o = t * tabs.TmnDb[bands[b].Part] + (1.0 - t) * tn.Nmt;
            src[b] = en[b] * LibM.Exp10(-o / 10.0);
        }

        // Spreading within each window (long blocks: one window), renormalized.
        var thr = new double[nb];
        for (int b = 0; b < nb; b++)
        {
            ref readonly Band band = ref bands[b];
            int row = band.Part * tabs.Parts;
            double s = -0.0;
            for (int m = 0; m < nb; m++)
                if (bands[m].Window == band.Window)
                    s += src[m] * tabs.Spread[row + bands[m].Part];
            thr[b] = s * tabs.Norm[band.Part];
        }

        // Pre-echo control.
        if (layout.Short)
        {
            // Per short band across windows: thr ≤ rise·(previous window's limited thr),
            // floored at en·10^(−short_snr/10). Window 0 looks at the previous granule.
            Span<double> before = stackalloc double[13];
            before.Fill(double.PositiveInfinity);
            switch (state.Kind)
            {
                case PsyState.PrevKind.Short:
                    state.Short.CopyTo(before);
                    break;
                case PsyState.PrevKind.Long:
                    foreach (var band in bands)
                    {
                        if (band.Window != 0) continue;
                        // Short lines carry 3× the energy of long lines.
                        int line = 3 * (band.Lo + band.Hi) / 2;
                        for (int l = 0; l < _longBands.Length; l++)
                        {
                            var (a, e) = _longBands[l];
                            if (line >= a && line < e)
                            {
                                before[band.Part] = 3.0 * state.Long[l] / (e - a) * band.Width;
                                break;
                            }
                        }
                    }
                    break;
            }
            double floor = LibM.Exp10(-tn.ShortSnr / 10.0);
            double rise = tn.ShortEcho;
            for (int w = 0; w < 3; w++)
            {
                for (int sb = 0; sb < 13; sb++)
                {
                    int b = 3 * sb + w;
                    thr[b] = RustMath.FMax(RustMath.FMin(thr[b], rise * before[sb]), en[b] * floor);
                    before[sb] = thr[b];
                }
            }
            before.CopyTo(state.Short);
            state.Kind = PsyState.PrevKind.Short;
        }
        else
        {
            if (state.Kind == PsyState.PrevKind.Long)
            {
                var prev = state.Long;
                for (int b = 0; b < thr.Length && b < 22; b++)
                {
                    // Floor the previous threshold (digital silence would otherwise pin it at 0).
                    double p = tn.EchoAth > 0.0 ? RustMath.FMax(prev[b], tabs.Ath[bands[b].Part]) : prev[b];
                    thr[b] = RustMath.FMin(thr[b], tn.LongEcho * p);
                }
            }
            Array.Copy(thr, state.Long, 22);
            state.Kind = PsyState.PrevKind.Long;
        }

        var xmin = new double[nb];
        for (int b = 0; b < nb; b++)
        {
            int part = bands[b].Part;
            xmin[b] = RustMath.FMax(thr[b] * tabs.Tilt[part], tabs.Ath[part]) * _qGain;
        }
        return new BandStats { En = en, Xmin = xmin };
    }

    /// <summary>Perceptual entropy estimate: Σ W_b · ½·log2(max(1, en_b / xmin_b)).</summary>
    public static double PerceptualEntropy(Layout layout, double[] en, double[] xmin)
    {
        double s = -0.0;
        var bands = layout.Bands;
        for (int b = 0; b < bands.Length; b++)
            s += bands[b].Width * 0.5 * Math.Log2(RustMath.FMax(en[b] / xmin[b], 1.0));
        return s;
    }

    /// <summary>Band energies of a spectrum.</summary>
    public static double[] BandEnergies(Layout layout, ReadOnlySpan<double> xr)
    {
        var bands = layout.Bands;
        var en = new double[bands.Length];
        for (int b = 0; b < bands.Length; b++)
        {
            double s = -0.0;
            for (int i = bands[b].Start; i < bands[b].End; i++) s += xr[i] * xr[i];
            en[b] = s;
        }
        return en;
    }
}
