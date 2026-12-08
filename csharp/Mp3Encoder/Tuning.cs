using System.Globalization;

namespace Mp3Encoder;

/// <summary>
/// Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
/// they can be overridden at run time with <c>MP3_TUNE="name=value,name=value"</c>.
/// </summary>
public sealed class Tuning
{
    /// <summary>ATH offset in dB (full-scale = 1.0 spectrum).</summary>
    public double Ath = -106.0;
    /// <summary>ATH offset at high rates: Ath up to AthK0 kbps per channel, AthHi from AthK1, linear in between. CBR only.</summary>
    public double AthHi = -160.0;
    public double AthK0 = 48.0;
    public double AthK1 = 64.0;
    /// <summary>Tonal masking offset: max(tmn, tmn_bark + z) dB.</summary>
    public double Tmn = 30.8;
    public double TmnBark = 12.5;
    /// <summary>Noise masking offset in dB.</summary>
    public double Nmt = 13.125;
    /// <summary>Tonality = clamp((−sfm − ton_lo) / ton_range, 0, 1).</summary>
    public double TonLo = 5.4;
    public double TonRange = 27.6;
    /// <summary>Neighbourhood extension (lines) for the flatness measure.</summary>
    public int TonExt = 27;
    /// <summary>Pre-echo control: max threshold rise per long granule / per short window.</summary>
    public double LongEcho = 2.25;
    public double ShortEcho = 3.9;
    /// <summary>Short blocks never demand more than this SNR (dB) per band.</summary>
    public double ShortSnr = 27.6;
    /// <summary>Floor the previous granule's threshold at the ATH for pre-echo limiting (0 = off).</summary>
    public double EchoAth = 1.0;
    /// <summary>Extra step allowance for the band without scalefactor.</summary>
    public int TailSlack = 8;
    public double AttackRatio = 2.0;
    /// <summary>MS is chosen when PE_MS &lt; ms_bias · PE_LR.</summary>
    public double MsBias = 1.25;
    /// <summary>CBR quality offset in dB.</summary>
    public double CbrQ = -6.972;
    /// <summary>Share of the reservoir granule 0 may take.</summary>
    public double ResvFrac = 0.6;
    /// <summary>Multiplier on the default lowpass frequency.</summary>
    public double LpScale = 1.024;
    /// <summary>Allowed-noise tilt in dB per bark relative to bark 10.</summary>
    public double Tilt = 0.95;
    /// <summary>VBR quality offset (shifts all levels).</summary>
    public double VbrBase = -15.5;
    /// <summary>Encode at 32 kHz when the lowpass is at or below this (Hz); 0 disables.</summary>
    public double ResampleLp = 17500.0;
    /// <summary>Outer-loop iterations after a budget fit (0 = off).</summary>
    public double OuterIter = 8.0;
    /// <summary>CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables).</summary>
    public double LsfKbps = 40.0;
    /// <summary>VBR encodes as MPEG-2 LSF from this V level up (10 disables).</summary>
    public double LsfVbr = 6.0;
    /// <summary>Extra VBR Q_DB when coding at an LSF rate.</summary>
    public double LsfQ;

    /// <summary>ATH offset in dB for a stream of <paramref name="kbpsPerCh"/> kbps per coded channel.</summary>
    public double AthAt(double kbpsPerCh)
    {
        double t = Math.Clamp((kbpsPerCh - AthK0) / RustMath.FMax(AthK1 - AthK0, 1e-9), 0.0, 1.0);
        return Ath + t * (AthHi - Ath);
    }

    private static double Round(double x) => RustMath.Round(x);

    public static Tuning FromSpec(string? spec)
    {
        var t = new Tuning();
        if (spec == null) return t;
        foreach (var item in spec.Split(','))
        {
            if (item.Length == 0) continue;
            int eq = item.IndexOf('=');
            if (eq < 0) throw new InvalidOperationException($"MP3_TUNE: bad item {item}");
            string k = item[..eq].Trim();
            if (!RustMath.ParseF64(item[(eq + 1)..].Trim(), out double x))
                throw new InvalidOperationException($"MP3_TUNE: bad value {item}");
            switch (k)
            {
                case "ath": t.Ath = x; break;
                case "ath_hi": t.AthHi = x; break;
                case "ath_k0": t.AthK0 = x; break;
                case "ath_k1": t.AthK1 = x; break;
                case "tmn": t.Tmn = x; break;
                case "tmn_bark": t.TmnBark = x; break;
                case "nmt": t.Nmt = x; break;
                case "ton_lo": t.TonLo = x; break;
                case "ton_range": t.TonRange = x; break;
                case "ton_ext": t.TonExt = RustMath.F64ToI32(RustMath.FMax(Round(x), 0.0)); break;
                case "long_echo": t.LongEcho = x; break;
                case "short_echo": t.ShortEcho = x; break;
                case "short_snr": t.ShortSnr = x; break;
                case "echo_ath": t.EchoAth = x; break;
                case "tail_slack": t.TailSlack = RustMath.F64ToI32(Round(x)); break;
                case "attack_ratio": t.AttackRatio = x; break;
                case "ms_bias": t.MsBias = x; break;
                case "cbr_q": t.CbrQ = x; break;
                case "resv_frac": t.ResvFrac = x; break;
                case "lp_scale": t.LpScale = x; break;
                case "tilt": t.Tilt = x; break;
                case "vbr_base": t.VbrBase = x; break;
                case "resample_lp": t.ResampleLp = x; break;
                case "outer_iter": t.OuterIter = x; break;
                case "lsf_kbps": t.LsfKbps = x; break;
                case "lsf_vbr": t.LsfVbr = x; break;
                case "lsf_q": t.LsfQ = x; break;
                default: throw new InvalidOperationException($"MP3_TUNE: unknown parameter {k}");
            }
        }
        return t;
    }

    private static Tuning? s_current;

    /// <summary>Process-wide tuning (defaults, overridden by MP3_TUNE once on first use).</summary>
    public static Tuning Get() => s_current ??= FromSpec(Environment.GetEnvironmentVariable("MP3_TUNE"));
}
