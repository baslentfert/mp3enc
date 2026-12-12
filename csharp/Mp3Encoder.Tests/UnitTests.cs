using Mp3Encoder;

namespace Mp3Encoder.Tests;

/// <summary>Ports of the Rust unit tests (rust/src/*.rs #[cfg(test)]).</summary>
public class BitstreamTests
{
    [Fact]
    public void BitWriterPacksMsbFirst()
    {
        var bw = new BitWriter();
        bw.Put(1u, 1);
        bw.Put(0u, 2);
        bw.Put(0b10101u, 5);
        bw.Put(0xABCDu, 16);
        bw.Put(0xFFFF_FFFFu, 32);
        bw.Put(0b11u, 3);
        Assert.Equal(59, bw.BitLen);
        Assert.Equal(new byte[] { 0x95, 0xAB, 0xCD, 0xFF, 0xFF, 0xFF, 0xFF, 0x60 }, bw.ToBytes());
    }

    [Fact]
    public void HeaderBits()
    {
        // 128 kbps, 44.1 kHz, joint stereo, MS.
        Assert.Equal(new byte[] { 0xFF, 0xFB, 0x90, 0x64 }, Bitstream.Header(9, 0, false, Mode.Joint, 2));
        // LSF: 32 kbps (index 4), 22.05 kHz (table 3 -> field 0), padding, joint stereo, MS.
        Assert.Equal(new byte[] { 0xFF, 0xF3, 0x42, 0x64 }, Bitstream.Header(4, 3, true, Mode.Joint, 2));
        // 64 kbps at 24 kHz (field 1), mono; 8 kbps at 16 kHz (field 2).
        Assert.Equal(new byte[] { 0xF3, 0x84 }, Bitstream.Header(8, 4, false, Mode.Mono, 0)[1..3]);
        Assert.Equal(0x18, Bitstream.Header(1, 5, false, Mode.Mono, 0)[2]);
    }

    [Fact]
    public void FrameSizes()
    {
        Assert.Equal(9, Bitstream.SideInfoBytes(1, true));
        Assert.Equal(17, Bitstream.SideInfoBytes(2, true));
        Assert.Equal(17, Bitstream.SideInfoBytes(1, false));
        Assert.Equal(32, Bitstream.SideInfoBytes(2, false));
        Assert.Equal(104, Bitstream.FrameBytes(32, 22050, false, true));
        Assert.Equal(480, Bitstream.FrameBytes(160, 24000, false, true));
        Assert.Equal(36, Bitstream.FrameBytes(8, 16000, false, true));
        Assert.Equal(418, Bitstream.FrameBytes(128, 44100, true, false));
    }

    [Fact]
    public void ReservoirFillsPreviousSlots()
    {
        var w = new StreamWriter(0);
        w.PushFrame([0xAA], [1, 2], 4);
        Assert.Equal(2, w.Available);
        w.PushFrame([0xBB], [3, 4, 5, 6, 7], 4);
        Assert.Equal(new byte[] { 0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7, 0 }, w.ToArray());
        Assert.Equal(1, w.Available);
    }

    [Fact]
    public void Crc16ArcCheck() => Assert.Equal(0xBB3D, Xing.Crc16Arc("123456789"u8));

    [Fact]
    public void BlockTypeTransitions()
    {
        Assert.Equal(new byte[] { 0, 1, 2, 3, 0 }, BlockSwitch.BlockTypes([false, false, true, false, false, false], 5));
        Assert.Equal(new byte[] { 1, 2, 2, 2, 3 }, BlockSwitch.BlockTypes([false, true, false, true, false, false], 5));
    }
}

