namespace Mp3Encoder;

/// <summary>
/// Bit-reservoir stream writer (DESIGN §8): each frame's main data first fills the free bytes
/// left in earlier frames' main-data slots. Bytes stay buffered until <see cref="Take"/> hands
/// them out; offsets are absolute (counted from the start of the stream).
/// </summary>
public sealed class StreamWriter
{
    /// <summary>Maximum main_data_begin (9 bits, MPEG-1).</summary>
    public const int ResvMax = 511;
    /// <summary>Maximum main_data_begin in MPEG-2 LSF (8 bits).</summary>
    public const int ResvMaxLsf = 255;

    /// <summary>Bytes not yet taken: _out[0.._len) holds stream offsets _base.._base+_len.</summary>
    private byte[] _out;
    private int _len;
    private long _base;
    /// <summary>Free main-data byte positions (absolute), oldest first.</summary>
    private readonly Queue<long> _free = new();
    /// <summary>Start offset of every audio frame in the stream.</summary>
    public readonly List<long> FrameOffsets = new();
    /// <summary>Reservoir cap (largest main_data_begin).</summary>
    private readonly int _max;

    /// <summary>Start a stream with <paramref name="prefix"/> zero bytes reserved (e.g. for the Xing/Info frame).</summary>
    public StreamWriter(int prefix, int max = ResvMax)
    {
        _out = new byte[Math.Max(prefix, 4096)];
        _len = prefix;
        _max = max;
    }

    /// <summary>Start a stream with the given prefix bytes (e.g. an empty frame to be replaced by the tag).</summary>
    public StreamWriter(ReadOnlySpan<byte> prefix, int max = ResvMax)
        : this(prefix.Length, max) => prefix.CopyTo(_out);

    /// <summary>Reservoir bytes available to the next frame (= its main_data_begin).</summary>
    public int Available => _free.Count;

    /// <summary>Total stream length so far (taken or not).</summary>
    public long Length => _base + _len;

    /// <summary>Bytes not yet taken.</summary>
    public byte[] ToArray() => _out.AsSpan(0, _len).ToArray();

    private void Grow(int need)
    {
        if (need <= _out.Length) return;
        int n = _out.Length;
        while (n < need) n *= 2;
        Array.Resize(ref _out, n);
    }

    /// <summary>Append a frame: head = header + side info, then a main-data slot of slot bytes.</summary>
    public void PushFrame(ReadOnlySpan<byte> head, ReadOnlySpan<byte> main, int slot)
    {
        if (main.Length > _free.Count + slot)
            throw new InvalidOperationException($"main data {main.Length} exceeds reservoir {_free.Count} + slot {slot}");
        FrameOffsets.Add(Length);
        Grow(_len + head.Length + slot);
        head.CopyTo(_out.AsSpan(_len));
        _len += head.Length;
        long slotStart = Length;
        _out.AsSpan(_len, slot).Clear();
        _len += slot;

        int inResv = Math.Min(main.Length, _free.Count);
        for (int i = 0; i < inResv; i++) _out[(int)(_free.Dequeue() - _base)] = main[i];
        var rest = main[inResv..];
        rest.CopyTo(_out.AsSpan((int)(slotStart - _base)));
        for (long p = slotStart + rest.Length; p < slotStart + slot; p++) _free.Enqueue(p);
        while (_free.Count > _max) _free.Dequeue(); // stays zero (ancillary data)
    }

    /// <summary>
    /// Removes and returns the bytes that are final: everything before the oldest reservoir byte a
    /// later frame may still fill (<paramref name="all"/>: everything, at the end of the stream).
    /// </summary>
    public byte[] Take(bool all)
    {
        int end = all || _free.Count == 0 ? _len : (int)(_free.Peek() - _base);
        var done = _out.AsSpan(0, end).ToArray();
        Array.Copy(_out, end, _out, 0, _len - end);
        _len -= end;
        _base += end;
        return done;
    }
}
