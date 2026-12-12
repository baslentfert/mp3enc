using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Mp3Encoder;

public struct HuffInfo
{
    /// <summary>Number of big-value pairs.</summary>
    public int BigValues;
    /// <summary>Line index after the last count1 quadruple.</summary>
    public int Count1End;
    public int TableSelect0, TableSelect1, TableSelect2;
    public int Region0Count;
    public int Region1Count;
    /// <summary>Region boundaries in lines (as the decoder derives them, clipped to 2·big_values).</summary>
    public int Region1Start;
    public int Region2Start;
    /// <summary>0 → table 32 (A), 1 → table 33 (B).</summary>
    public int Count1Table;
    /// <summary>Total part3 bits.</summary>
    public uint Bits;

    public readonly int TableSelect(int r) => r == 0 ? TableSelect0 : r == 1 ? TableSelect1 : TableSelect2;
}

/// <summary>Huffman coding of the quantized spectrum (part3), with an optimal region split.</summary>
public static class Huffman
{
    /// <summary>Tables without linbits that may code values up to xlen − 1.</summary>
    private static ReadOnlySpan<byte> Small => [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15];
    private const uint Inf = 1u << 24;

    /// <summary>[t·256 + x'·16 + y'] = codeword length + sign bits for clamped values x', y' ≤ 15.</summary>
    private static readonly byte[] PairBits = BuildPairBits();

    private static byte[] BuildPairBits()
    {
        var t = new byte[32 * 256];
        Array.Fill(t, (byte)255);
        for (int tab = 1; tab < 32; tab++)
        {
            var h = Tables.Huffman[tab];
            for (int x = 0; x < h.Xlen; x++)
                for (int y = 0; y < h.Xlen; y++)
                    t[tab * 256 + x * 16 + y] = (byte)(h.Lens[x * h.Xlen + y] + (x > 0 ? 1 : 0) + (y > 0 ? 1 : 0));
        }
        return t;
    }

    /// <summary>
    /// Cost of lines [a, b) with every table (Inf where the table cannot code them).
    /// Returns the maximum value in the range.
    /// </summary>
    private static uint SegmentCosts(ReadOnlySpan<uint> ix, int a, int b, Span<uint> cost)
    {
        if (a >= b)
        {
            cost.Clear();
            return 0;
        }
        cost.Fill(Inf);
        var seg = ix[a..b];
        uint max = 0;
        foreach (var v in seg)
            if (v > max) max = v;
        if (max == 0) cost[0] = 0;
        var pb = PairBits;
        int pairs = seg.Length / 2;
        // Clamped pair index x'·16 + y' (≤ 255) of every pair, computed once.
        Span<byte> idx = stackalloc byte[288];
        uint b16 = 0, b24 = 0, n15 = 0;
        var row16 = pb.AsSpan(16 * 256, 256);
        var row24 = pb.AsSpan(24 * 256, 256);
        for (int p = 0; p < pairs; p++)
        {
            uint x0 = seg[2 * p], y0 = seg[2 * p + 1];
            byte i = (byte)(Math.Min(x0, 15u) * 16 + Math.Min(y0, 15u));
            idx[p] = i;
            b16 += row16[i];
            b24 += row24[i];
            n15 += (x0 >= 15 ? 1u : 0u) + (y0 >= 15 ? 1u : 0u);
        }
        if (max <= 15)
        {
            // Values ≤ 15: the clamped index is the real one.
            var pi = idx[..pairs];
            foreach (int t in Small)
            {
                if (max >= (uint)Tables.Huffman[t].Xlen) continue;
                ref byte row = ref pb[t * 256];
                uint sum = 0;
                foreach (byte i in pi) sum += Unsafe.Add(ref row, i); // i ≤ 255: inside the row
                cost[t] = sum;
            }
        }
        for (int t = 16; t < 32; t++)
        {
            uint lb = (uint)Tables.Huffman[t].Linbits;
            if (max < 15 + (1u << (int)lb))
                cost[t] = (t < 24 ? b16 : b24) + lb * n15;
        }
        return max;
    }

    /// <summary>Cheapest table for a region with maximum value max, given per-table costs.</summary>
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static (int Table, uint Cost) BestTable(uint max, ReadOnlySpan<uint> cost)
    {
        if (max == 0) return (0, 0);
        int bt = 0;
        uint bc = Inf;
        // Escape tables (16..31) may also be cheapest for values ≤ 15; Inf costs rule out tables
        // that cannot code max.
        if (max <= 15)
            foreach (int t in Small)
                if (cost[t] < bc) { bc = cost[t]; bt = t; }
        for (int t = 16; t < 32; t++)
            if (cost[t] < bc) { bc = cost[t]; bt = t; }
        return (bt, bc);
    }