public class WavTests
{
    private static byte[] Wav(ushort tag, ushort ch, ushort bits, byte[] payload)
    {
        var v = new List<byte>();
        v.AddRange("RIFF\0\0\0\0WAVEfmt "u8.ToArray());
        v.AddRange(BitConverter.GetBytes(16u));
        v.AddRange(BitConverter.GetBytes(tag));
        v.AddRange(BitConverter.GetBytes(ch));
        v.AddRange(BitConverter.GetBytes(44100u));
        v.AddRange(BitConverter.GetBytes(44100u * ch * bits / 8));
        v.AddRange(BitConverter.GetBytes((ushort)(ch * bits / 8)));
        v.AddRange(BitConverter.GetBytes(bits));
        v.AddRange("data"u8.ToArray());
        v.AddRange(BitConverter.GetBytes((uint)payload.Length));
        v.AddRange(payload);
        return [.. v];
    }

    [Fact]
    public void Pcm16And24AndFloat()
    {
        var a = Mp3Encoder.Wav.Parse(Wav(1, 1, 16, [0x00, 0x80, 0xff, 0x7f]));
        Assert.Equal(new float[] { -32768f, 32767f }, a.Channels[0]);
        a = Mp3Encoder.Wav.Parse(Wav(1, 1, 24, [0x00, 0x00, 0x80]));
        Assert.Equal(new float[] { -32768f }, a.Channels[0]);
        a = Mp3Encoder.Wav.Parse(Wav(3, 2, 32, [0, 0, 0, 0x3f, 0, 0, 0x80, 0xbf]));
        Assert.Equal(new float[] { 16384f }, a.Channels[0]);
        Assert.Equal(new float[] { -32768f }, a.Channels[1]);
    }
}

public class QuantizeTests
{
    private static readonly int[] Pretab = Layout.PretabTable;

    /// <summary>
    /// Every LSF scalefac_compress value decodes into slens within the table limits, and
    /// re-encoding scalefactors that use exactly those slens yields the same (or a cheaper) code.
    /// </summary>
    [Fact]
    public void LsfScalefacCompressRoundTrip()
    {
        Span<int> slen = stackalloc int[4];
        Span<int> nr = stackalloc int[4];
        Span<int> slen2 = stackalloc int[4];
        Span<int> nr2 = stackalloc int[4];
        for (int si = 0; si < 2; si++)
        {
            bool isShort = si == 1;
            for (int c = 0; c < 512; c++)
            {
                bool preflag = Quantize.LsfSlen(c, isShort, slen, nr);
                Assert.Equal(isShort ? 36 : 21, nr[0] + nr[1] + nr[2] + nr[3]);
                Assert.Equal(c >= 500, preflag);
                if (preflag && isShort) continue;
                // Scalefactors at the maximum of each partition (canonical form: pretab added back).
                var sf = new int[39];
                int slot = 0;
                for (int i = 0; i < 4; i++)
                    for (int k = 0; k < nr[i]; k++)
                    {
                        sf[slot] = (1 << slen[i]) - 1;
                        if (preflag) sf[slot] += Pretab[Math.Min(slot, 20)];
                        slot++;
                    }
                int want = 0;
                for (int i = 0; i < 4; i++) want += nr[i] * slen[i];
                var (c2, bits, pf2) = Quantize.LsfScalefactorCompress(sf, isShort);
                Assert.True(bits <= want, $"c={c} short={isShort}: {bits} > {want}");
                bool pf3 = Quantize.LsfSlen(c2, isShort, slen2, nr2);
                Assert.Equal(pf2, pf3);
                int got = 0;
                for (int i = 0; i < 4; i++) got += nr2[i] * slen2[i];
                Assert.Equal(bits, got);
                // The chosen code holds every scalefactor.
                slot = 0;
                for (int i = 0; i < 4; i++)
                    for (int k = 0; k < nr2[i]; k++)
                    {
                        int v = sf[slot] - (pf2 ? Pretab[slot] : 0);
                        Assert.True(v >= 0 && v < (1 << slen2[i]), $"c={c} -> {c2} slot {slot}");
                        slot++;
                    }
                if (want == bits && c < 400)
                    Assert.True(c2 == c || c2 >= 400, $"c={c} -> {c2}"); // table 0 codes are unique for their slens
            }
        }
    }

