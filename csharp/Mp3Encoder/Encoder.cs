namespace Mp3Encoder;

public enum RateKind { Cbr, Vbr }

/// <summary>CBR kbps or VBR level (0..9).</summary>
public readonly record struct RateMode(RateKind Kind, int Value)
{
    public static RateMode Cbr(int kbps) => new(RateKind.Cbr, kbps);
    public static RateMode Vbr(int level) => new(RateKind.Vbr, level);
    public bool IsCbr => Kind == RateKind.Cbr;
}

public enum ChannelMode { Joint, Stereo, Mono }

public sealed record Config
{
    public RateMode Rate { get; init; } = RateMode.Vbr(2);
    public ChannelMode ChannelMode { get; init; } = ChannelMode.Joint;
    public double? Lowpass { get; init; }
    public bool WriteTag { get; init; } = true;
    /// <summary>Force the coded sample rate (input is resampled down to it); null = automatic.</summary>
    public int? OutRate { get; init; }
}

public sealed class Encoded
{
    public byte[] Bytes = [];
    /// <summary>Audio frames (excluding the tag frame).</summary>
    public int Frames;
    public double Lowpass;
    /// <summary>Coded sample rate.</summary>
    public int SampleRate;
}

/// <summary>Whole-signal encoding (a wrapper around <see cref="Mp3StreamEncoder"/>) and the rate choice.</summary>
public static class Encoder
{
    /// <summary>Encoder + decoder delay in samples, measured with a click (DESIGN §9).</summary>
    public const int TotalLag = 1057;
    /// <summary>Decoder delay that ffmpeg adds to the LAME start padding.</summary>
    internal const int DecoderDelay = 529;

    /// <summary>VBR ATH offset relative to Tuning.Ath per level.</summary>
    public static readonly double[] VbrAthDelta = [-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    /// <summary>VBR quality offset Q_DB per V level (MPEG-1).</summary>
    public static readonly double[] VbrQDb = [-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8];
    /// <summary>Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12).</summary>
    public static readonly double[] VbrQDbLsf = [-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79];

    private static readonly double[] VbrLowpass = [19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0];

    internal static double DefaultLowpass(RateMode rate, int nch)
    {
        if (rate.IsCbr)
        {
            uint perCh = (uint)(nch == 2 ? rate.Value / 2 : rate.Value);
            return perCh switch
            {
                <= 48 => 15000.0,
                <= 56 => 15600.0,
                <= 64 => 17000.0,
                <= 80 => 17500.0,
                <= 96 => 18600.0,
                <= 112 => 19400.0,
                <= 159 => 19700.0,
                _ => 20500.0,
            };
        }
        return VbrLowpass[Math.Min(rate.Value, 9)];
    }

    /// <summary>MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12); null = MPEG-1.</summary>
    private static (int Rate, double Lowpass)? LsfChoice(RateMode rate, int codedCh)
    {
        var tn = Tuning.Get();
        if (rate.IsCbr)
        {
            uint perCh = (uint)(codedCh == 2 ? rate.Value / 2 : rate.Value);
            if (perCh > tn.LsfKbps) return null;
            return perCh switch
            {
                <= 8 => (16000, 4000.0),
                <= 16 => (16000, 5500.0),
                <= 24 => (16000, 7000.0),
                <= 32 => (22050, 9000.0),
                _ => (24000, 11000.0),
            };
        }
        if (rate.Value < tn.LsfVbr) return null;
        return rate.Value >= 9 ? (16000, 7000.0) : (24000, 11000.0);
    }

    private static bool Contains(int[] rates, int kbps) => Array.IndexOf(rates, kbps) >= 0;

    /// <summary>Coded sample rate and lowpass chosen for an input rate (DESIGN §0, §12).</summary>
    internal static (int, double) ChooseRate(int fsIn, Config cfg, int codedCh)
    {
        var tn = Tuning.Get();
        double lpDefault = DefaultLowpass(cfg.Rate, codedCh) * tn.LpScale;
        double lp = cfg.Lowpass ?? lpDefault;
        if (cfg.OutRate is int r0)
        {
            if (Layout.SampleRateIndex(r0) < 0 || r0 > fsIn)
                throw new EncoderException($"cannot encode {fsIn} Hz input at {r0} Hz");
            return (r0, lp);
        }
        if (Layout.SampleRateIndex(fsIn) < 0)
            return (fsIn, lp); // rejected by Mp3StreamEncoder with a clear message
        // Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
        if (LsfChoice(cfg.Rate, codedCh) is (int r, double lsfLp))
        {
            double l = cfg.Lowpass ?? lsfLp;
            if (fsIn > r) return (r, l);
            if (fsIn <= 24000) return (fsIn, l);
        }
        // CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
        if (cfg.Rate.IsCbr)
        {
            int kbps = cfg.Rate.Value;
            bool inMpeg1 = Contains(Bitstream.Bitrates, kbps) && kbps != 0;
            bool inLsf = Contains(Bitstream.BitratesLsf, kbps) && kbps != 0;
            if (!inMpeg1 && inLsf && fsIn > 24000)
            {
                int rr = kbps >= 144 ? 24000 : 16000;
                return (rr, RustMath.FMin(lp, 0.98 * rr / 2.0));
            }
            if (!inLsf && inMpeg1 && fsIn < 32000)
                throw new EncoderException($"{kbps} kbps needs a sample rate of 32 kHz or more");
        }
        if (fsIn > 32000 && lp <= tn.ResampleLp) return (32000, lp);
        return (fsIn, lp);
    }

    /// <summary>
    /// Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
    /// input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
    /// </summary>
    public const float SampleLimit = 2_097_152.0f;

    /// <summary>
    /// Encodes the whole signal, Xing/LAME tag frame included: streams it through
    /// <see cref="Mp3StreamEncoder"/> and writes the tag frame over the placeholder.
    /// Channels shorter than the first one are not supported (all must have the same length).
    /// </summary>
    public static Encoded Encode(Audio audio, Config cfg)
    {
        var enc = new Mp3StreamEncoder(audio.SampleRate, audio.Channels.Length, cfg);
        var body = enc.Encode(audio.Channels);
        var tail = enc.Finish();
        var bytes = new byte[body.Length + tail.Length];
        body.CopyTo(bytes, 0);
        tail.CopyTo(bytes, body.Length);
        enc.TagFrame()?.CopyTo(bytes, 0);
        return new Encoded { Bytes = bytes, Frames = enc.Stats.Frames, Lowpass = enc.Lowpass, SampleRate = enc.SampleRate };
    }
}
