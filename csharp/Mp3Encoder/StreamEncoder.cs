using System.Diagnostics;
using System.Globalization;
using System.Text;

namespace Mp3Encoder;

/// <summary>Progress of a <see cref="Mp3StreamEncoder"/>.</summary>
/// <param name="Frames">Audio frames encoded so far (excluding the tag frame).</param>
/// <param name="Bytes">MP3 bytes handed out so far (tag placeholder included).</param>
/// <param name="Samples">Samples per channel received so far, at the coded sample rate.</param>
/// <param name="Seconds">Samples / coded sample rate.</param>
public readonly record struct StreamStats(int Frames, long Bytes, long Samples, double Seconds);

/// <summary>
/// Streaming MPEG-1 / MPEG-2 LSF Layer III encoder: feed PCM in pieces of any length, get the MP3
/// bytes that are final so far. The output is byte-identical to <see cref="Encoder.Encode"/> on
/// the whole signal (which is a wrapper around this class); memory stays a few frames of PCM plus
/// one offset per frame for the Xing seek table.
/// <para>
/// With <see cref="Config.WriteTag"/> the stream starts with an empty frame; after
/// <see cref="Finish"/>, <see cref="TagFrame"/> returns the Xing/LAME frame of the same size to
/// write over it.
/// </para>
/// </summary>
public sealed class Mp3StreamEncoder
{
    private const double Scale = 1.0 / 32768.0;
    /// <summary>Largest piece processed at once, so buffers stay small however much is passed.</summary>
    private const int Chunk = 1 << 16;

    private readonly Config _cfg;
    private readonly int _inputChannels;
    private readonly int _nch;
    private readonly int _fs;
    private readonly int _sr;
    private readonly bool _lsf;
    private readonly int _ngr;
    private readonly int[] _rates;
    private readonly int _resvMax;
    private readonly int _cbrIndex;
    private readonly int _sideBytes;
    private readonly Mode _mode;
    private readonly double _lowpass;
    private readonly Tuning _tn;
    private readonly double _attackRatio;
    private readonly int _tagIndex;
    private readonly int _tagLen;
    private readonly int _dbgFrame = -1;

    private readonly Resampler[]? _resamplers;
    /// <summary>Coded PCM (int16 units): _pcm[ch][0.._pcmLen) holds samples _pcmBase.._pcmBase+_pcmLen.</summary>
    private readonly double[][] _pcm;
    private int _pcmLen;
    private long _pcmBase;
    /// <summary>Coded samples per channel received so far.</summary>
    private long _avail;
    /// <summary>Attack-detection segment energies (DESIGN §3) from segment _eBase on.</summary>
    private readonly double[][] _energies;
    private int _eLen;
    private long _eBase;

    private readonly Layouts _layouts;
    private readonly Mdct _mdct;
    private readonly Psy _psy;
    private readonly ChannelState[] _chans;
    private readonly CbrFrames? _cbr;
    private readonly StreamWriter _writer;
    private uint _minKbps = uint.MaxValue;
    private byte _prevType;
    private int _framesDone;
    /// <summary>Frame count, known after Finish.</summary>
    private int _nFrames = -1;

    // Frame-loop scratch ([gr][ch][576]); kept between frames as the batch loop kept them.
    private readonly double[] _pcmBuf = new double[576];
    private double[][][] _xr = new double[2][][];
    private double[][][] _xrMs = new double[2][][];
    private readonly BandStats[][] _bandStats = new BandStats[2][];
    private readonly int[] _bt = new int[2];
    private readonly long[] _budgets = new long[2];
    private readonly Params[] _ideals = new Params[2];
    private readonly long[] _idealBits = new long[2];
    private readonly Quantizer[] _qs = new Quantizer[2];

    private long _emitted;
    private ushort _musicCrc;
    private bool _finished;

