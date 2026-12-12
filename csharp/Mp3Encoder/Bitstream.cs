using System.Diagnostics;

namespace Mp3Encoder;

/// <summary>MSB-first bit writer.</summary>
public sealed class BitWriter
{
    private byte[] _buf = new byte[256];
    private int _len;
    private ulong _acc;
    private int _n;

    /// <summary>Append the low <paramref name="bits"/> bits of <paramref name="value"/> (bits ≤ 32).</summary>
    public void Put(uint value, int bits)
    {
        Debug.Assert(bits <= 32);
        if (bits == 0) return;
        Debug.Assert(bits == 32 || value >> bits == 0, $"value {value} does not fit {bits} bits");
        _acc = (_acc << bits) | ((ulong)value & ((1UL << bits) - 1));
        _n += bits;
        while (_n >= 8)
        {
            _n -= 8;
            if (_len == _buf.Length) Array.Resize(ref _buf, _buf.Length * 2);
            _buf[_len++] = (byte)(_acc >> _n);
        }
    }

    public void Put(int value, int bits) => Put((uint)value, bits);
    public void Put(bool value, int bits) => Put(value ? 1u : 0u, bits);

    public int BitLen => _len * 8 + _n;

    /// <summary>Bytes written so far, the last one zero-padded.</summary>
    public byte[] ToBytes()
    {
        if (_n > 0) Put(0u, 8 - _n);
        return _buf.AsSpan(0, _len).ToArray();
    }
}

/// <summary>Channel mode field of the header.</summary>
public enum Mode
{
    Stereo = 0,
    Joint = 1,
    Mono = 3,
}

/// <summary>Frame header, side information and main data (DESIGN §8).</summary>
public static class Bitstream
{
    public static readonly int[] Bitrates = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    /// <summary>MPEG-2 LSF (16 / 22.05 / 24 kHz) bitrates.</summary>
    public static readonly int[] BitratesLsf = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    /// <summary>Bitrate table of the MPEG version.</summary>
    public static int[] BitratesFor(bool lsf) => lsf ? BitratesLsf : Bitrates;

    public static int SideInfoBytes(int nch, bool lsf) => (lsf, nch) switch
    {
        (false, 1) => 17,
        (false, _) => 32,
        (true, 1) => 9,
        (true, _) => 17,
    };

    /// <summary>Frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or 72000·kbps/fs (LSF, 576).</summary>
    public static int FrameBytes(int kbps, int fs, bool padding, bool lsf)
    {
        uint k = lsf ? 72_000u : 144_000u;
        return (int)(k * (uint)kbps / (uint)fs) + (padding ? 1 : 0);
    }

    /// <summary>
    /// <paramref name="srIndex"/> is the table index from Layout.SampleRateIndex (0..2 MPEG-1,
    /// 3..5 MPEG-2 LSF, 6..8 MPEG-2.5).
    /// </summary>
    private static readonly uint[] s_versionBits = [3, 2, 0];

    public static byte[] Header(int bitrateIndex, int srIndex, bool padding, Mode mode, int modeExt)
    {
        var bw = new BitWriter();
        bw.Put(0x7FFu, 11); // sync
        // Version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
        bw.Put(s_versionBits[srIndex / 3], 2);
        bw.Put(1u, 2); // layer III
        bw.Put(1u, 1); // no CRC
        bw.Put(bitrateIndex, 4);
        bw.Put(srIndex % 3, 2);
        bw.Put(padding, 1);
        bw.Put(0u, 1); // private
        bw.Put((int)mode, 2);
        bw.Put(modeExt, 2);
        bw.Put(0u, 1); // copyright
        bw.Put(1u, 1); // original
        bw.Put(0u, 2); // emphasis
        return bw.ToBytes();
    }