    /// <summary>
    /// Choose big_values / count1 split, region split and tables; count the part3 bits.
    /// <paramref name="shortRegion0"/>: end of region0 in short blocks, 3 · sfbShort[3] (36; 72 at 8 kHz).
    /// </summary>
    [SkipLocalsInit]
    public static HuffInfo Analyze(ReadOnlySpan<uint> ix, int blockType, int[] sfbLong, int shortRegion0)
    {
        int i = 576;
        while (i > 1 && ix[i - 1] == 0 && ix[i - 2] == 0) i -= 2;
        int count1End = i;
        while (i > 3 && ix[i - 1] <= 1 && ix[i - 2] <= 1 && ix[i - 3] <= 1 && ix[i - 4] <= 1) i -= 4;
        int bigEnd = i;

        // count1 region: table A vs table B (fixed 4 bits).
        uint ca = 0, cb = 0;
        var hl32 = Tables.Huffman[32].Lens;
        for (int q = bigEnd; q < count1End; q += 4)
        {
            int idx = (int)(8 * ix[q] + 4 * ix[q + 1] + 2 * ix[q + 2] + ix[q + 3]);
            uint signs = ix[q] + ix[q + 1] + ix[q + 2] + ix[q + 3];
            ca += hl32[idx] + signs;
            cb += 4 + signs;
        }
        int count1Table = cb < ca ? 1 : 0;

        var info = new HuffInfo { BigValues = bigEnd / 2, Count1End = count1End, Count1Table = count1Table };
        Span<uint> costs = stackalloc uint[32];
        uint bigBits;
        if (blockType != 0)
        {
            // Window switching: region0 = lines 0..sfbShort[3]·3 (short) or 0..sfbLong[8]
            // (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
            int r1 = Math.Min(blockType == 2 ? shortRegion0 : sfbLong[8], bigEnd);
            uint m0 = SegmentCosts(ix, 0, r1, costs);
            var (t0, c0) = BestTable(m0, costs);
            uint m1 = SegmentCosts(ix, r1, bigEnd, costs);
            var (t1, c1) = BestTable(m1, costs);
            info.TableSelect0 = t0;
            info.TableSelect1 = t1;
            info.TableSelect2 = 0;
            info.Region1Start = r1;
            info.Region2Start = bigEnd;
            bigBits = c0 + c1;
        }
        else
        {
            // Segments = scalefactor bands clipped to the big-values region.
            int nseg = 0;
            while (nseg < 22 && sfbLong[nseg] < bigEnd) nseg++;
            // prefix[s·32 + t] = cost of segments 0..s−1 with table t.
            Span<uint> prefix = stackalloc uint[23 * 32];
            prefix[..32].Clear();
            Span<uint> segMax = stackalloc uint[22];
            for (int s = 0; s < nseg; s++)
            {
                segMax[s] = SegmentCosts(ix, sfbLong[s], Math.Min(sfbLong[s + 1], bigEnd), costs);
                var prev = prefix.Slice(s * 32, 32);
                var next = prefix.Slice(s * 32 + 32, 32);
                for (int t = 0; t < 32; t++) next[t] = prev[t] + costs[t];
            }
            // Memo of region(a, b) (pure, so caching does not change the result): cost, or
            // uint.MaxValue = not computed yet; table alongside.
            Span<uint> memoCost = stackalloc uint[23 * 23];
            memoCost.Fill(uint.MaxValue);
            Span<byte> memoTab = stackalloc byte[23 * 23];
            var regions = new RegionCache(memoCost, memoTab, segMax, prefix);

            uint bestC = uint.MaxValue;
            int bestR0 = 0, bestR1 = 0, bt0 = 0, bt1 = 0, bt2 = 0;
            for (int r0 = 0; r0 < 16; r0++)
            {
                int a1 = Math.Min(r0 + 1, nseg);
                uint c0 = regions.Get(0, a1, out int t0);
                for (int r1 = 0; r1 < 8; r1++)
                {
                    if (r0 + r1 + 2 > 22) continue;
                    int a2 = Math.Min(r0 + r1 + 2, nseg);
                    uint c1 = regions.Get(a1, a2, out int t1);
                    uint c2 = regions.Get(a2, nseg, out int t2);
                    uint c = c0 + c1 + c2;
                    if (c < bestC)
                    {
                        bestC = c; bestR0 = r0; bestR1 = r1; bt0 = t0; bt1 = t1; bt2 = t2;
                    }
                }
            }
            info.TableSelect0 = bt0;
            info.TableSelect1 = bt1;
            info.TableSelect2 = bt2;
            info.Region0Count = bestR0;
            info.Region1Count = bestR1;
            info.Region1Start = Math.Min(sfbLong[bestR0 + 1], bigEnd);
            info.Region2Start = Math.Min(sfbLong[bestR0 + bestR1 + 2], bigEnd);
            bigBits = bestC;
        }
        info.Bits = bigBits + Math.Min(ca, cb);
        return info;
    }