    /// <summary>Coded sample rate.</summary>
    public int SampleRate => _fs;
    /// <summary>Coded channels (1 or 2).</summary>
    public int Channels => _nch;
    /// <summary>Lowpass in Hz.</summary>
    public double Lowpass => _lowpass;
    public StreamStats Stats { get; private set; }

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
    /// <paramref name="sampleRate"/> and <paramref name="channels"/> (1 or 2) of the input; rate
    /// choice, resampling and LSF as <see cref="Encoder.Encode"/>, which throws the same
    /// <see cref="EncoderException"/>s.
    /// </summary>
    public Mp3StreamEncoder(int sampleRate, int channels, Config config)
    {
        // Same checks in the same order as the batch encoder always had.
        int codedCh = channels == 1 || config.ChannelMode == ChannelMode.Mono ? 1 : 2;
        var (to, lp) = Encoder.ChooseRate(sampleRate, config, codedCh);
        var tn = Tuning.Get();
        int fs = to;
        int sr = Layout.SampleRateIndex(fs);
        if (sr < 0)
            throw new EncoderException($"sample rate {fs} Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000; MPEG-2.5: 8000, 11025, 12000)");
        if (channels <= 0 || channels > 2)
            throw new EncoderException($"{channels} channels not supported (1 or 2 only)");
        // MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
        bool lsf = sr >= 3;
        int[] rates = Bitstream.BitratesFor(lsf);
        int cbrIndex = -1;
        if (config.Rate.IsCbr)
        {
            int kbps = config.Rate.Value;
            for (int i = 0; i < rates.Length; i++)
                if (rates[i] == kbps && rates[i] != 0) { cbrIndex = i; break; }
            if (cbrIndex < 0) throw new EncoderException($"invalid bitrate {kbps} kbps at {fs} Hz");
        }
        else if (config.Rate.Value > 9 || config.Rate.Value < 0)
        {
            throw new EncoderException($"invalid VBR quality {config.Rate.Value} (0..9)");
        }

        if (to != sampleRate)
        {
            double cutoff = RustMath.FMin(lp, 15500.0 * to / 32000.0);
            _resamplers = new Resampler[channels];
            for (int ch = 0; ch < channels; ch++) _resamplers[ch] = new Resampler(sampleRate, to, cutoff);
        }

        _cfg = config with { Lowpass = lp };
        _inputChannels = channels;
        _nch = codedCh;
        _mode = channels == 1 ? Mode.Mono : config.ChannelMode switch
        {
            ChannelMode.Mono => Mode.Mono,
            ChannelMode.Stereo => Mode.Stereo,
            _ => Mode.Joint,
        };
        _fs = fs;
        _sr = sr;
        _lsf = lsf;
        _ngr = lsf ? 1 : 2;
        _rates = rates;
        _resvMax = lsf ? StreamWriter.ResvMaxLsf : StreamWriter.ResvMax;
        _cbrIndex = cbrIndex;
        _tn = tn;
        _attackRatio = tn.AttackRatio;
        int nch = _nch;
        _sideBytes = Bitstream.SideInfoBytes(nch, lsf);

        _lowpass = RustMath.FMin(_cfg.Lowpass ?? Encoder.DefaultLowpass(config.Rate, nch) * tn.LpScale, 0.98 * fs / 2.0);
        _layouts = new Layouts(sr, fs);
        _mdct = new Mdct(fs, _lowpass, _layouts.SfbShort);
        double qDb;
        if (config.Rate.IsCbr) qDb = tn.CbrQ;
        else if (lsf) qDb = Encoder.VbrQDbLsf[config.Rate.Value] + tn.VbrBase + 15.5 + tn.LsfQ;
        else qDb = Encoder.VbrQDb[config.Rate.Value] + tn.VbrBase + 15.5;
        // CBR: the ATH drops at high rates. VBR: a per-level offset.
        double ath = config.Rate.IsCbr
            ? tn.AthAt((double)config.Rate.Value / nch)
            : tn.Ath + Encoder.VbrAthDelta[config.Rate.Value];
        _psy = new Psy(_layouts, qDb, ath);

        // Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
        _tagIndex = -1;
        if (config.WriteTag)
        {
            int i = cbrIndex >= 0 ? cbrIndex : 9;
            while (Bitstream.FrameBytes(rates[i], fs, false, lsf) < 4 + _sideBytes + Xing.TagBytes) i++;
            _tagIndex = i;
        }
        _tagLen = _tagIndex >= 0 ? Bitstream.FrameBytes(rates[_tagIndex], fs, false, lsf) : 0;
        // The placeholder is a valid empty frame, so the stream decodes even if it is never replaced.
        var placeholder = new byte[_tagLen];
        if (_tagIndex >= 0) Bitstream.Header(_tagIndex, sr, false, _mode, 0).CopyTo(placeholder, 0);
        _writer = new StreamWriter(placeholder, _resvMax);

        _chans = new ChannelState[nch];
        for (int ch = 0; ch < nch; ch++) _chans[ch] = new ChannelState();
        _cbr = cbrIndex >= 0 ? new CbrFrames(rates[cbrIndex], fs, lsf) : null;
        _pcm = new double[nch][];
        _energies = new double[nch][];
        for (int ch = 0; ch < nch; ch++)
        {
            _pcm[ch] = new double[4096];
            _energies[ch] = new double[64];
        }
        for (int g = 0; g < 2; g++)
        {
            _xr[g] = [new double[576], new double[576]];
            _xrMs[g] = [new double[576], new double[576]];
            _bandStats[g] = new BandStats[nch];
        }

        if (int.TryParse(Environment.GetEnvironmentVariable("MP3_DBG_FRAME"), NumberStyles.None, CultureInfo.InvariantCulture, out int dbf))
            _dbgFrame = dbf;
    }

