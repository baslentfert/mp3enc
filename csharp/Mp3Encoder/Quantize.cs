using System.Diagnostics;
using System.Runtime.CompilerServices;

namespace Mp3Encoder;

/// <summary>39 scalefactor slots (long: sfb 0..20, short: 3·sfb + window), value semantics.</summary>
[InlineArray(39)]
public struct Sf39
{
    private int _e0;
}

/// <summary>Quantizer parameters of one granule/channel (a value type: copies are clones).</summary>
public struct Params
{
    public int Gg;
    /// <summary>Scalefactors by slot (long: sfb 0..20, short: 3·sfb + window).</summary>
    public Sf39 Sf;
    public bool ScalefacScale;
    public bool Preflag;

    public readonly int M => ScalefacScale ? 4 : 2;

    /// <summary>Quantizer step exponent of a band.</summary>
    public readonly int Q(in Band b) =>
        b.HasSf ? Gg - 210 - M * (Sf[b.Sf] + (Preflag ? 1 : 0) * b.Pretab) : Gg - 210;
}

/// <summary>A fully coded granule/channel.</summary>
public sealed class Coded
{
    public int BlockType;
    public Params Params;
    public uint[] Ix = [];
    public bool[] Neg = [];
    public HuffInfo Huff;
    public int ScalefacCompress;
    public int Part2Bits;
    /// <summary>Only meaningful for granule 1.</summary>
    public bool[] Scfsi = new bool[4];

    public int Part23Length => Part2Bits + (int)Huff.Bits;

    /// <summary>Apply scfsi against granule 0 of the same channel (both must be non-short).</summary>
    public void ApplyScfsi(Coded gr0)
    {
        if (BlockType == 2 || gr0.BlockType == 2) return;
        for (int g = 0; g < 4; g++)
        {
            var (a, b) = Quantize.ScfsiGroups[g];
            ReadOnlySpan<int> mine = Params.Sf;
            ReadOnlySpan<int> theirs = gr0.Params.Sf;
            Scfsi[g] = mine[a..b].SequenceEqual(theirs[a..b]);
        }
        var (c, bits) = Quantize.ScalefactorCompress(Params.Sf, false, Scfsi);
        ScalefacCompress = c;
        Part2Bits = bits;
    }
}

/// <summary>
/// Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
/// to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0.
/// </summary>
public static class Quantize
{
    public const int MaxIx = 8191;
    internal const int QLo = -210;
    internal const int QHi = 45;
    /// <summary>Lowest q reachable: gg 0 − 210 − 4·(15 + 3).</summary>
    internal const int QTableMin = -290;

    public static readonly int[] Slen1 = [0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4];
    public static readonly int[] Slen2 = [0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3];
    /// <summary>scfsi groups of long-block scalefactor bands.</summary>
    public static readonly (int, int)[] ScfsiGroups = [(0, 6), (6, 11), (11, 16), (16, 21)];

    /// <summary>ix^(4/3).</summary>
    internal static readonly double[] Pow43 = BuildPow43();
    /// <summary>2^(q/4), indexed by q − QTableMin.</summary>
    internal static readonly double[] Step = BuildStep(false);
    /// <summary>2^(−3q/16), indexed by q − QTableMin.</summary>
    internal static readonly double[] Inv34 = BuildStep(true);

    private static double[] BuildPow43()
    {
        var t = new double[MaxIx + 1];
        for (int i = 0; i <= MaxIx; i++) t[i] = Math.Pow(i, 4.0 / 3.0);
        return t;
    }

    private static double[] BuildStep(bool inv)
    {
        var t = new double[QHi - QTableMin + 1];
        for (int q = QTableMin; q <= QHi; q++)
            t[q - QTableMin] = inv ? LibM.Exp2(-0.1875 * q) : LibM.Exp2(q / 4.0);
        return t;
    }

    private static int BitsNeeded(int v) => 32 - System.Numerics.BitOperations.LeadingZeroCount((uint)Math.Max(v, 0));

    private static readonly bool[] NoScfsi = new bool[4];