    [Fact]
    public void LsfLimitsMatchMpeg1()
    {
        // Table 0 holds every scalefactor within the MPEG-1 limits (sfb 0..10 <= 15, 11..20 <= 7).
        var sf = new int[39];
        for (int b = 0; b < 21; b++) sf[b] = b < 11 ? 15 : 7;
        Assert.Equal((399, 6 * 4 + 5 * 4 + 5 * 3 + 5 * 3, false), Quantize.LsfScalefactorCompress(sf, false));
        sf = new int[39];
        for (int slot = 0; slot < 36; slot++) sf[slot] = slot < 18 ? 15 : 7;
        Assert.Equal(399, Quantize.LsfScalefactorCompress(sf, true).Item1);
        // Pretab pattern alone: preflag via table 2 costs nothing.
        sf = new int[39];
        Array.Copy(Pretab, 11, sf, 11, 10);
        Assert.Equal((500, 0, true), Quantize.LsfScalefactorCompress(sf, false));
    }

    [Fact]
    public void Mpeg1ScalefacCompressPicksCheapest()
    {
        var sf = new int[39];
        for (int b = 0; b < 21; b++) sf[b] = b < 11 ? 15 : 7;
        Assert.Equal((15, 11 * 4 + 10 * 3), Quantize.ScalefactorCompress(sf, false, new bool[4]));
        Assert.Equal((0, 0), Quantize.ScalefactorCompress(new int[39], false, new bool[4]));
        // scfsi on groups 0 and 1 leaves only sfb 11..20 in slen2 bits.
        Assert.Equal((3, 10 * 3), Quantize.ScalefactorCompress(sf, false, [true, true, false, false]));
    }
}

public class HuffmanTests
{
    /// <summary>Tiny deterministic PRNG (xorshift64*), as in the Rust test.</summary>
    private sealed class Rng(ulong s)
    {
        private ulong _s = s;

        public ulong Next()
        {
            _s ^= _s >> 12;
            _s ^= _s << 25;
            _s ^= _s >> 27;
            return _s * 0x2545F4914F6CDD1DUL;
        }

        public uint Below(ulong n) => (uint)(Next() % n);
    }

    private sealed class Reader(byte[] data)
    {
        public int Pos;

        public uint Bit()
        {
            uint b = (uint)(data[Pos / 8] >> (7 - Pos % 8)) & 1;
            Pos++;
            return b;
        }

        public uint Bits(int n)
        {
            uint acc = 0;
            for (int i = 0; i < n; i++) acc = (acc << 1) | Bit();
            return acc;
        }

        /// <summary>Brute-force prefix-code decode.</summary>
        public int Code(int t)
        {
            var h = Tables.Huffman[t];
            uint v = 0;
            int len = 0;
            while (true)
            {
                v = (v << 1) | Bit();
                len++;
                for (int i = 0; i < h.Codes.Length; i++)
                    if (h.Lens[i] == len && h.Codes[i] == v) return i;
                Assert.True(len < 32, "no codeword");
            }
        }

        public (uint, bool) Value(uint v, int linbits)
        {
            if (linbits > 0 && v == 15) v += Bits(linbits);
            bool neg = v != 0 && Bit() == 1;
            return (v, neg);
        }
    }

    private static (uint[], bool[]) Decode(byte[] data, HuffInfo info)
    {
        var r = new Reader(data);
        var ix = new uint[576];
        var neg = new bool[576];
        for (int i = 0; i < 2 * info.BigValues; i += 2)
        {
            int t = i < info.Region1Start ? info.TableSelect0 : i < info.Region2Start ? info.TableSelect1 : info.TableSelect2;
            if (t == 0) continue;
            var h = Tables.Huffman[t];
            int idx = r.Code(t);
            (ix[i], neg[i]) = r.Value((uint)(idx / h.Xlen), h.Linbits);
            (ix[i + 1], neg[i + 1]) = r.Value((uint)(idx % h.Xlen), h.Linbits);
        }
        for (int i = 2 * info.BigValues; i < info.Count1End; i += 4)
        {
            int idx = r.Code(32 + info.Count1Table);
            for (int k = 0; k < 4; k++)
            {
                uint v = (uint)(idx >> (3 - k)) & 1;
                ix[i + k] = v;
                neg[i + k] = v != 0 && r.Bit() == 1;
            }
        }
        Assert.Equal(info.Bits, (uint)r.Pos);
        return (ix, neg);
    }