    /// <summary>
    /// Adds samples (int16 units, one array per input channel, all the same length, any length
    /// including 0) and returns the MP3 bytes that are complete (possibly none).
    /// </summary>
    public byte[] Encode(float[][] channels)
    {
        ArgumentNullException.ThrowIfNull(channels);
        if (channels.Length != _inputChannels)
            throw new ArgumentException($"expected {_inputChannels} channel arrays, got {channels.Length}", nameof(channels));
        foreach (var c in channels) ArgumentNullException.ThrowIfNull(c, nameof(channels));
        return _inputChannels == 1 ? Encode(channels[0]) : Encode(channels[0], channels[1]);
    }

    /// <summary>Mono input: see <see cref="Encode(float[][])"/>.</summary>
    public byte[] Encode(ReadOnlySpan<float> mono)
    {
        if (_inputChannels != 1) throw new ArgumentException("the encoder was created for 2 input channels", nameof(mono));
        return EncodePieces(mono, default);
    }

    /// <summary>Stereo input (equal lengths): see <see cref="Encode(float[][])"/>.</summary>
    public byte[] Encode(ReadOnlySpan<float> left, ReadOnlySpan<float> right)
    {
        if (_inputChannels != 2) throw new ArgumentException("the encoder was created for 1 input channel", nameof(right));
        if (left.Length != right.Length) throw new ArgumentException("channels must have the same length", nameof(right));
        return EncodePieces(left, right);
    }

    private byte[] EncodePieces(ReadOnlySpan<float> a, ReadOnlySpan<float> b)
    {
        if (_finished) throw new InvalidOperationException("Encode after Finish");
        byte[]? single = null;
        List<byte[]>? parts = null;
        for (int start = 0; start < a.Length; start += Chunk)
        {
            int len = Math.Min(Chunk, a.Length - start);
            Append(a.Slice(start, len), _inputChannels == 2 ? b.Slice(start, len) : default);
            EncodeFrames();
            var bytes = Drain();
            if (bytes.Length == 0) continue;
            if (single == null) single = bytes;
            else (parts ??= [single]).Add(bytes);
        }
        if (parts == null) return single ?? [];
        return Concat(parts);
    }

    private static byte[] Concat(List<byte[]> parts)
    {
        int total = 0;
        foreach (var p in parts) total += p.Length;
        var o = new byte[total];
        int at = 0;
        foreach (var p in parts)
        {
            p.CopyTo(o, at);
            at += p.Length;
        }
        return o;
    }

    /// <summary>Encodes the rest (resampler tail, pipeline lag, zero padding) and returns the last bytes.</summary>
    public byte[] Finish()
    {
        if (_finished) throw new InvalidOperationException("Finish called twice");
        if (_resamplers != null)
        {
            var tails = new double[_inputChannels][];
            for (int ch = 0; ch < _inputChannels; ch++) tails[ch] = _resamplers[ch].Finish();
            AppendResampled(tails);
        }
        _finished = true;
        int spf = 576 * _ngr;
        _nFrames = checked((int)((_avail + Encoder.TotalLag + spf - 1) / spf));
        EncodeFrames();
        return Drain();
    }

