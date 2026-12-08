namespace Mp3Encoder;

/// <summary>MDCT (long / start / short / stop windows), alias reduction and MDCT-domain lowpass.</summary>
public sealed class Mdct
{
    private static readonly double[] AliasC = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];

    /// <summary>cos(π/72·(2n+19)(2k+1)) / 9, [k·36 + n].</summary>
    private readonly double[] _cosLong = new double[18 * 36];
    /// <summary>cos(π/24·(2n+7)(2k+1)) / 3, [k·12 + n].</summary>
    private readonly double[] _cosShort = new double[6 * 12];
    /// <summary>Long windows indexed by block type (index 2 unused), [type·36 + n].</summary>
    private readonly double[] _win = new double[4 * 36];
    private readonly double[] _winShort = new double[12];
    private readonly double[] _cs = new double[8];
    private readonly double[] _ca = new double[8];
    private readonly double[] _lpLong = new double[576];
    private readonly double[] _lpShort = new double[192];
    private readonly int[] _sfbShort;

    /// <summary>Cosine-tapered lowpass gain for a line at frequency f.</summary>
    private static double LowpassGain(double f, double cutoff)
    {
        double t0 = 0.94 * cutoff;
        if (f >= cutoff) return 0.0;
        if (f >= t0) return 0.5 * (1.0 + Math.Cos(Math.PI * (f - t0) / (cutoff - t0)));
        return 1.0;
    }

    private static double LongW(int n) => Math.Sin(Math.PI / 36.0 * (n + 0.5));
    private static double ShortW(int n) => Math.Sin(Math.PI / 12.0 * (n + 0.5));

    public Mdct(int fs, double cutoff, int[] sfbShort)
    {
        for (int k = 0; k < 18; k++)
            for (int n = 0; n < 36; n++)
                _cosLong[k * 36 + n] = Math.Cos(Math.PI / 72.0 * (2 * n + 19) * (2 * k + 1)) / 9.0;
        for (int k = 0; k < 6; k++)
            for (int n = 0; n < 12; n++)
                _cosShort[k * 12 + n] = Math.Cos(Math.PI / 24.0 * (2 * n + 7) * (2 * k + 1)) / 3.0;
        for (int n = 0; n < 36; n++)
        {
            _win[n] = LongW(n);
            _win[36 + n] = n <= 17 ? LongW(n) : n <= 23 ? 1.0 : n <= 29 ? ShortW(n - 18) : 0.0;
            _win[3 * 36 + n] = n <= 5 ? 0.0 : n <= 11 ? ShortW(n - 6) : n <= 17 ? 1.0 : LongW(n);
        }
        for (int n = 0; n < 12; n++) _winShort[n] = ShortW(n);
        for (int i = 0; i < 8; i++)
        {
            double d = Math.Sqrt(1.0 + AliasC[i] * AliasC[i]);
            _cs[i] = 1.0 / d;
            _ca[i] = AliasC[i] / d;
        }
        double half = fs / 2.0;
        for (int i = 0; i < 576; i++) _lpLong[i] = LowpassGain((i + 0.5) * half / 576.0, cutoff);
        for (int j = 0; j < 192; j++) _lpShort[j] = LowpassGain((j + 0.5) * half / 192.0, cutoff);
        _sfbShort = sfbShort;
    }

    /// <summary>
    /// Transform one granule of one channel. prev/cur are the subband samples (sb[slot·32 + k]) of
    /// granules g−1 and g. Output xr is in bitstream order (short blocks reordered).
    /// </summary>
    public void Transform(ReadOnlySpan<double> prev, ReadOnlySpan<double> cur, int blockType, Span<double> xr)
    {
        Span<double> z = stackalloc double[36];
        if (blockType == 2)
        {
            Span<double> xs = stackalloc double[3 * 192];
            Span<double> y = stackalloc double[12];
            for (int sb = 0; sb < 32; sb++)
            {
                for (int n = 0; n < 18; n++)
                {
                    z[n] = prev[n * 32 + sb];
                    z[n + 18] = cur[n * 32 + sb];
                }
                for (int w = 0; w < 3; w++)
                {
                    for (int n = 0; n < 12; n++) y[n] = z[6 + 6 * w + n] * _winShort[n];
                    for (int k = 0; k < 6; k++)
                    {
                        double s = -0.0;
                        int ck = k * 12;
                        for (int n = 0; n < 12; n++) s += _cosShort[ck + n] * y[n];
                        xs[w * 192 + 6 * sb + k] = s * _lpShort[6 * sb + k];
                    }
                }
            }
            // Reorder into bitstream order: band s, window w, frequency.
            for (int s = 0; s < 13; s++)
            {
                int b0 = _sfbShort[s], b1 = _sfbShort[s + 1], width = b1 - b0;
                for (int w = 0; w < 3; w++)
                {
                    int dst = 3 * b0 + w * width;
                    xs.Slice(w * 192 + b0, width).CopyTo(xr.Slice(dst, width));
                }
            }
        }
        else
        {
            int wo = blockType * 36;
            for (int sb = 0; sb < 32; sb++)
            {
                for (int n = 0; n < 18; n++)
                {
                    z[n] = prev[n * 32 + sb] * _win[wo + n];
                    z[n + 18] = cur[n * 32 + sb] * _win[wo + n + 18];
                }
                for (int k = 0; k < 18; k++)
                {
                    double s = -0.0;
                    int ck = k * 36;
                    for (int n = 0; n < 36; n++) s += _cosLong[ck + n] * z[n];
                    xr[18 * sb + k] = s;
                }
            }
            // Alias reduction butterflies between adjacent subbands.
            for (int sb = 1; sb < 32; sb++)
            {
                for (int i = 0; i < 8; i++)
                {
                    int iu = 18 * sb - 1 - i, id = 18 * sb + i;
                    double u = xr[iu], d = xr[id];
                    xr[iu] = u * _cs[i] + d * _ca[i];
                    xr[id] = d * _cs[i] - u * _ca[i];
                }
            }
            for (int i = 0; i < 576; i++) xr[i] *= _lpLong[i];
        }
    }
}