    [Fact]
    public void CountMatchesWrittenBits()
    {
        var rng = new Rng(0x1234_5678_9abc_def1);
        ulong[] bigs = [1, 2, 4, 16, 40, 300, 8192];
        for (int iter = 0; iter < 400; iter++)
        {
            int blockType = iter % 4;
            var ix = new uint[576];
            var neg = new bool[576];
            int nz = (int)rng.Below(577);
            ulong big = bigs[rng.Below(7)];
            for (int i = 0; i < nz; i++)
            {
                // Decaying magnitude with frequency, occasional large values.
                ulong lim = i < nz / 2 ? big : 2;
                ix[i] = rng.Below(lim);
                neg[i] = rng.Below(2) == 1;
            }
            int sr = iter % 9;
            var info = Huffman.Analyze(ix, blockType, Tables.SfbLong[sr], 3 * Tables.SfbShort[sr][3]);
            var bw = new BitWriter();
            Huffman.Write(bw, ix, neg, info);
            Assert.Equal((int)info.Bits, bw.BitLen);
            var (dix, dneg) = Decode(bw.ToBytes(), info);
            Assert.Equal(ix, dix);
            for (int i = 0; i < 576; i++)
                if (ix[i] != 0) Assert.Equal(neg[i], dneg[i]);
        }
    }
}

public class ResampleTests
{
    [Fact]
    public void KeepsAPassbandToneInPlace()
    {
        const int from = 44100, to = 32000;
        const double f = 1000.0;
        var x = new double[44100];
        for (int i = 0; i < x.Length; i++) x[i] = Math.Sin(2.0 * Math.PI * f * i / from);
        var y = Resampler.Resample(x, from, to, 15000.0);
        Assert.Equal(32000, y.Length);
        for (int m = 1000; m < 31000; m++)
        {
            double want = Math.Sin(2.0 * Math.PI * f * m / to);
            Assert.True(Math.Abs(y[m] - want) < 1e-3, $"m={m} got {y[m]} want {want}");
        }
    }
}

public class EncoderTests
{
    /// <summary>Walk the frames of a stream: (ID bit, sample-rate field, frame count).</summary>
    private static (int Id, int Srf, int Frames) Walk(byte[] bytes)
    {
        int i = 0, n = 0, id = 0, srf = 0;
        while (i < bytes.Length)
        {
            Assert.True(bytes[i] == 0xFF && (bytes[i + 1] & 0xE0) == 0xE0, $"sync at {i}");
            int version = (bytes[i + 1] >> 3) & 3; // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
            id = version & 1;
            bool lsf = id == 0;
            int bi = bytes[i + 2] >> 4, sf = (bytes[i + 2] >> 2) & 3, pad = (bytes[i + 2] >> 1) & 1;
            srf = sf;
            int table = version switch { 3 => 0, 2 => 1, 0 => 2, _ => throw new InvalidOperationException($"reserved version at {i}") };
            int fs = new[] { new[] { 44100, 48000, 32000 }, new[] { 22050, 24000, 16000 }, new[] { 11025, 12000, 8000 } }[table][sf];
            i += Bitstream.FrameBytes(Bitstream.BitratesFor(lsf)[bi], fs, pad == 1, lsf);
            n++;
        }
        Assert.Equal(bytes.Length, i);
        return (id, srf, n);
    }