    /// <summary>
    /// The Xing/Info frame with LAME tag to write over the first <c>TagFrame().Length</c> bytes of
    /// the stream; null before <see cref="Finish"/> or without <see cref="Config.WriteTag"/>.
    /// </summary>
    public byte[]? TagFrame()
    {
        if (!_finished || _tagIndex < 0) return null;
        int spf = 576 * _ngr;
        int startPad = Encoder.TotalLag - Encoder.DecoderDelay;
        long endPad = (long)_nFrames * spf - startPad - _avail;
        var frame = new byte[_tagLen];
        Bitstream.Header(_tagIndex, _sr, false, _mode, 0).CopyTo(frame, 0);
        var info = new TagInfo
        {
            Vbr = _cbrIndex < 0,
            Frames = (uint)_nFrames,
            Bytes = (uint)_emitted,
            Toc = Xing.Toc(_writer.FrameOffsets, _emitted),
            Quality = _cfg.Rate.IsCbr ? 0u : (uint)_cfg.Rate.Value * 10,
            LowpassHz = _lowpass,
            Bitrate = _cfg.Rate.IsCbr ? (uint)_cfg.Rate.Value : Math.Min(_minKbps, 320u),
            EncDelay = (uint)startPad,
            Padding = (uint)endPad,
            SampleRate = _fs,
            MusicCrc = _musicCrc,
        };
        Xing.WriteTag(frame, _sideBytes, info);
        return frame;
    }

    // ---- input ----

    private void Append(ReadOnlySpan<float> a, ReadOnlySpan<float> b)
    {
        // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer.
        static float Clean(float s) => float.IsNaN(s) ? 0.0f : Math.Clamp(s, -Encoder.SampleLimit, Encoder.SampleLimit);
        if (_resamplers != null)
        {
            // Resample every input channel first (then downmix), as the batch encoder did.
            var r = new double[_inputChannels][];
            for (int ch = 0; ch < _inputChannels; ch++)
            {
                var src = ch == 0 ? a : b;
                var x = new double[src.Length];
                for (int i = 0; i < x.Length; i++) x[i] = Clean(src[i]);
                r[ch] = _resamplers[ch].Process(x);
            }
            AppendResampled(r);
            return;
        }
        int n = a.Length;
        EnsurePcmRoom(n);
        if (_nch == 1 && _inputChannels == 2)
        {
            var m = _pcm[0].AsSpan(_pcmLen, n);
            for (int i = 0; i < n; i++) m[i] = ((double)Clean(a[i]) + Clean(b[i])) / 2.0;
        }
        else
        {
            for (int ch = 0; ch < _nch; ch++)
            {
                var src = ch == 0 ? a : b;
                var d = _pcm[ch].AsSpan(_pcmLen, n);
                for (int i = 0; i < n; i++) d[i] = Clean(src[i]);
            }
        }
        _pcmLen += n;
        _avail += n;
    }

    /// <summary>Appends resampler output (one array per input channel), rounded to f32 as before.</summary>
    private void AppendResampled(double[][] y)
    {
        int n = y[0].Length;
        EnsurePcmRoom(n);
        if (_nch == 1 && _inputChannels == 2)
        {
            var m = _pcm[0].AsSpan(_pcmLen, n);
            for (int i = 0; i < n; i++) m[i] = ((double)(float)y[0][i] + (float)y[1][i]) / 2.0;
        }
        else
        {
            for (int ch = 0; ch < _nch; ch++)
            {
                var d = _pcm[ch].AsSpan(_pcmLen, n);
                var s = y[ch];
                for (int i = 0; i < n; i++) d[i] = (float)s[i];
            }
        }
        _pcmLen += n;
        _avail += n;
    }

    private void EnsurePcmRoom(int n)
    {
        if (_pcmLen + n <= _pcm[0].Length) return;
        int size = Math.Max(_pcmLen + n, 2 * _pcm[0].Length);
        for (int ch = 0; ch < _nch; ch++) Array.Resize(ref _pcm[ch], size);
    }

    /// <summary>Coded sample at absolute index i (zero outside the signal).</summary>
    private double At(double[] x, long i) => i >= 0 && i < _avail ? x[i - _pcmBase] : 0.0;

    /// <summary>Drops PCM and energies that no later frame reads.</summary>
    private void Trim()
    {
        long g = (long)_ngr * _framesDone;
        // Attack detection of granule g reads segments 3g−2 on.
        long firstSeg = Math.Max(0, 3 * g - 2);
        if (firstSeg > _eBase)
        {
            int n = (int)Math.Min(firstSeg - _eBase, _eLen);
            for (int ch = 0; ch < _nch; ch++) Array.Copy(_energies[ch], n, _energies[ch], 0, _eLen - n);
            _eLen -= n;
            _eBase += n;
        }
        // Segment s starts at 192s − 608 and its high-pass looks two samples back.
        long keep = Math.Min(Math.Min(_avail, 576 * g), 192 * (_eBase + _eLen) - 608 - 2);
        if (keep - _pcmBase > 16384)
        {
            int drop = (int)(keep - _pcmBase);
            for (int ch = 0; ch < _nch; ch++) Array.Copy(_pcm[ch], drop, _pcm[ch], 0, _pcmLen - drop);
            _pcmLen -= drop;
            _pcmBase += drop;
        }
    }