    /// <summary>Choose scalefac_compress with minimal part2 bits; returns (index, bits).</summary>
    public static (int, int) ScalefactorCompress(ReadOnlySpan<int> sf, bool isShort, ReadOnlySpan<bool> scfsi)
    {
        int max1 = 0, max2 = 0, n1 = 0, n2 = 0;
        if (isShort)
        {
            for (int i = 0; i < 18; i++) max1 = Math.Max(max1, sf[i]);
            for (int i = 18; i < 36; i++) max2 = Math.Max(max2, sf[i]);
            // Rust: .max().unwrap_or(0) — the maximum of the slots, which may be below 0 only
            // if a scalefactor were negative (never: they are clamped to 0..sfmax).
            n1 = 18; n2 = 18;
        }
        else
        {
            for (int g = 0; g < 4; g++)
            {
                if (scfsi[g]) continue;
                var (a, b) = ScfsiGroups[g];
                int m = int.MinValue;
                for (int i = a; i < b; i++) m = Math.Max(m, sf[i]);
                if (g < 2) { max1 = Math.Max(max1, m); n1 += b - a; }
                else { max2 = Math.Max(max2, m); n2 += b - a; }
            }
        }
        int need1 = BitsNeeded(max1), need2 = BitsNeeded(max2);
        int bestC = -1, bestBits = int.MaxValue;
        for (int c = 0; c < 16; c++)
        {
            if (Slen1[c] < need1 || Slen2[c] < need2) continue;
            int bits = n1 * Slen1[c] + n2 * Slen2[c];
            if (bits < bestBits) { bestBits = bits; bestC = c; }
        }
        if (bestC < 0) throw new InvalidOperationException("scalefactors exceed their limits");
        return (bestC, bestBits);
    }

    /// <summary>
    /// LSF scalefactor partitions (number of scalefactor slots per slen group), ISO 13818-3
    /// Table B.6 without intensity stereo: [table][long = 0 | short = 1][partition].
    /// </summary>
    private static readonly int[][][] LsfNr =
    [
        [[6, 5, 5, 5], [9, 9, 9, 9]],
        [[6, 5, 7, 3], [9, 9, 12, 6]],
        [[11, 10, 0, 0], [18, 18, 0, 0]],
    ];
    /// <summary>Largest slen per partition that each LSF table can signal.</summary>
    private static readonly int[][] LsfMaxSlen = [[4, 4, 3, 3], [4, 4, 3, 0], [3, 2, 0, 0]];

    /// <summary>
    /// Decode an LSF scalefac_compress (0..511, no intensity stereo) into slen per partition
    /// and slots per partition; returns preflag.
    /// </summary>
    public static bool LsfSlen(int cc, bool isShort, Span<int> slen, Span<int> nr)
    {
        uint c = (uint)cc;
        int t;
        bool preflag;
        if (c < 400)
        {
            t = 0; preflag = false;
            slen[0] = (int)((c >> 4) / 5); slen[1] = (int)((c >> 4) % 5); slen[2] = (int)((c & 15) >> 2); slen[3] = (int)(c & 3);
        }
        else if (c < 500)
        {
            c -= 400;
            t = 1; preflag = false;
            slen[0] = (int)((c >> 2) / 5); slen[1] = (int)((c >> 2) % 5); slen[2] = (int)(c & 3); slen[3] = 0;
        }
        else
        {
            c -= 500;
            t = 2; preflag = true;
            slen[0] = (int)(c / 3); slen[1] = (int)(c % 3); slen[2] = 0; slen[3] = 0;
        }
        LsfNr[t][isShort ? 1 : 0].CopyTo(nr);
        return preflag;
    }

    /// <summary>
    /// Cheapest LSF scalefactor encoding for the canonical scalefactors sf (preflag not applied).
    /// Table 2 (which implies preflag) is only tried for long blocks, with pretab subtracted.
    /// Returns (scalefac_compress, part2 bits, preflag).
    /// </summary>
    public static (int, int, bool) LsfScalefactorCompress(ReadOnlySpan<int> sf, bool isShort)
    {
        bool found = false;
        (int, int, bool) best = default;
        Span<int> v = stackalloc int[39];
        Span<int> slen = stackalloc int[4];
        var pretab = Layout.PretabTable;
        for (int t = 0; t < 3; t++)
        {
            if (t == 2 && isShort) continue;
            sf[..39].CopyTo(v);
            if (t == 2)
            {
                bool below = false;
                for (int b = 11; b < 21; b++) below |= v[b] < pretab[b];
                if (below) continue;
                for (int b = 11; b < 21; b++) v[b] -= pretab[b];
            }
            var nr = LsfNr[t][isShort ? 1 : 0];
            int slot = 0;
            bool ok = true;
            for (int i = 0; i < 4; i++)
            {
                int m = 0;
                if (nr[i] > 0)
                {
                    m = int.MinValue;
                    for (int k = slot; k < slot + nr[i]; k++) m = Math.Max(m, v[k]);
                }
                slot += nr[i];
                slen[i] = BitsNeeded(m);
                ok &= slen[i] <= LsfMaxSlen[t][i];
            }
            if (!ok) continue;
            int bits = 0;
            for (int i = 0; i < 4; i++) bits += nr[i] * slen[i];
            int c = t switch
            {
                0 => ((slen[0] * 5 + slen[1]) << 4) + (slen[2] << 2) + slen[3],
                1 => 400 + ((slen[0] * 5 + slen[1]) << 2) + slen[2],
                _ => 500 + slen[0] * 3 + slen[1],
            };
            if (!found || bits < best.Item2)
            {
                best = (c, bits, t == 2);
                found = true;
            }
        }
        if (!found) throw new InvalidOperationException("scalefactors exceed their limits");
        return best;
    }