    private static Audio Tone(int fs, double secs)
    {
        int n = (int)(fs * secs);
        float[] Ch(double f)
        {
            var c = new float[n];
            for (int i = 0; i < n; i++) c[i] = (float)(8000.0 * Math.Sin(2.0 * Math.PI * f * i / fs));
            return c;
        }
        return new Audio { SampleRate = fs, Channels = [Ch(440.0), Ch(1250.0)] };
    }

    [Fact]
    public void LsfStreams()
    {
        foreach (var (fs, field) in new[] { (22050, 0), (24000, 1), (16000, 2) })
        {
            foreach (var rate in new[] { RateMode.Cbr(32), RateMode.Cbr(160), RateMode.Cbr(8), RateMode.Vbr(4) })
            {
                var e = Encoder.Encode(Tone(fs, 1.0), new Config { Rate = rate, OutRate = fs });
                Assert.Equal(fs, e.SampleRate);
                var (id, srf, frames) = Walk(e.Bytes);
                Assert.Equal((0, field), (id, srf));
                Assert.Equal(e.Frames + 1, frames); // + tag frame
                Assert.Equal((fs + Encoder.TotalLag + 575) / 576, e.Frames);
                Assert.Equal(rate.IsCbr ? "Info"u8.ToArray() : "Xing"u8.ToArray(), e.Bytes[(4 + 17)..(4 + 21)]);
            }
        }
    }

    /// <summary>MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples.</summary>
    [Fact]
    public void Mpeg25Streams()
    {
        foreach (var (fs, field) in new[] { (11025, 0), (12000, 1), (8000, 2) })
        {
            foreach (var rate in new[] { RateMode.Cbr(8), RateMode.Cbr(16), RateMode.Cbr(64), RateMode.Vbr(4) })
            {
                var stereo = Tone(fs, 1.0);
                var mono = new Audio { SampleRate = fs, Channels = [Tone(fs, 1.0).Channels[0]] };
                foreach (var audio in new[] { stereo, mono })
                {
                    var e = Encoder.Encode(audio, new Config { Rate = rate });
                    Assert.Equal(fs, e.SampleRate);
                    Assert.Equal(0, (e.Bytes[1] >> 3) & 3); // version bits
                    var (_, srf, frames) = Walk(e.Bytes);
                    Assert.Equal(field, srf);
                    Assert.Equal((fs + 1057 + 575) / 576 + 1, frames); // + tag frame
                }
            }
        }
        // Downsampling to an MPEG-2.5 rate on request.
        var d = Encoder.Encode(Tone(44100, 0.5), new Config { Rate = RateMode.Cbr(16), OutRate = 8000 });
        Assert.Equal((8000, 2), (d.SampleRate, Walk(d.Bytes).Srf));
    }

    [Fact]
    public void Mpeg1StreamAt32k()
    {
        // 128 kbps stereo from 44.1 kHz is coded at 32 kHz (DESIGN §0), MPEG-1 field 2.
        var e = Encoder.Encode(Tone(44100, 0.5), new Config { Rate = RateMode.Cbr(128) });
        var (id, srf, frames) = Walk(e.Bytes);
        Assert.Equal((1, 2, e.Frames + 1), (id, srf, frames));
        Assert.Equal((32000 / 2 + Encoder.TotalLag + 1151) / 1152, e.Frames);
        Assert.Equal("Info"u8.ToArray(), e.Bytes[(4 + 32)..(4 + 36)]);
    }