    /// <summary>Side information for one frame; gr[g][ch] (2 granules MPEG-1, 1 granule LSF).</summary>
    public static byte[] SideInfo(int mainDataBegin, Coded[][] gr)
    {
        int nch = gr[0].Length;
        bool lsf = gr.Length == 1;
        var bw = new BitWriter();
        if (lsf)
        {
            bw.Put(mainDataBegin, 8);
            bw.Put(0u, nch == 1 ? 1 : 2);
        }
        else
        {
            bw.Put(mainDataBegin, 9);
            bw.Put(0u, nch == 1 ? 5 : 3);
            foreach (var c in gr[1])
                for (int s = 0; s < 4; s++)
                    bw.Put(c.Scfsi[s], 1);
        }
        foreach (var granule in gr)
        {
            foreach (var c in granule)
            {
                var h = c.Huff;
                bw.Put((uint)c.Part23Length, 12);
                bw.Put(h.BigValues, 9);
                bw.Put(c.Params.Gg, 8);
                bw.Put(c.ScalefacCompress, lsf ? 9 : 4);
                if (c.BlockType != 0)
                {
                    bw.Put(1u, 1);
                    bw.Put(c.BlockType, 2);
                    bw.Put(0u, 1); // mixed_block_flag
                    bw.Put(h.TableSelect0, 5);
                    bw.Put(h.TableSelect1, 5);
                    bw.Put(0u, 9); // subblock_gain[3]
                }
                else
                {
                    bw.Put(0u, 1);
                    bw.Put(h.TableSelect0, 5);
                    bw.Put(h.TableSelect1, 5);
                    bw.Put(h.TableSelect2, 5);
                    bw.Put(h.Region0Count, 4);
                    bw.Put(h.Region1Count, 3);
                }
                if (!lsf)
                    bw.Put(c.Params.Preflag, 1); // LSF: implied by scalefac_compress >= 500
                bw.Put(c.Params.ScalefacScale, 1);
                bw.Put(h.Count1Table, 1);
            }
        }
        var outBytes = bw.ToBytes();
        Debug.Assert(outBytes.Length == SideInfoBytes(nch, lsf));
        return outBytes;
    }

    /// <summary>LSF scalefactors: slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2).</summary>
    private static void WriteScalefactorsLsf(BitWriter bw, Coded c)
    {
        Span<int> slen = stackalloc int[4];
        Span<int> nr = stackalloc int[4];
        Quantize.LsfSlen(c.ScalefacCompress, c.BlockType == 2, slen, nr);
        int slot = 0;
        for (int i = 0; i < 4; i++)
            for (int k = 0; k < nr[i]; k++)
            {
                bw.Put(c.Params.Sf[slot], slen[i]);
                slot++;
            }
    }

    /// <summary>Scalefactors (part2) of one granule/channel. scfsi is all-false for granule 0.</summary>
    private static void WriteScalefactors(BitWriter bw, Coded c, ReadOnlySpan<bool> scfsi)
    {
        int s1 = Quantize.Slen1[c.ScalefacCompress], s2 = Quantize.Slen2[c.ScalefacCompress];
        if (c.BlockType == 2)
        {
            for (int slot = 0; slot < 36; slot++)
                bw.Put(c.Params.Sf[slot], slot < 18 ? s1 : s2);
        }
        else
        {
            for (int g = 0; g < 4; g++)
            {
                if (scfsi[g]) continue;
                var (a, b) = Quantize.ScfsiGroups[g];
                for (int i = a; i < b; i++)
                    bw.Put(c.Params.Sf[i], g < 2 ? s1 : s2);
            }
        }
    }

    private static readonly bool[] NoScfsi = new bool[4];

    /// <summary>Main data of one frame (part2 + part3 for each granule and channel), byte-padded.</summary>
    public static byte[] MainData(Coded[][] gr)
    {
        bool lsf = gr.Length == 1;
        var bw = new BitWriter();
        for (int g = 0; g < gr.Length; g++)
        {
            foreach (var c in gr[g])
            {
                int start = bw.BitLen;
                if (lsf)
                    WriteScalefactorsLsf(bw, c);
                else
                    WriteScalefactors(bw, c, g == 1 ? c.Scfsi : NoScfsi);
                Debug.Assert(bw.BitLen - start == c.Part2Bits);
                Huffman.Write(bw, c.Ix, c.Neg, c.Huff);
                Debug.Assert(bw.BitLen - start == c.Part23Length);
            }
        }
        return bw.ToBytes();
    }
}