    /// <summary>Lazily computed cheapest table and cost for the segment range [a, b) (Rust: memoized closure).</summary>
    private readonly ref struct RegionCache(Span<uint> memoCost, Span<byte> memoTab, ReadOnlySpan<uint> segMax, ReadOnlySpan<uint> prefix)
    {
        private readonly Span<uint> _memoCost = memoCost;
        private readonly Span<byte> _memoTab = memoTab;
        private readonly ReadOnlySpan<uint> _segMax = segMax;
        private readonly ReadOnlySpan<uint> _prefix = prefix;

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public uint Get(int a, int b, out int table)
        {
            if (a >= b)
            {
                table = 0;
                return 0;
            }
            int k = a * 23 + b;
            uint c = _memoCost[k];
            if (c != uint.MaxValue)
            {
                table = _memoTab[k];
                return c;
            }
            return Compute(a, b, k, out table);
        }

        private uint Compute(int a, int b, int k, out int table)
        {
            uint max = 0;
            for (int s = a; s < b; s++)
                if (_segMax[s] > max) max = _segMax[s];
            ref uint hi = ref Unsafe.Add(ref MemoryMarshal.GetReference(_prefix), b * 32);
            ref uint lo = ref Unsafe.Add(ref MemoryMarshal.GetReference(_prefix), a * 32);
            int bt = 0;
            uint bc = 0;
            if (max != 0)
            {
                bc = Inf;
                // Same candidates and order as BestTable (first minimum wins).
                if (max <= 15)
                {
                    foreach (int t in Small)
                    {
                        uint ct = Unsafe.Add(ref hi, t) - Unsafe.Add(ref lo, t);
                        if (ct < bc) { bc = ct; bt = t; }
                    }
                }
                for (int t = 16; t < 32; t++)
                {
                    uint ct = Unsafe.Add(ref hi, t) - Unsafe.Add(ref lo, t);
                    if (ct < bc) { bc = ct; bt = t; }
                }
            }
            _memoCost[k] = bc;
            _memoTab[k] = (byte)bt;
            table = bt;
            return bc;
        }
    }

    private static void WriteValueExtra(BitWriter bw, uint v, bool neg, int linbits)
    {
        if (linbits > 0 && v >= 15) bw.Put(v - 15, linbits);
        if (v != 0) bw.Put(neg, 1);
    }

    /// <summary>Write part3 for one granule/channel. neg[i] is the sign of line i.</summary>
    public static void Write(BitWriter bw, ReadOnlySpan<uint> ix, ReadOnlySpan<bool> neg, in HuffInfo info)
    {
        int bigEnd = 2 * info.BigValues;
        for (int i = 0; i < bigEnd; i += 2)
        {
            int t = i < info.Region1Start ? info.TableSelect0 : i < info.Region2Start ? info.TableSelect1 : info.TableSelect2;
            if (t == 0) continue;
            var h = Tables.Huffman[t];
            uint x = ix[i], y = ix[i + 1];
            uint xc = x, yc = y;
            if (h.Linbits > 0) { xc = Math.Min(x, 15u); yc = Math.Min(y, 15u); }
            int idx = (int)xc * h.Xlen + (int)yc;
            bw.Put(h.Codes[idx], h.Lens[idx]);
            WriteValueExtra(bw, x, neg[i], h.Linbits);
            WriteValueExtra(bw, y, neg[i + 1], h.Linbits);
        }
        var hc = Tables.Huffman[32 + info.Count1Table];
        for (int i = bigEnd; i < info.Count1End; i += 4)
        {
            int idx = (int)(8 * ix[i] + 4 * ix[i + 1] + 2 * ix[i + 2] + ix[i + 3]);
            bw.Put(hc.Codes[idx], hc.Lens[idx]);
            for (int k = 0; k < 4; k++)
                if (ix[i + k] != 0) bw.Put(neg[i + k], 1);
        }
    }
}