    /// <summary>Floor-division based ceil(a / m) for m &gt; 0 (Rust: −((−a).div_euclid(m))).</summary>
    internal static int CeilDiv(int a, int m)
    {
        int n = -a;
        int q = n / m;
        if (n % m < 0) q -= 1;
        return -q;
    }
}

/// <summary>Quantization of one granule/channel spectrum.</summary>
public sealed class Quantizer
{
    private readonly Layout _layout;
    private readonly int _blockType;
    private readonly int[] _sfbLong;
    private readonly double[] _xmin;
    private readonly double[] _xabs = new double[576];
    private readonly double[] _x34 = new double[576];
    private readonly bool[] _neg = new bool[576];
    private uint[] _ix = new uint[576];
    private readonly int[] _qb;

    /// <summary>End of Huffman region0 in short blocks: 3 · sfbShort[3] (band 3 of window 0).</summary>
    private int ShortRegion0 => _layout.Short ? 3 * _layout.Bands[9].Lo : 36;

    public Quantizer(Layout layout, int blockType, int[] sfbLong, ReadOnlySpan<double> xr, double[] xmin)
    {
        _layout = layout;
        _blockType = blockType;
        _sfbLong = sfbLong;
        _xmin = xmin;
        _qb = new int[layout.Bands.Length];
        for (int i = 0; i < 576; i++)
        {
            double a = Math.Abs(xr[i]);
            _xabs[i] = a;
            _x34[i] = Math.Sqrt(a) * Math.Sqrt(Math.Sqrt(a)); // |x|^0.75
            _neg[i] = xr[i] < 0.0;
        }
    }

    /// <summary>Quantization noise of a band at step q; false if some ix &gt; 8191.</summary>
    private bool BandNoise(in Band b, int q, out double noise)
    {
        int k = q - Quantize.QTableMin;
        double inv = Quantize.Inv34[k], step = Quantize.Step[k];
        var pow43 = Quantize.Pow43;
        var x34 = _x34;
        var xabs = _xabs;
        noise = 0.0;
        for (int i = b.Start; i < b.End; i++)
        {
            double v = x34[i] * inv + 0.4054;
            if (v >= Quantize.MaxIx + 1) return false;
            double d = xabs[i] - pow43[(int)v] * step;
            noise += d * d;
        }
        return true;
    }

    private bool BandOk(in Band b, int q, double xmin) => BandNoise(b, q, out double n) && n <= xmin;

    /// <summary>Step 1: largest q with noise ≤ xmin and no overflow.</summary>
    private int BandQ(in Band b, double xmin)
    {
        double en = 0.0;
        for (int i = b.Start; i < b.End; i++) en += _xabs[i] * _xabs[i];
        if (en <= xmin) return Quantize.QHi;
        double max34 = 0.0;
        for (int i = b.Start; i < b.End; i++) max34 = RustMath.FMax(max34, _x34[i]);
        // Smallest q without overflow: max34·2^(−3q/16) + 0.4054 < 8192.
        int qmin = RustMath.F64ToI32(Math.Floor(-Math.Log2((Quantize.MaxIx + 0.5) / max34) / 0.1875));
        qmin = Math.Clamp(qmin, Quantize.QLo, Quantize.QHi);
        while (qmin < Quantize.QHi && !BandNoise(b, qmin, out _)) qmin++;
        if (!BandOk(b, qmin, xmin)) return qmin;
        if (BandOk(b, Quantize.QHi, xmin)) return Quantize.QHi;
        int lo = qmin, hi = Quantize.QHi;
        while (hi - lo > 1)
        {
            int mid = (lo + hi) / 2;
            if (BandOk(b, mid, xmin)) lo = mid; else hi = mid;
        }
        return lo;
    }