    // ---- attack detection (DESIGN §3) ----

    /// <summary>
    /// Computes segment energies of the high-passed signal through segment <paramref name="last"/>.
    /// Segment s covers PCM [192s − 608, 192s − 416); after the end of the input the high-pass
    /// still sees the last two samples (up to len + 2), beyond that segments are zero.
    /// </summary>
    private void EnsureEnergies(long last)
    {
        while (_eBase + _eLen <= last)
        {
            long s = _eBase + _eLen;
            long start = 192L * s - 608;
            long end = _finished ? Math.Min(start + 192, _avail + 2) : start + 192;
            Debug.Assert(_finished || end <= _avail, "segment energy needs samples not yet received");
            if (_eLen == _energies[0].Length)
                for (int ch = 0; ch < _nch; ch++) Array.Resize(ref _energies[ch], 2 * _eLen);
            for (int ch = 0; ch < _nch; ch++)
            {
                var x = _pcm[ch];
                double sum = 0.0;
                for (long i = Math.Max(start, 0); i < end; i++)
                {
                    double h = At(x, i) - 2.0 * At(x, i - 1) + At(x, i - 2);
                    sum += h * h;
                }
                _energies[ch][_eLen] = sum;
            }
            _eLen++;
        }
    }

    /// <summary>Energy of segment s (segments −2, −1 are silent).</summary>
    private double Energy(int ch, long s) => s < 0 ? 0.0 : _energies[ch][s - _eBase];

    /// <summary>Attack in granule g, OR-ed over channels: segments 3g..3g+3 (overlapping the next granule's region by one).</summary>
    private bool Attack(long g)
    {
        EnsureEnergies(3 * g + 3);
        bool attack = false;
        for (int ch = 0; ch < _nch; ch++)
        {
            for (int k = 0; k < 4; k++)
            {
                long s = 3 * g + k;
                double ek = Energy(ch, s);
                if (ek > BlockSwitch.AttackFloor && ek > _attackRatio * RustMath.FMax(Energy(ch, s - 1), Energy(ch, s - 2)))
                    attack = true;
            }
        }
        return attack;
    }

    /// <summary>Block type of granule g from the attack flags (BlockSwitch.BlockTypes, one step).</summary>
    private byte NextBlockType(long g)
    {
        bool next = Attack(g + 1);
        byte prev = _prevType;
        byte t;
        if (Attack(g)) t = 2;
        else if (next) t = prev == 2 ? (byte)2 : (byte)1;
        else if (prev == 2) t = 3;
        else t = 0;
        _prevType = t;
        return t;
    }

    // ---- frame loop ----

    /// <summary>
    /// Encodes every frame whose input (incl. the look-ahead attack detection needs) is available,
    /// or, after Finish, every remaining frame.
    /// </summary>
    private void EncodeFrames()
    {
        int spf = 576 * _ngr;
        while (_finished ? _framesDone < _nFrames : _avail >= (long)spf * (_framesDone + 1) + 160)
        {
            EncodeFrame(_framesDone);
            _framesDone++;
            Trim();
        }
        Stats = new StreamStats(_framesDone, _emitted, _avail, (double)_avail / _fs);
    }

    /// <summary>Takes the final bytes from the writer and keeps the music CRC (everything after the tag frame).</summary>
    private byte[] Drain()
    {
        var o = _writer.Take(_finished);
        long skip = Math.Max(0, Math.Min(o.Length, _tagLen - _emitted));
        _musicCrc = Xing.Crc16Arc(o.AsSpan((int)skip), _musicCrc);
        _emitted += o.Length;
        Stats = Stats with { Bytes = _emitted };
        return o;
    }

