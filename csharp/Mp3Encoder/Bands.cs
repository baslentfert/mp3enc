namespace Mp3Encoder;

/// <summary>
/// One scalefactor band of a layout. Long blocks: 22 bands (sfb 0..20 plus the tail band 21
/// without a scalefactor). Short blocks: 13 bands × 3 windows, indexed 3·s + w, each a
/// contiguous range of the spectrum in bitstream order (band s, window w).
/// </summary>
public readonly struct Band
{
    /// <summary>Line range in xr (bitstream order).</summary>
    public readonly int Start, End;
    /// <summary>Scalefactor slot (long: sfb, short: 3·sfb + window); −1 for the tail band.</summary>
    public readonly int Sf;
    public readonly int SfMax;
    public readonly int Pretab;
    public readonly int Window;
    /// <summary>sfb index (long 0..21, short 0..12).</summary>
    public readonly int Part;
    /// <summary>Line range within one window's spectrum (for frequencies).</summary>
    public readonly int Lo, Hi;

    public Band(int start, int end, int sf, int sfMax, int pretab, int window, int part, int lo, int hi)
    {
        Start = start; End = end; Sf = sf; SfMax = sfMax; Pretab = pretab;
        Window = window; Part = part; Lo = lo; Hi = hi;
    }

    public bool HasSf => Sf >= 0;
    public int Width => End - Start;
}

public sealed class Layout
{
    public static readonly int[] PretabTable = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2];

    public bool Short;
    /// <summary>MPEG-2 LSF sample rate (scalefactors coded with the 9-bit scalefac_compress).</summary>
    public bool Lsf;
    public Band[] Bands = [];
    /// <summary>Frequency spacing of the lines in Hz.</summary>
    public double LineHz;
    /// <summary>Number of distinct sfb parts (22 long, 13 short).</summary>
    public int Parts;

    /// <summary>
    /// Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
    /// (22.05 / 24 / 16 kHz), 6..8 MPEG-2.5 (11.025 / 12 / 8 kHz); −1 if unsupported.
    /// </summary>
    public static int SampleRateIndex(int fs) => fs switch
    {
        44100 => 0,
        48000 => 1,
        32000 => 2,
        22050 => 3,
        24000 => 4,
        16000 => 5,
        11025 => 6,
        12000 => 7,
        8000 => 8,
        _ => -1,
    };

    public static Layout Long(int sr, int fs)
    {
        var t = Tables.SfbLong[sr];
        var bands = new Band[22];
        for (int b = 0; b < 22; b++)
            bands[b] = new Band(t[b], t[b + 1], b < 21 ? b : -1, b < 11 ? 15 : 7, b < 21 ? PretabTable[b] : 0, 0, b, t[b], t[b + 1]);
        return new Layout { Short = false, Lsf = sr >= 3, Bands = bands, LineHz = fs / 2.0 / 576.0, Parts = 22 };
    }

    public static Layout ShortLayout(int sr, int fs)
    {
        var t = Tables.SfbShort[sr];
        var bands = new Band[39];
        int n = 0;
        for (int s = 0; s < 13; s++)
        {
            int b0 = t[s], b1 = t[s + 1], width = b1 - b0;
            for (int w = 0; w < 3; w++)
            {
                int start = 3 * b0 + w * width;
                bands[n++] = new Band(start, start + width, s < 12 ? 3 * s + w : -1, s < 6 ? 15 : 7, 0, w, s, b0, b1);
            }
        }
        return new Layout { Short = true, Lsf = sr >= 3, Bands = bands, LineHz = fs / 2.0 / 192.0, Parts = 13 };
    }
}

/// <summary>Both layouts for one sample rate.</summary>
public sealed class Layouts
{
    public readonly Layout Long;
    public readonly Layout Short;
    public readonly int[] SfbLong;
    public readonly int[] SfbShort;

    public Layouts(int sr, int fs)
    {
        Long = Layout.Long(sr, fs);
        Short = Layout.ShortLayout(sr, fs);
        SfbLong = Tables.SfbLong[sr];
        SfbShort = Tables.SfbShort[sr];
    }

    public Layout ForBlock(int blockType) => blockType == 2 ? Short : Long;
}
