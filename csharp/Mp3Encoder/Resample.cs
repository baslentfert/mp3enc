namespace Mp3Encoder;

/// <summary>
/// Sample-rate conversion for low bitrates (DESIGN §0). Polyphase windowed-sinc (Kaiser) with a
/// centred kernel: no net delay, so gapless timing is preserved.
/// </summary>
public static class Resampler
{
    /// <summary>Taps on each side of the centre (input samples).</summary>
    private const int Half = 32;
    private const double KaiserBeta = 8.0;

    private static uint Gcd(uint a, uint b) => b == 0 ? a : Gcd(b, a % b);

    /// <summary>Modified Bessel function of the first kind, order 0 (series).</summary>
    internal static double BesselI0(double x)
    {
        double sum = 1.0, term = 1.0, k = 1.0;
        while (term > 1e-12 * sum)
        {
            double r = x / (2.0 * k);
            term *= r * r;
            sum += term;
            k += 1.0;
        }
        return sum;
    }

    /// <summary>Resamples one channel from <paramref name="from"/> Hz to <paramref name="to"/> Hz (to &lt; from), lowpass at cutoff Hz.</summary>
    public static double[] Resample(ReadOnlySpan<double> x, int from, int to, double cutoff)
    {
        uint g = Gcd((uint)from, (uint)to);
        int up = (int)((uint)to / g), down = (int)((uint)from / g);
        double fc = cutoff / from; // normalized to the input rate
        double norm = BesselI0(KaiserBeta);
        // Kernel per phase p (fraction p/up of an input sample), taps k = −Half+1 ..= Half.
        var kernels = new double[up][];
        for (int p = 0; p < up; p++)
        {
            double frac = (double)p / up;
            var taps = new double[2 * Half];
            for (int j = 0; j < 2 * Half; j++)
            {
                double d = j - (Half - 1.0) - frac; // distance to the output instant
                double sinc = Math.Abs(d) < 1e-12 ? 1.0 : Math.Sin(2.0 * Math.PI * fc * d) / (Math.PI * d);
                if (Math.Abs(d) < 1e-12) sinc = 2.0 * fc;
                double r = d / Half;
                double w = Math.Abs(r) >= 1.0 ? 0.0 : BesselI0(KaiserBeta * Math.Sqrt(1.0 - r * r)) / norm;
                taps[j] = sinc * w;
            }
            // Unity DC gain per phase.
            double s = -0.0;
            for (int j = 0; j < taps.Length; j++) s += taps[j];
            for (int j = 0; j < taps.Length; j++) taps[j] /= s;
            kernels[p] = taps;
        }
        long nOut = ((long)x.Length * up + down - 1) / down;
        var y = new double[nOut];
        for (long m = 0; m < nOut; m++)
        {
            long pos = m * down; // in units of 1/up input samples
            long i0 = pos / up;
            var k = kernels[(int)(pos % up)];
            double acc = 0.0;
            long baseIdx = i0 - (Half - 1);
            // Taps whose input index lies in [0, len), in order (the others add nothing in Rust).
            int j0 = (int)Math.Max(0, -baseIdx);
            int j1 = (int)Math.Min(k.Length, x.Length - baseIdx);
            for (int j = j0; j < j1; j++) acc += x[(int)(baseIdx + j)] * k[j];
            y[m] = acc;
        }
        return y;
    }
}
