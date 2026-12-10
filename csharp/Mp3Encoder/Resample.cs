namespace Mp3Encoder;

/// <summary>
/// Sample-rate conversion for low bitrates (DESIGN §0). Polyphase windowed-sinc (Kaiser) with a
/// centred kernel: no net delay, so gapless timing is preserved.
/// Streaming: <see cref="Process"/> returns every output sample whose kernel lies inside the input
/// seen so far, <see cref="Finish"/> the rest (input beyond the end counts as zero); the result is
/// bit-identical to <see cref="Resample"/> on the whole signal.
/// </summary>
public sealed class Resampler
{
    /// <summary>Taps on each side of the centre (input samples).</summary>
    private const int Half = 32;
    private const double KaiserBeta = 8.0;

    private readonly int _up, _down;
    private readonly double[][] _kernels;
    /// <summary>Input still needed: _input[0.._len) holds absolute samples _inBase.._inBase+_len.</summary>
    private double[] _input = new double[1024];
    private int _len;
    private long _inBase;
    /// <summary>Next output sample.</summary>
    private long _next;
    private bool _finished;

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

    /// <summary>From <paramref name="from"/> Hz to <paramref name="to"/> Hz (to &lt; from), lowpass at cutoff Hz.</summary>
    public Resampler(int from, int to, double cutoff)
    {
        uint g = Gcd((uint)from, (uint)to);
        _up = (int)((uint)to / g);
        _down = (int)((uint)from / g);
        int up = _up;
        double fc = cutoff / from; // normalized to the input rate
        double norm = BesselI0(KaiserBeta);
        // Kernel per phase p (fraction p/up of an input sample), taps k = −Half+1 ..= Half.
        _kernels = new double[up][];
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
            _kernels[p] = taps;
        }
    }

    private long InCount => _inBase + _len;

    /// <summary>Adds input and returns the output samples that are now complete (possibly none).</summary>
    public double[] Process(ReadOnlySpan<double> x)
    {
        if (_finished) throw new InvalidOperationException("Process after Finish");
        if (_len + x.Length > _input.Length)
            Array.Resize(ref _input, Math.Max(_len + x.Length, 2 * _input.Length));
        x.CopyTo(_input.AsSpan(_len));
        _len += x.Length;
        // Output m is complete once its last tap ⌊m·down/up⌋ + Half is inside the input.
        long k = InCount - 1 - Half;
        return Produce(k < 0 ? 0 : ((k + 1) * _up - 1) / _down + 1);
    }

    /// <summary>Returns the remaining output samples (input beyond the end counts as zero).</summary>
    public double[] Finish()
    {
        if (_finished) throw new InvalidOperationException("Finish called twice");
        _finished = true;
        return Produce((InCount * _up + _down - 1) / _down);
    }

    private double[] Produce(long end)
    {
        if (end <= _next) return [];
        var y = new double[end - _next];
        long count = InCount;
        var input = _input;
        for (long m = _next; m < end; m++)
        {
            long pos = m * _down; // in units of 1/up input samples
            long i0 = pos / _up;
            var k = _kernels[(int)(pos % _up)];
            double acc = 0.0;
            long baseIdx = i0 - (Half - 1);
            // Taps whose input index lies in [0, len), in order (the others add nothing in Rust).
            int j0 = (int)Math.Max(0, -baseIdx);
            int j1 = (int)Math.Min(k.Length, count - baseIdx);
            int off = (int)(baseIdx - _inBase);
            for (int j = j0; j < j1; j++) acc += input[off + j] * k[j];
            y[m - _next] = acc;
        }
        _next = end;
        // Drop input no later output reaches.
        long keep = _next * _down / _up - (Half - 1);
        if (keep - _inBase > 16384)
        {
            int drop = (int)Math.Min(keep - _inBase, _len);
            Array.Copy(_input, drop, _input, 0, _len - drop);
            _len -= drop;
            _inBase += drop;
        }
        return y;
    }

    /// <summary>Resamples one channel from <paramref name="from"/> Hz to <paramref name="to"/> Hz (to &lt; from), lowpass at cutoff Hz.</summary>
    public static double[] Resample(ReadOnlySpan<double> x, int from, int to, double cutoff)
    {
        var r = new Resampler(from, to, cutoff);
        var a = r.Process(x);
        var b = r.Finish();
        if (b.Length == 0) return a;
        var y = new double[a.Length + b.Length];
        a.CopyTo(y, 0);
        b.CopyTo(y, a.Length);
        return y;
    }
}