    [Fact]
    public void ForcedLsfResampling()
    {
        var a = Tone(44100, 0.5);
        var e = Encoder.Encode(a, new Config { Rate = RateMode.Cbr(40), OutRate = 24000 });
        Assert.Equal((24000, 0), (e.SampleRate, Walk(e.Bytes).Id));
        // 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
        Assert.Throws<EncoderException>(() => Encoder.Encode(a, new Config { Rate = RateMode.Cbr(320), OutRate = 22050 }));
        e = Encoder.Encode(a, new Config { Rate = RateMode.Cbr(8) });
        Assert.Equal(0, Walk(e.Bytes).Id);
        // Defaults (DESIGN §12): 32 kbps stereo → 16 kHz, V7 → 24 kHz, 22.05 kHz input at 64 kbps stays.
        e = Encoder.Encode(a, new Config { Rate = RateMode.Cbr(32) });
        Assert.Equal((16000, 5500.0), (e.SampleRate, e.Lowpass));
        e = Encoder.Encode(a, new Config { Rate = RateMode.Vbr(7) });
        Assert.Equal((24000, 11000.0), (e.SampleRate, e.Lowpass));
        e = Encoder.Encode(Tone(22050, 0.5), new Config { Rate = RateMode.Cbr(64) });
        Assert.Equal((22050, 9000.0), (e.SampleRate, e.Lowpass));
        // MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate.
        e = Encoder.Encode(a, new Config { Rate = RateMode.Cbr(128) });
        Assert.Equal((32000, 1), (e.SampleRate, Walk(e.Bytes).Id));
        e = Encoder.Encode(a, new Config { Rate = RateMode.Cbr(192) });
        Assert.Equal((44100, 1), (e.SampleRate, Walk(e.Bytes).Id));
    }

    [Fact]
    public void NonFiniteSamplesAreSanitized()
    {
        var a = Tone(44100, 0.2);
        var clean = Tone(44100, 0.2);
        a.Channels[0][100] = float.PositiveInfinity;
        a.Channels[1][200] = float.NaN;
        clean.Channels[0][100] = Encoder.SampleLimit;
        clean.Channels[1][200] = 0.0f;
        var cfg = new Config { Rate = RateMode.Cbr(128) };
        Assert.Equal(Encoder.Encode(clean, cfg).Bytes, Encoder.Encode(a, cfg).Bytes);
    }

    [Fact]
    public void TuningSpecOverrides()
    {
        var t = Tuning.FromSpec("ath=-100,ton_ext=3.5,tail_slack=-2.5");
        Assert.Equal(-100.0, t.Ath);
        Assert.Equal(4, t.TonExt); // Rust round(): half away from zero
        Assert.Equal(-3, t.TailSlack);
        Assert.Throws<InvalidOperationException>(() => Tuning.FromSpec("nope=1"));
    }
}

public class StreamingTests
{
    /// <summary>
    /// Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes as
    /// the whole-signal encoder: resampling, LSF, mono downmix, attacks across piece boundaries, no tag.
    /// </summary>
    [Fact]
    public void StreamingMatchesWhole()
    {
        const int fs = 44100, n = fs * 3 / 2;
        // Tones with clicks every 0.3 s (short blocks) and a silent stretch.
        float[] Ch(double f)
        {
            var c = new float[n];
            for (int i = 0; i < n; i++)
            {
                if (i > fs / 2 && i < fs) continue;
                double click = i % (fs * 3 / 10) < 40 ? 20000.0 : 0.0;
                c[i] = (float)(6000.0 * Math.Sin(2.0 * Math.PI * f * i / fs) + click);
            }
            return c;
        }
        float[][] sig = [Ch(440.0), Ch(1250.0)];
        var cases = new List<(Config Cfg, bool MonoInput)>
        {
            (new Config { Rate = RateMode.Vbr(2), ChannelMode = ChannelMode.Joint }, false),
            (new Config { Rate = RateMode.Cbr(128), ChannelMode = ChannelMode.Joint }, false), // resampled to 32 kHz
            (new Config { Rate = RateMode.Cbr(32), ChannelMode = ChannelMode.Joint }, false),  // LSF 16 kHz
            (new Config { Rate = RateMode.Vbr(7), ChannelMode = ChannelMode.Mono }, false),
            (new Config { Rate = RateMode.Cbr(320), ChannelMode = ChannelMode.Stereo, WriteTag = false }, false),
            (new Config(), true),
        };
        int[] sizes = [0, 1, 575, 577, 1152, 4000, 30000];
        var rng = new Random(12345);
        foreach (var (cfg, monoInput) in cases)
        {
            float[][] channels = monoInput ? [sig[0]] : sig;
            var whole = Encoder.Encode(new Audio { SampleRate = fs, Channels = channels }, cfg);

            var stream = new Mp3StreamEncoder(fs, channels.Length, cfg);
            var outBytes = new List<byte>();
            int pos = 0;
            while (pos < n)
            {
                int len = Math.Min(n - pos, sizes[rng.Next(sizes.Length)]);
                var piece = channels.Select(c => c[pos..(pos + len)]).ToArray();
                outBytes.AddRange(stream.Encode(piece));
                pos += len;
            }
            outBytes.AddRange(stream.Finish());
            var o = outBytes.ToArray();
            var tag = stream.TagFrame();
            tag?.CopyTo(o, 0);
            string what = $"{cfg.Rate} {cfg.ChannelMode} mono={monoInput}";
            Assert.True(whole.Bytes.AsSpan().SequenceEqual(o), what);
            Assert.Equal(whole.Frames, stream.Stats.Frames);
            Assert.Equal(whole.Bytes.Length, stream.Stats.Bytes);
            Assert.Equal(cfg.WriteTag, tag != null);
        }
    }