    /// <summary>Quantize all lines into _ix; false on overflow.</summary>
    private bool QuantizeAll(in Params p)
    {
        var bands = _layout.Bands;
        var x34 = _x34;
        var ix = _ix;
        for (int bi = 0; bi < bands.Length; bi++)
        {
            ref readonly Band b = ref bands[bi];
            int q = Math.Max(p.Q(b), Quantize.QTableMin);
            double inv = Quantize.Inv34[q - Quantize.QTableMin];
            for (int i = b.Start; i < b.End; i++)
            {
                double v = x34[i] * inv + 0.4054;
                if (v >= Quantize.MaxIx + 1) return false;
                ix[i] = (uint)v;
            }
        }
        return true;
    }

    private int Part2Bits(in Params p) =>
        _layout.Lsf
            ? Quantize.LsfScalefactorCompress(p.Sf, _layout.Short).Item2
            : Quantize.ScalefactorCompress(p.Sf, _layout.Short, s_noScfsi).Item2;

    private static readonly bool[] s_noScfsi = new bool[4];

    /// <summary>Total bits (part2 + part3) for parameters, or −1 on overflow.</summary>
    public long Bits(in Params p)
    {
        if (!QuantizeAll(p)) return -1;
        return Part2Bits(p) + Huffman.Analyze(_ix, _blockType, _sfbLong, ShortRegion0).Bits;
    }

    /// <summary>Ideal (noise-shaped) parameters, DESIGN §7 steps 1–4.</summary>
    public Params Ideal()
    {
        var bands = _layout.Bands;
        var qb = _qb;
        for (int i = 0; i < bands.Length; i++) qb[i] = BandQ(bands[i], _xmin[i]);

        // Gain set by the coarsest band that actually needs coding (bands whose energy is
        // below the mask, q = 45, do not pin the gain).
        int maxq = int.MinValue, tail = int.MaxValue, anySfBand = int.MinValue;
        int slack = Tuning.Get().TailSlack;
        for (int i = 0; i < bands.Length; i++)
        {
            int q = qb[i];
            if (bands[i].HasSf)
            {
                anySfBand = Math.Max(anySfBand, q);
                if (q < Quantize.QHi) maxq = Math.Max(maxq, q);
            }
            else
            {
                tail = Math.Min(tail, q + 210 + slack);
            }
        }
        if (maxq == int.MinValue) maxq = anySfBand;

        // Every scalefac_scale / preflag combination meets the mask; take the cheapest.
        int nPre = _layout.Short || _layout.Lsf ? 1 : 2;
        bool have = false;
        long bestBits = 0;
        Params best = default;
        for (int sc = 0; sc < 2; sc++)
        {
            for (int pr = 0; pr < nPre; pr++)
            {
                var p = Candidate(qb, maxq, tail, sc == 1, pr == 1);
                while (!QuantizeAll(p) && p.Gg < 255) p.Gg++;
                long bits = Bits(p);
                if (bits < 0) bits = uint.MaxValue;
                if (!have || bits < bestBits)
                {
                    have = true;
                    bestBits = bits;
                    best = p;
                }
            }
        }
        return best;
    }

    /// <summary>
    /// Ideal parameters for one scalefac_scale / preflag choice: gain pinned by the coarsest
    /// band (or lowered until every band's step fits the scalefactor range).
    /// </summary>
    private Params Candidate(int[] qb, int maxq, int tail, bool scale, bool pre)
    {
        var bands = _layout.Bands;
        int m = scale ? 4 : 2;
        int lim = int.MaxValue;
        for (int i = 0; i < bands.Length; i++)
        {
            if (!bands[i].HasSf) continue;
            int pt = pre ? bands[i].Pretab : 0;
            lim = Math.Min(lim, qb[i] + 210 + m * (bands[i].SfMax + pt));
        }
        int gg = Math.Clamp(Math.Min(Math.Min(maxq + 210, lim), tail), 0, 255);
        var p = new Params { Gg = gg, ScalefacScale = scale, Preflag = pre };
        for (int i = 0; i < bands.Length; i++)
        {
            if (!bands[i].HasSf) continue;
            int pt = pre ? bands[i].Pretab : 0;
            p.Sf[bands[i].Sf] = Math.Clamp(Quantize.CeilDiv(gg - 210 - qb[i], m) - pt, 0, bands[i].SfMax);
        }
        return p;
    }

    private bool Feasible(in Params p, uint maxBits)
    {
        long b = Bits(p);
        return b >= 0 && b <= maxBits;
    }

    /// <summary>Smallest gg in [lo, hi] with bits ≤ maxBits, given that hi is feasible.</summary>
    private Params SearchGg(in Params p, int lo, int hi, uint maxBits)
    {
        var t = p;
        t.Gg = lo;
        if (Feasible(t, maxBits)) return t;
        while (hi - lo > 1)
        {
            t.Gg = (lo + hi) / 2;
            if (Feasible(t, maxBits)) hi = t.Gg; else lo = t.Gg;
        }
        t.Gg = hi;
        return t;
    }

