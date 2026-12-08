namespace Mp3Encoder;

/// <summary>Attack detection and block-type decision (DESIGN §3).</summary>
public static class BlockSwitch
{
    /// <summary>(tune) minimum high-passed segment energy (int16 units²) for an attack.</summary>
    public const double AttackFloor = 192.0 * 40.0 * 40.0;

    /// <summary>
    /// attack[g] for granules 0..n, OR-ed over channels. PCM is in int16 units.
    /// Segment s covers PCM [192s − 608, 192s − 416); granule g checks s = 3g..3g+3
    /// (four segments, overlapping the next granule's region by one).
    /// </summary>
    public static bool[] DetectAttacks(double[][] channels, int n)
    {
        int nseg = 3 * n + 4;
        var attack = new bool[n];
        double ratio = Tuning.Get().AttackRatio;
        foreach (var x in channels)
        {
            long len = x.Length;
            double At(long i) => i >= 0 && i < len ? x[i] : 0.0;
            // e[s + 2] = energy of segment s (segments −2, −1 are silent).
            var e = new double[nseg + 2];
            for (int s = 0; s < nseg; s++)
            {
                long start = 192L * s - 608;
                if (start >= len + 2) break;
                double sum = 0.0;
                long end = Math.Min(start + 192, len + 2);
                for (long i = Math.Max(start, 0); i < end; i++)
                {
                    double h = At(i) - 2.0 * At(i - 1) + At(i - 2);
                    sum += h * h;
                }
                e[s + 2] = sum;
            }
            for (int g = 0; g < n; g++)
            {
                for (int k = 0; k < 4; k++)
                {
                    int s = 3 * g + k + 2;
                    double ek = e[s];
                    if (ek > AttackFloor && ek > ratio * RustMath.FMax(e[s - 1], e[s - 2]))
                        attack[g] = true;
                }
            }
        }
        return attack;
    }

    /// <summary>Block types for granules 0..n from attack flags (needs attack.Length ≥ n + 1).</summary>
    public static byte[] BlockTypes(bool[] attack, int n)
    {
        var types = new byte[n];
        byte prev = 0;
        for (int g = 0; g < n; g++)
        {
            bool next = g + 1 < attack.Length && attack[g + 1];
            byte t;
            if (attack[g]) t = 2;
            else if (next) t = prev == 2 ? (byte)2 : (byte)1;
            else if (prev == 2) t = 3;
            else t = 0;
            types[g] = t;
            prev = t;
        }
        return types;
    }
}
