using System.Buffers.Binary;

namespace Mp3Encoder;

/// <summary>Decoded audio: one array per channel (all the same length), f32 scaled to ±32768 (int16 units).</summary>
public sealed class Audio
{
    public int SampleRate;
    public float[][] Channels = [];

    public int Length => Channels.Length > 0 ? Channels[0].Length : 0;
}

/// <summary>Error with a user-facing message (the CLI prints it after "mp3enc-cs: ").</summary>
public sealed class EncoderException(string message) : Exception(message)
{
    /// <summary>
    /// Text of an I/O error as Rust's std::io::Error prints it ("No such file or directory (os error 2)"),
    /// so CLI messages match mp3enc-rust's.
    /// </summary>
    public static string OsError(Exception e, string path) => e switch
    {
        FileNotFoundException or DirectoryNotFoundException => "No such file or directory (os error 2)",
        UnauthorizedAccessException when Directory.Exists(path) => "Is a directory (os error 21)",
        UnauthorizedAccessException => "Permission denied (os error 13)",
        _ => e.Message,
    };
}

/// <summary>WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE.</summary>
public static class Wav
{
    private enum SampleFormat { Int, Float }

    private readonly record struct Fmt(SampleFormat Format, int Channels, int SampleRate, int Bits, int BlockAlign);

    public static Audio ReadFile(string path)
    {
        byte[] data;
        try
        {
            data = File.ReadAllBytes(path);
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            throw new EncoderException($"cannot read {path}: {EncoderException.OsError(e, path)}");
        }
        return Parse(data);
    }

    private static Fmt ParseFmt(ReadOnlySpan<byte> c)
    {
        if (c.Length < 16) throw new EncoderException("fmt chunk too short");
        int tag = BinaryPrimitives.ReadUInt16LittleEndian(c);
        if (tag == 0xFFFE)
        {
            if (c.Length < 26) throw new EncoderException("WAVE_FORMAT_EXTENSIBLE fmt chunk too short");
            tag = BinaryPrimitives.ReadUInt16LittleEndian(c[24..]); // first two bytes of the SubFormat GUID
        }
        var format = tag switch
        {
            1 => SampleFormat.Int,
            3 => SampleFormat.Float,
            _ => throw new EncoderException($"unsupported WAV format tag 0x{tag:x}"),
        };
        var fmt = new Fmt(
            format,
            BinaryPrimitives.ReadUInt16LittleEndian(c[2..]),
            (int)BinaryPrimitives.ReadUInt32LittleEndian(c[4..]),
            BinaryPrimitives.ReadUInt16LittleEndian(c[14..]),
            BinaryPrimitives.ReadUInt16LittleEndian(c[12..]));
        if (fmt.Channels == 0 || fmt.Channels > 2)
            throw new EncoderException($"{fmt.Channels} channels not supported (1 or 2 only)");
        bool ok = format == SampleFormat.Int ? fmt.Bits is 8 or 16 or 24 or 32 : fmt.Bits is 32 or 64;
        if (!ok) throw new EncoderException($"unsupported sample size {fmt.Bits} bits");
        if (fmt.BlockAlign < fmt.Channels * fmt.Bits / 8) throw new EncoderException("invalid block align");
        return fmt;
    }

    public static Audio Parse(ReadOnlySpan<byte> data)
    {
        if (data.Length < 12 || !data[0..4].SequenceEqual("RIFF"u8) || !data[8..12].SequenceEqual("WAVE"u8))
            throw new EncoderException("not a RIFF/WAVE file");
        long pos = 12;
        Fmt? fmt = null;
        int bodyStart = -1, bodyLen = 0;
        while (pos + 8 <= data.Length)
        {
            var id = data.Slice((int)pos, 4);
            long size = BinaryPrimitives.ReadUInt32LittleEndian(data[((int)pos + 4)..]);
            long start = pos + 8;
            long end = Math.Min(start + size, data.Length);
            if (id.SequenceEqual("fmt "u8)) fmt = ParseFmt(data[(int)start..(int)end]);
            else if (id.SequenceEqual("data"u8)) { bodyStart = (int)start; bodyLen = (int)(end - start); }
            pos = start + size + (size & 1);
        }
        if (fmt is not Fmt f) throw new EncoderException("missing fmt chunk");
        if (bodyStart < 0) throw new EncoderException("missing data chunk");
        var body = data.Slice(bodyStart, bodyLen);

        int bytes = f.BlockAlign / f.Channels; // container size per sample
        int frames = body.Length / f.BlockAlign;
        var channels = new float[f.Channels][];
        for (int ch = 0; ch < f.Channels; ch++) channels[ch] = new float[frames];
        int shift = 64 - 8 * bytes;
        float div = bytes >= 2 ? (float)(1UL << (8 * bytes - 16)) : 1f;
        for (int fr = 0; fr < frames; fr++)
        {
            for (int ch = 0; ch < f.Channels; ch++)
            {
                var s = body.Slice(fr * f.BlockAlign + ch * bytes, bytes);
                float v;
                if (f.Format == SampleFormat.Float && f.Bits == 32)
                    v = BinaryPrimitives.ReadSingleLittleEndian(s) * 32768.0f;
                else if (f.Format == SampleFormat.Float)
                    v = (float)(BinaryPrimitives.ReadDoubleLittleEndian(s) * 32768.0);
                else if (f.Bits == 8)
                    v = (s[0] - 128.0f) * 256.0f;
                else
                {
                    // Signed little-endian integer, left-justified in its container.
                    long acc = 0;
                    for (int i = 0; i < bytes; i++) acc |= (long)s[i] << (8 * i);
                    long val = (acc << shift) >> shift;
                    v = (float)val / div;
                }
                channels[ch][fr] = v;
            }
        }
        return new Audio { SampleRate = f.SampleRate, Channels = channels };
    }
}