    /// <summary>Raise the global gain (sf fixed) until the granule fits maxBits.</summary>
    public Params Fit(in Params p, uint maxBits)
    {
        if (Feasible(p, maxBits)) return p;
        var t = p;
        t.Gg = 255;
        if (!Feasible(t, maxBits))
        {
            // Scalefactors too costly: fall back to flat quantization.
            t = new Params { Gg = 255 };
            return SearchGg(t, 0, 255, maxBits);
        }
        return SearchGg(p, p.Gg, 255, maxBits);
    }

    /// <summary>
    /// Over-noise of a quantization: Σ over bands of max(0, 10·log10(noise / xmin)) in dB,
    /// and the slot of the worst band that can still be amplified (−1 if none).
    /// </summary>
    private double OverNoise(in Params p, out int worstSlot)
    {
        double sum = 0.0;
        worstSlot = -1;
        double worstDb = 0.0;
        var bands = _layout.Bands;
        for (int i = 0; i < bands.Length; i++)
        {
            ref readonly Band b = ref bands[i];
            int q = Math.Clamp(p.Q(b), Quantize.QTableMin, Quantize.QHi);
            if (!BandNoise(b, q, out double noise)) continue;
            double ratio = noise / RustMath.FMax(_xmin[i], 1e-30);
            if (ratio <= 1.0) continue;
            double db = 10.0 * Math.Log10(ratio);
            sum += db;
            if (b.HasSf && p.Sf[b.Sf] < b.SfMax && (worstSlot < 0 || db > worstDb))
            {
                worstSlot = b.Sf;
                worstDb = db;
            }
        }
        return sum;
    }

    /// <summary>
    /// Outer loop (as in ISO/LAME): after the budget fit, amplify the band furthest above its
    /// allowed noise by one scalefactor step, refit the global gain to the budget, and keep the
    /// variant with the least total over-noise. p must already fit maxBits.
    /// </summary>
    public Params OuterLoop(in Params p, uint maxBits)
    {
        int iters = Math.Max(RustMath.F64ToI32(Tuning.Get().OuterIter), 0); // Rust: `as usize`
        var best = p;
        double bestOver = OverNoise(p, out int worst);
        var cur = p;
        for (int it = 0; it < iters; it++)
        {
            if (worst < 0) break;
            if (bestOver <= 0.0) break;
            cur.Sf[worst] += 1;
            var t = cur;
            t.Gg = 255;
            if (!Feasible(t, maxBits)) break;
            cur = SearchGg(cur, cur.Gg, 255, maxBits);
            double over = OverNoise(cur, out worst);
            if (over < bestOver)
            {
                bestOver = over;
                best = cur;
            }
        }
        return best;
    }

    /// <summary>Lower the global gain (sf fixed) to use up to target bits.</summary>
    public Params Fill(in Params p, uint target)
    {
        if (!Feasible(p, target)) return Fit(p, target);
        return SearchGg(p, Math.Max(p.Gg - 60, 0), p.Gg, target);
    }

    /// <summary>Final quantization and Huffman analysis. The quantizer must not be used afterwards.</summary>
    public Coded Finish(in Params p)
    {
        bool ok = QuantizeAll(p);
        if (!ok) throw new InvalidOperationException("Finish() called with overflowing parameters");
        var huff = Huffman.Analyze(_ix, _blockType, _sfbLong, ShortRegion0);
        var prm = p;
        int scalefacCompress, part2Bits;
        if (_layout.Lsf)
        {
            var (c, bits, preflag) = Quantize.LsfScalefactorCompress(p.Sf, _layout.Short);
            if (preflag)
            {
                // Same step sizes, signalled through pretab.
                Debug.Assert(!p.Preflag);
                for (int b = 11; b < 21; b++) prm.Sf[b] -= Layout.PretabTable[b];
                prm.Preflag = true;
            }
            scalefacCompress = c;
            part2Bits = bits;
        }
        else
        {
            (scalefacCompress, part2Bits) = Quantize.ScalefactorCompress(p.Sf, _layout.Short, s_noScfsi);
        }
        var coded = new Coded
        {
            BlockType = _blockType,
            Params = prm,
            Ix = _ix,
            Neg = _neg,
            Huff = huff,
            ScalefacCompress = scalefacCompress,
            Part2Bits = part2Bits,
        };
        _ix = new uint[576];
        return coded;
    }
}
