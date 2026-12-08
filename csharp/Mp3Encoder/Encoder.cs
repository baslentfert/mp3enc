using System.Globalization;
using System.Text;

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

/// <summary>Frame loop: analysis, psy, stereo decision, rate control and stream assembly.</summary>
public static class Encoder
{
    /// <summary>Encoder + decoder delay in samples, measured with a click (DESIGN §9).</summary>
    public const int TotalLag = 1057;
    /// <summary>Decoder delay that ffmpeg adds to the LAME start padding.</summary>
    private const int DecoderDelay = 529;

    /// <summary>VBR ATH offset relative to Tuning.Ath per level.</summary>
    public static readonly double[] VbrAthDelta = [-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    /// <summary>VBR quality offset Q_DB per V level (MPEG-1).</summary>
    public static readonly double[] VbrQDb = [-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8];
    /// <summary>Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12).</summary>
    public static readonly double[] VbrQDbLsf = [-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79];

    private static readonly double[] VbrLowpass = [19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0];

    private static double DefaultLowpass(RateMode rate, int nch)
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
    private static (int, double) ChooseRate(int fsIn, Config cfg, int codedCh)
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
            return (fsIn, lp); // rejected by EncodeAt with a clear message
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

    private sealed class ChannelState
    {
        public readonly Analysis Fb = new();
        public double[] PrevSb = new double[18 * 32];
        public double[] Sb = new double[18 * 32];
        public readonly PsyState Psy = new();
    }

    /// <summary>CBR frame sizes with the padding accumulator.</summary>
    private sealed class CbrFrames(int kbps, int fs, bool lsf)
    {
        public readonly int Kbps = kbps;
        private uint _rem;

        public bool Next()
        {
            uint k = lsf ? 72_000u : 144_000u;
            _rem += (k * (uint)Kbps) % (uint)fs;
            if (_rem >= (uint)fs)
            {
                _rem -= (uint)fs;
                return true;
            }
            return false;
        }
    }

    /// <summary>
    /// Largest sample magnitude in int16 units (64× full scale, +36 dBFS). Louder or non-finite
    /// input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
    /// </summary>
    public const float SampleLimit = 2_097_152.0f;

    private static bool NeedsSanitizing(Audio audio)
    {
        foreach (var c in audio.Channels)
            foreach (float s in c)
                if (!(MathF.Abs(s) <= SampleLimit)) return true; // also true for NaN
        return false;
    }

    public static Encoded Encode(Audio audio, Config cfg)
    {
        if (NeedsSanitizing(audio))
        {
            var channels = new float[audio.Channels.Length][];
            for (int ch = 0; ch < channels.Length; ch++)
            {
                var c = audio.Channels[ch];
                var o = new float[c.Length];
                for (int i = 0; i < c.Length; i++)
                    o[i] = float.IsNaN(c[i]) ? 0.0f : Math.Clamp(c[i], -SampleLimit, SampleLimit);
                channels[ch] = o;
            }
            return Encode(new Audio { SampleRate = audio.SampleRate, Channels = channels }, cfg);
        }
        // Low rates: resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate) first.
        int codedCh = audio.Channels.Length == 1 || cfg.ChannelMode == ChannelMode.Mono ? 1 : 2;
        var (to, lp) = ChooseRate(audio.SampleRate, cfg, codedCh);
        if (to != audio.SampleRate)
        {
            double cutoff = RustMath.FMin(lp, 15500.0 * to / 32000.0);
            var channels = new float[audio.Channels.Length][];
            for (int ch = 0; ch < audio.Channels.Length; ch++)
            {
                var c = audio.Channels[ch];
                var x = new double[c.Length];
                for (int i = 0; i < c.Length; i++) x[i] = c[i];
                var y = Resampler.Resample(x, audio.SampleRate, to, cutoff);
                var o = new float[y.Length];
                for (int i = 0; i < y.Length; i++) o[i] = (float)y[i];
                channels[ch] = o;
            }
            return EncodeAt(new Audio { SampleRate = to, Channels = channels }, cfg with { Lowpass = lp });
        }
        return EncodeAt(audio, cfg with { Lowpass = lp });
    }

    private static Encoded EncodeAt(Audio audio, Config cfg)
    {
        var tn = Tuning.Get();
        int fs = audio.SampleRate;
        int sr = Layout.SampleRateIndex(fs);
        if (sr < 0)
            throw new EncoderException($"sample rate {fs} Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)");
        if (audio.Channels.Length == 0 || audio.Channels.Length > 2)
            throw new EncoderException($"{audio.Channels.Length} channels not supported (1 or 2 only)");
        // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
        bool lsf = sr >= 3;
        int ngr = lsf ? 1 : 2;
        int spf = 576 * ngr;
        int[] rates = Bitstream.BitratesFor(lsf);
        int resvMax = lsf ? StreamWriter.ResvMaxLsf : StreamWriter.ResvMax;
        int cbrIndex = -1;
        if (cfg.Rate.IsCbr)
        {
            int kbps = cfg.Rate.Value;
            for (int i = 0; i < rates.Length; i++)
                if (rates[i] == kbps && rates[i] != 0) { cbrIndex = i; break; }
            if (cbrIndex < 0) throw new EncoderException($"invalid bitrate {kbps} kbps at {fs} Hz");
        }
        else if (cfg.Rate.Value > 9 || cfg.Rate.Value < 0)
        {
            throw new EncoderException($"invalid VBR quality {cfg.Rate.Value} (0..9)");
        }

        // Coded channels in int16 units.
        static double[] ToF64(float[] c)
        {
            var o = new double[c.Length];
            for (int i = 0; i < c.Length; i++) o[i] = c[i];
            return o;
        }
        double[][] pcm;
        Mode mode;
        if (audio.Channels.Length == 1)
        {
            pcm = [ToF64(audio.Channels[0])];
            mode = Mode.Mono;
        }
        else
        {
            switch (cfg.ChannelMode)
            {
                case ChannelMode.Mono:
                    {
                        var l = audio.Channels[0];
                        var r = audio.Channels[1];
                        int len = Math.Min(l.Length, r.Length);
                        var m = new double[len];
                        for (int i = 0; i < len; i++) m[i] = ((double)l[i] + r[i]) / 2.0;
                        pcm = [m];
                        mode = Mode.Mono;
                        break;
                    }
                case ChannelMode.Stereo:
                    pcm = [ToF64(audio.Channels[0]), ToF64(audio.Channels[1])];
                    mode = Mode.Stereo;
                    break;
                default:
                    pcm = [ToF64(audio.Channels[0]), ToF64(audio.Channels[1])];
                    mode = Mode.Joint;
                    break;
            }
        }
        int nch = pcm.Length;
        int n = pcm[0].Length;
        int sideBytes = Bitstream.SideInfoBytes(nch, lsf);

        int nFrames = (n + TotalLag + spf - 1) / spf;
        int nGr = ngr * nFrames;
        int startPad = TotalLag - DecoderDelay;
        int endPad = nFrames * spf - startPad - n;

        var attacks = BlockSwitch.DetectAttacks(pcm, nGr + 1);
        var types = BlockSwitch.BlockTypes(attacks, nGr);

        double lowpass = RustMath.FMin(cfg.Lowpass ?? DefaultLowpass(cfg.Rate, nch) * tn.LpScale, 0.98 * fs / 2.0);
        var layouts = new Layouts(sr, fs);
        var mdct = new Mdct(fs, lowpass, layouts.SfbShort);
        double qDb;
        if (cfg.Rate.IsCbr) qDb = tn.CbrQ;
        else if (lsf) qDb = VbrQDbLsf[cfg.Rate.Value] + tn.VbrBase + 15.5 + tn.LsfQ;
        else qDb = VbrQDb[cfg.Rate.Value] + tn.VbrBase + 15.5;
        // CBR: the ATH drops at high rates. VBR: a per-level offset.
        double ath = cfg.Rate.IsCbr
            ? tn.AthAt((double)cfg.Rate.Value / nch)
            : tn.Ath + VbrAthDelta[cfg.Rate.Value];
        var psy = new Psy(layouts, qDb, ath);

        // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
        int tagIndex = -1;
        if (cfg.WriteTag)
        {
            int i = cbrIndex >= 0 ? cbrIndex : 9;
            while (Bitstream.FrameBytes(rates[i], fs, false, lsf) < 4 + sideBytes + Xing.TagBytes) i++;
            tagIndex = i;
        }
        int tagLen = tagIndex >= 0 ? Bitstream.FrameBytes(rates[tagIndex], fs, false, lsf) : 0;

        var writer = new StreamWriter(tagLen, resvMax);
        var chans = new ChannelState[nch];
        for (int ch = 0; ch < nch; ch++) chans[ch] = new ChannelState();
        CbrFrames? cbr = cbrIndex >= 0 ? new CbrFrames(rates[cbrIndex], fs, lsf) : null;
        uint minKbps = uint.MaxValue;

        int dbgFrame = -1;
        if (int.TryParse(Environment.GetEnvironmentVariable("MP3_DBG_FRAME"), NumberStyles.None, CultureInfo.InvariantCulture, out int dbf))
            dbgFrame = dbf;

        const double scale = 1.0 / 32768.0;
        var pcmBuf = new double[576];
        // [gr][ch][576]
        var xr = new double[2][][];
        var xrMs = new double[2][][];
        for (int g = 0; g < 2; g++)
        {
            xr[g] = [new double[576], new double[576]];
            xrMs[g] = [new double[576], new double[576]];
        }
        var stats = new BandStats[2][];
        for (int g = 0; g < 2; g++) stats[g] = new BandStats[nch];
        var bt = new int[2];
        var budgets = new long[2];
        var ideals = new Params[2];
        var idealBits = new long[2];
        var qs = new Quantizer[2];

        for (int k = 0; k < nFrames; k++)
        {
            // Analysis and psychoacoustics for all granules of the frame.
            for (int g = 0; g < 2; g++)
                for (int ch = 0; ch < 2; ch++)
                    Array.Clear(xr[g][ch]);
            for (int gr = 0; gr < ngr; gr++)
            {
                int g = ngr * k + gr;
                bt[gr] = types[g];
                for (int ch = 0; ch < nch; ch++)
                {
                    var st = chans[ch];
                    var src = pcm[ch];
                    for (int i = 0; i < 576; i++)
                    {
                        long idx = 576L * g + i;
                        pcmBuf[i] = idx < src.Length ? src[idx] * scale : 0.0;
                    }
                    st.Fb.Granule(pcmBuf, st.Sb);
                    mdct.Transform(st.PrevSb, st.Sb, bt[gr], xr[gr][ch]);
                    (st.PrevSb, st.Sb) = (st.Sb, st.PrevSb);
                    stats[gr][ch] = psy.Analyze(st.Psy, layouts.ForBlock(bt[gr]), xr[gr][ch]);
                    if (k == dbgFrame)
                    {
                        var s = stats[gr][ch];
                        static string F(double[] v) => string.Join(" ", v.Select(x => (10.0 * Math.Log10(x + 1e-30)).ToString("F1", CultureInfo.InvariantCulture)));
                        Console.Error.WriteLine($"gr{gr} ch{ch} bt{bt[gr]}\n  en   {F(s.En)}\n  xmin {F(s.Xmin)}");
                    }
                }
            }

            // Stereo decision (per frame).
            bool ms = false;
            if (mode == Mode.Joint)
            {
                double peLr = 0.0, peMs = 0.0;
                var xminMs = new double[2][];
                for (int gr = 0; gr < ngr; gr++)
                {
                    var layout = layouts.ForBlock(bt[gr]);
                    var l = stats[gr][0];
                    var r = stats[gr][1];
                    xminMs[gr] = new double[l.Xmin.Length];
                    for (int i = 0; i < l.Xmin.Length; i++) xminMs[gr][i] = RustMath.FMin(l.Xmin[i], r.Xmin[i]);
                    var a0 = xr[gr][0];
                    var b0 = xr[gr][1];
                    var m0 = xrMs[gr][0];
                    var s0 = xrMs[gr][1];
                    for (int i = 0; i < 576; i++)
                    {
                        double a = a0[i], b = b0[i];
                        m0[i] = (a + b) * 0.70710678118654752440;
                        s0[i] = (a - b) * 0.70710678118654752440;
                    }
                    for (int ch = 0; ch < 2; ch++)
                    {
                        peLr += Psy.PerceptualEntropy(layout, stats[gr][ch].En, stats[gr][ch].Xmin);
                        var en = Psy.BandEnergies(layout, xrMs[gr][ch]);
                        peMs += Psy.PerceptualEntropy(layout, en, xminMs[gr]);
                    }
                }
                if (peMs < tn.MsBias * peLr)
                {
                    ms = true;
                    (xr, xrMs) = (xrMs, xr);
                    for (int gr = 0; gr < ngr; gr++)
                        foreach (var s in stats[gr])
                            s.Xmin = (double[])xminMs[gr].Clone();
                }
            }

            // Rate control.
            int resv = writer.Available;
            var coded = new Coded[ngr][];
            for (int gr = 0; gr < ngr; gr++) coded[gr] = new Coded[nch];
            int bitrateIndex, slot;
            bool padding;
            if (cbr != null)
            {
                padding = cbr.Next();
                bitrateIndex = cbrIndex;
                slot = Bitstream.FrameBytes(cbr.Kbps, fs, padding, lsf) - 4 - sideBytes;
                long meanGr = 8L * slot / ngr;
                long resvBits = 8L * resv;
                for (int gr = 0; gr < ngr; gr++)
                {
                    bool last = gr + 1 == ngr;
                    var layout = layouts.ForBlock(bt[gr]);
                    long need = 0;
                    for (int ch = 0; ch < nch; ch++)
                    {
                        qs[ch] = new Quantizer(layout, bt[gr], layouts.SfbLong, xr[gr][ch], stats[gr][ch].Xmin);
                        ideals[ch] = qs[ch].Ideal();
                        idealBits[ch] = qs[ch].Bits(ideals[ch]);
                        need += idealBits[ch];
                    }
                    double factor = last ? 1.0 : tn.ResvFrac;
                    // The last granule keeps 8 bits back for the byte padding at the end of the frame.
                    long grant = Math.Min(need, meanGr + RustMath.F64ToI64(factor * resvBits) - (last ? 8 : 0));
                    for (int ch = 0; ch < nch; ch++)
                    {
                        long b = idealBits[ch];
                        budgets[ch] = Math.Min(need <= grant ? b : grant * b / Math.Max(need, 1), 4095);
                    }
                    long over = resvBits + meanGr - need - 8L * resvMax;
                    long used = 0;
                    for (int ch = 0; ch < nch; ch++)
                    {
                        var q = qs[ch];
                        long b = idealBits[ch];
                        Params p;
                        if (b > budgets[ch])
                        {
                            var f = q.Fit(ideals[ch], (uint)budgets[ch]);
                            p = q.OuterLoop(f, (uint)budgets[ch]);
                        }
                        else if (over > 0)
                        {
                            p = q.Fill(ideals[ch], (uint)Math.Min(b + over / nch, 4095));
                        }
                        else
                        {
                            p = ideals[ch];
                        }
                        var c = q.Finish(p);
                        if (k == dbgFrame)
                        {
                            var sfs = new StringBuilder();
                            for (int i = 0; i < 21; i++) sfs.Append(i == 0 ? "" : ", ").Append(p.Sf[i]);
                            Console.Error.WriteLine($"RC gr{gr} ch{ch} resv={resvBits} need={need} grant={grant} over={over} ideal_gg={ideals[ch].Gg} ideal_bits={idealBits[ch]} budget={budgets[ch]} final_gg={p.Gg} bits={c.Part23Length} sf=[{sfs}]");
                        }
                        used += c.Part23Length;
                        coded[gr][ch] = c;
                    }
                    resvBits += meanGr - used;
                }
                if (!lsf) ApplyScfsi(coded);
            }
            else
            {
                int sMax = Bitstream.FrameBytes(rates[14], fs, false, lsf) - 4 - sideBytes;
                uint maxBits = (uint)Math.Min(8 * (sMax + resv) / (ngr * nch), 4095);
                for (int gr = 0; gr < ngr; gr++)
                {
                    var layout = layouts.ForBlock(bt[gr]);
                    for (int ch = 0; ch < nch; ch++)
                    {
                        var q = new Quantizer(layout, bt[gr], layouts.SfbLong, xr[gr][ch], stats[gr][ch].Xmin);
                        var ideal = q.Ideal();
                        var p = q.Fit(ideal, maxBits);
                        // Outer loop only when the budget forced a coarser gain than the ideal.
                        if (p.Gg != ideal.Gg) p = q.OuterLoop(p, maxBits);
                        coded[gr][ch] = q.Finish(p);
                    }
                }
                if (!lsf) ApplyScfsi(coded);
                long bits = 0;
                foreach (var granule in coded)
                    foreach (var c in granule)
                        bits += c.Part23Length;
                long bytes = (bits + 7) / 8;
                bitrateIndex = -1;
                for (int i = 1; i <= 14; i++)
                {
                    if (Bitstream.FrameBytes(rates[i], fs, false, lsf) - 4 - sideBytes + resv >= bytes)
                    {
                        bitrateIndex = i;
                        break;
                    }
                }
                if (bitrateIndex < 0) throw new InvalidOperationException("frame exceeds the largest bitrate");
                padding = false;
                slot = Bitstream.FrameBytes(rates[bitrateIndex], fs, false, lsf) - 4 - sideBytes;
                minKbps = Math.Min(minKbps, (uint)rates[bitrateIndex]);
            }

            int modeExt = ms ? 2 : 0;
            var hdr = Bitstream.Header(bitrateIndex, sr, padding, mode, modeExt);
            var side = Bitstream.SideInfo(resv, coded);
            var head = new byte[hdr.Length + side.Length];
            hdr.CopyTo(head, 0);
            side.CopyTo(head, hdr.Length);
            var main = Bitstream.MainData(coded);
            writer.PushFrame(head, main, slot);
        }

        var outBytes = writer.ToArray();
        if (tagIndex >= 0)
        {
            int total = outBytes.Length;
            var header = Bitstream.Header(tagIndex, sr, false, mode, 0);
            header.CopyTo(outBytes, 0);
            var info = new TagInfo
            {
                Vbr = cbrIndex < 0,
                Frames = (uint)nFrames,
                Bytes = (uint)total,
                Toc = Xing.Toc(writer.FrameOffsets, total),
                Quality = cfg.Rate.IsCbr ? 0u : (uint)cfg.Rate.Value * 10,
                LowpassHz = lowpass,
                Bitrate = cfg.Rate.IsCbr ? (uint)cfg.Rate.Value : Math.Min(minKbps, 320u),
                EncDelay = (uint)startPad,
                Padding = (uint)endPad,
                SampleRate = fs,
                MusicCrc = Xing.Crc16Arc(outBytes.AsSpan(tagLen)),
            };
            Xing.WriteTag(outBytes.AsSpan(0, tagLen), sideBytes, info);
        }
        return new Encoded { Bytes = outBytes, Frames = nFrames, Lowpass = lowpass, SampleRate = fs };
    }

    /// <summary>scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused).</summary>
    private static void ApplyScfsi(Coded[][] coded)
    {
        var g0 = coded[0];
        var g1 = coded[1];
        for (int ch = 0; ch < g1.Length; ch++) g1[ch].ApplyScfsi(g0[ch]);
    }
}