    private void EncodeFrame(int k)
    {
        var tn = _tn;
        var layouts = _layouts;
        var bt = _bt;
        var stats = _bandStats;
        var budgets = _budgets;
        var ideals = _ideals;
        var idealBits = _idealBits;
        var qs = _qs;
        int nch = _nch, ngr = _ngr, fs = _fs;
        bool lsf = _lsf;
        int[] rates = _rates;
        int sideBytes = _sideBytes;

        // Analysis and psychoacoustics for all granules of the frame.
        for (int g = 0; g < 2; g++)
            for (int ch = 0; ch < 2; ch++)
                Array.Clear(_xr[g][ch]);
        for (int gr = 0; gr < ngr; gr++)
        {
            long g = (long)ngr * k + gr;
            bt[gr] = NextBlockType(g);
            for (int ch = 0; ch < nch; ch++)
            {
                var st = _chans[ch];
                var src = _pcm[ch];
                for (int i = 0; i < 576; i++)
                {
                    long idx = 576L * g + i;
                    _pcmBuf[i] = idx < _avail ? src[idx - _pcmBase] * Scale : 0.0;
                }
                st.Fb.Granule(_pcmBuf, st.Sb);
                _mdct.Transform(st.PrevSb, st.Sb, bt[gr], _xr[gr][ch]);
                (st.PrevSb, st.Sb) = (st.Sb, st.PrevSb);
                stats[gr][ch] = _psy.Analyze(st.Psy, layouts.ForBlock(bt[gr]), _xr[gr][ch]);
                if (k == _dbgFrame)
                {
                    var s = stats[gr][ch];
                    static string F(double[] v) => string.Join(" ", v.Select(x => (10.0 * Math.Log10(x + 1e-30)).ToString("F1", CultureInfo.InvariantCulture)));
                    Console.Error.WriteLine($"gr{gr} ch{ch} bt{bt[gr]}\n  en   {F(s.En)}\n  xmin {F(s.Xmin)}");
                }
            }
        }

        // Stereo decision (per frame).
        bool ms = false;
        if (_mode == Mode.Joint)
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
                var a0 = _xr[gr][0];
                var b0 = _xr[gr][1];
                var m0 = _xrMs[gr][0];
                var s0 = _xrMs[gr][1];
                for (int i = 0; i < 576; i++)
                {
                    double a = a0[i], b = b0[i];
                    m0[i] = (a + b) * 0.70710678118654752440;
                    s0[i] = (a - b) * 0.70710678118654752440;
                }
                for (int ch = 0; ch < 2; ch++)
                {
                    peLr += Psy.PerceptualEntropy(layout, stats[gr][ch].En, stats[gr][ch].Xmin);
                    var en = Psy.BandEnergies(layout, _xrMs[gr][ch]);
                    peMs += Psy.PerceptualEntropy(layout, en, xminMs[gr]);
                }
            }
            if (peMs < tn.MsBias * peLr)
            {
                ms = true;
                (_xr, _xrMs) = (_xrMs, _xr);
                for (int gr = 0; gr < ngr; gr++)
                    foreach (var s in stats[gr])
                        s.Xmin = (double[])xminMs[gr].Clone();
            }
        }
        var xr = _xr;

        // Rate control.
        int resv = _writer.Available;
        var coded = new Coded[ngr][];
        for (int gr = 0; gr < ngr; gr++) coded[gr] = new Coded[nch];
        int bitrateIndex, slot;
        bool padding;
        if (_cbr != null)
        {
            padding = _cbr.Next();
            bitrateIndex = _cbrIndex;
            slot = Bitstream.FrameBytes(_cbr.Kbps, fs, padding, lsf) - 4 - sideBytes;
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
                long over = resvBits + meanGr - need - 8L * _resvMax;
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
                    if (k == _dbgFrame)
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
            _minKbps = Math.Min(_minKbps, (uint)rates[bitrateIndex]);
        }

        int modeExt = ms ? 2 : 0;
        var hdr = Bitstream.Header(bitrateIndex, _sr, padding, _mode, modeExt);
        var side = Bitstream.SideInfo(resv, coded);
        var head = new byte[hdr.Length + side.Length];
        hdr.CopyTo(head, 0);
        side.CopyTo(head, hdr.Length);
        var main = Bitstream.MainData(coded);
        _writer.PushFrame(head, main, slot);
    }

    /// <summary>scfsi for granule 1 of every channel (MPEG-1 only; after quantization, saved bits stay unused).</summary>
    private static void ApplyScfsi(Coded[][] coded)
    {
        var g0 = coded[0];
        var g1 = coded[1];
        for (int ch = 0; ch < g1.Length; ch++) g1[ch].ApplyScfsi(g0[ch]);
    }
}