    /// <summary>Bytes come out while encoding, not only at the end.</summary>
    [Fact]
    public void StreamingEmitsEarly()
    {
        var stream = new Mp3StreamEncoder(22050, 1, new Config { Rate = RateMode.Cbr(64) });
        var second = new float[22050];
        for (int i = 0; i < second.Length; i++) second[i] = (float)(8000.0 * Math.Sin(i * 0.1));
        long early = 0;
        for (int i = 0; i < 5; i++) early += stream.Encode([second]).Length;
        long rest = stream.Finish().Length;
        Assert.True(early > 4 * 8000 * 4 / 5, $"early {early}"); // ≈ 64 kbps × 5 s, minus what is still held
        Assert.Equal(early + rest, stream.Stats.Bytes);
        Assert.Throws<InvalidOperationException>(() => stream.Encode([second]));
    }

    /// <summary>The stream encoder rejects what the batch encoder rejects, with the same message.</summary>
    [Fact]
    public void StreamingErrorsMatchBatch()
    {
        foreach (var (fs, nch, cfg) in new[]
        {
            (11000, 2, new Config()),
            (44100, 3, new Config()),
            (44100, 2, new Config { Rate = RateMode.Cbr(100) }),
            (44100, 2, new Config { Rate = RateMode.Vbr(10) }),
            (22050, 2, new Config { Rate = RateMode.Cbr(320) }),
        })
        {
            var audio = new Audio { SampleRate = fs, Channels = Enumerable.Range(0, nch).Select(_ => new float[10]).ToArray() };
            var a = Assert.Throws<EncoderException>(() => Encoder.Encode(audio, cfg));
            var b = Assert.Throws<EncoderException>(() => new Mp3StreamEncoder(fs, nch, cfg));
            Assert.Equal(a.Message, b.Message);
        }
    }

    [Fact]
    public void StreamingResamplerMatchesWhole()
    {
        var x = new double[20000];
        for (int i = 0; i < x.Length; i++) x[i] = Math.Sin(i * 0.37) * 1000.0 + (i % 997 == 0 ? 5000.0 : 0.0);
        var whole = Resampler.Resample(x, 48000, 32000, 15000.0);
        var r = new Resampler(48000, 32000, 15000.0);
        var got = new List<double>();
        for (int pos = 0, step = 1; pos < x.Length; pos += step, step = step * 3 % 5003 + 1)
            got.AddRange(r.Process(x.AsSpan(pos, Math.Min(step, x.Length - pos))));
        got.AddRange(r.Finish());
        Assert.Equal(whole, got.ToArray());
    }
}
