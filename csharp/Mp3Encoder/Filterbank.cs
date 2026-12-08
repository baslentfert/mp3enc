namespace Mp3Encoder;

/// <summary>
/// Polyphase analysis filterbank (ISO 11172-3 §C.1.3). Per-channel state: 512-sample FIFO,
/// newest sample at index 0. Subband samples of one granule: 18 time slots × 32 subbands,
/// stored flat as sb[slot·32 + k].
/// </summary>
public sealed class Analysis
{
    /// <summary>Analysis window C[i].</summary>
    private static readonly double[] C = BuildC();
    /// <summary>Matrixing cos((2k+1)(i−16)π/64), [k·64 + i].</summary>
    private static readonly double[] M = BuildM();

    private static double[] BuildC()
    {
        var c = new double[512];
        for (int i = 0; i < 512; i++) c[i] = Tables.EnwindowInt[i] / (double)(1u << 21);
        return c;
    }

    private static double[] BuildM()
    {
        var m = new double[32 * 64];
        for (int k = 0; k < 32; k++)
            for (int i = 0; i < 64; i++)
                m[k * 64 + i] = Math.Cos((2 * k + 1) * (i - 16.0) * Math.PI / 64.0);
        return m;
    }

    private readonly double[] _x = new double[512];

    /// <summary>
    /// Filter 576 new PCM samples (full scale = 1.0) into 18×32 subband samples.
    /// Odd slots of odd subbands are negated (frequency inversion, undone by the decoder).
    /// </summary>
    public void Granule(ReadOnlySpan<double> pcm, Span<double> output)
    {
        var x = _x;
        var c = C;
        var m = M;
        Span<double> y = stackalloc double[64];
        for (int slot = 0; slot < 18; slot++)
        {
            Array.Copy(x, 0, x, 32, 480);
            for (int i = 0; i < 32; i++) x[31 - i] = pcm[32 * slot + i];
            for (int i = 0; i < 64; i++)
            {
                double s = 0.0;
                for (int j = 0; j < 8; j++) s += c[i + 64 * j] * x[i + 64 * j];
                y[i] = s;
            }
            var row = output.Slice(slot * 32, 32);
            for (int k = 0; k < 32; k++)
            {
                double s = 0.0;
                int mk = k * 64;
                for (int i = 0; i < 64; i++) s += m[mk + i] * y[i];
                row[k] = (slot % 2 == 1 && k % 2 == 1) ? -s : s;
            }
        }
    }
}
