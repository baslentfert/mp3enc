using System.Buffers.Binary;

namespace Mp3Encoder;

public sealed class TagInfo
{
    public bool Vbr;
    /// <summary>Audio frames (excluding the tag frame).</summary>
    public uint Frames;
    /// <summary>Whole stream size in bytes.</summary>
    public uint Bytes;
    public byte[] Toc = new byte[100];
    public uint Quality;
    public double LowpassHz;
    /// <summary>CBR kbps, or minimum bitrate for VBR.</summary>
    public uint Bitrate;
    public uint EncDelay;
    public uint Padding;
    public int SampleRate;
    public ushort MusicCrc;
}

/// <summary>Xing/Info frame with LAME extension (gapless delay/padding, CRCs), DESIGN §9.</summary>
public static class Xing
{
    /// <summary>Size of tag data written after the side info: "Xing" … quality (120) + LAME ext (36).</summary>
    public const int TagBytes = 120 + 36;

    private static readonly ushort[] CrcTable = BuildCrcTable();

    private static ushort[] BuildCrcTable()
    {
        var t = new ushort[256];
        for (int i = 0; i < 256; i++)
        {
            ushort c = (ushort)i;
            for (int k = 0; k < 8; k++)
                c = (c & 1) != 0 ? (ushort)((c >> 1) ^ 0xA001) : (ushort)(c >> 1);
            t[i] = c;
        }
        return t;
    }

    /// <summary>CRC-16/ARC (reflected poly 0xA001, init 0).</summary>
    public static ushort Crc16Arc(ReadOnlySpan<byte> data) => Crc16Arc(data, 0);

    /// <summary>CRC-16/ARC continued from <paramref name="crc"/> (the CRC of the bytes before <paramref name="data"/>).</summary>
    public static ushort Crc16Arc(ReadOnlySpan<byte> data, ushort crc)
    {
        var t = CrcTable;
        foreach (byte b in data) crc = (ushort)((crc >> 8) ^ t[(crc ^ b) & 0xFF]);
        return crc;
    }

    /// <summary>TOC from audio frame offsets (from file start) and total size.</summary>
    public static byte[] Toc(IReadOnlyList<long> frameOffsets, long total)
    {
        var t = new byte[100];
        int n = frameOffsets.Count;
        if (n == 0) return t;
        for (int i = 0; i < 100; i++)
        {
            long off = frameOffsets[Math.Min(i * n / 100, n - 1)];
            t[i] = (byte)Math.Min(256 * off / total, 255);
        }
        return t;
    }

    /// <summary>Fill the tag into frame (which already holds the 4-byte header and zero side info).</summary>
    public static void WriteTag(Span<byte> frame, int sideBytes, TagInfo info)
    {
        int p = 4 + sideBytes;
        void Put(Span<byte> f, ReadOnlySpan<byte> bytes)
        {
            bytes.CopyTo(f[p..]);
            p += bytes.Length;
        }
        Span<byte> u32 = stackalloc byte[4];
        void PutU32(Span<byte> f, Span<byte> tmp, uint v)
        {
            BinaryPrimitives.WriteUInt32BigEndian(tmp, v);
            Put(f, tmp);
        }
        Put(frame, info.Vbr ? "Xing"u8 : "Info"u8);
        PutU32(frame, u32, 0x0F);
        PutU32(frame, u32, info.Frames);
        PutU32(frame, u32, info.Bytes);
        Put(frame, info.Toc);
        PutU32(frame, u32, info.Quality);
        // LAME extension.
        Put(frame, "LAMEC#   "u8);
        Put(frame, [(byte)(info.Vbr ? 4 : 1)]);
        Put(frame, [RustMath.F64ToU8(RustMath.FMin(RustMath.Round(info.LowpassHz / 100.0), 255.0))]);
        Put(frame, new byte[8]); // replay gain
        Put(frame, [0]); // flags / ATH
        Put(frame, [(byte)Math.Min(info.Bitrate, 255u)]);
        uint d = ((info.EncDelay & 0xFFF) << 12) | (info.Padding & 0xFFF);
        Put(frame, [(byte)(d >> 16), (byte)(d >> 8), (byte)d]);
        int srBits = info.SampleRate <= 32000 ? 0 : info.SampleRate == 44100 ? 1 : 2;
        Put(frame, [(byte)(srBits << 6)]);
        Put(frame, [0]); // mp3 gain
        Put(frame, [0, 0]); // preset / surround
        PutU32(frame, u32, info.Bytes);
        Put(frame, [(byte)(info.MusicCrc >> 8), (byte)info.MusicCrc]);
        int crcPos = 4 + sideBytes + TagBytes - 2;
        ushort crc = Crc16Arc(frame[..crcPos]);
        frame[crcPos] = (byte)(crc >> 8);
        frame[crcPos + 1] = (byte)crc;
    }
}
