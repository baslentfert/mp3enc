namespace Mp3Encoder;

/// <summary>
/// Bit-reservoir stream writer (DESIGN §8): the whole stream is kept in memory and each
/// frame's main data first fills the free bytes left in earlier frames' main-data slots.
/// </summary>
public sealed class StreamWriter
{
    /// <summary>Maximum main_data_begin (9 bits, MPEG-1).</summary>
    public const int ResvMax = 511;
    /// <summary>Maximum main_data_begin in MPEG-2 LSF (8 bits).</summary>
    public const int ResvMaxLsf = 255;

    private byte[] _out;
    private int _len;
    /// <summary>Free main-data byte positions in the output, oldest first (ring buffer).</summary>
    private readonly Queue<int> _free = new();
    /// <summary>Start offset of every audio frame in the output.</summary>
    public readonly List<int> FrameOffsets = new();
    /// <summary>Reservoir cap (largest main_data_begin).</summary>
    private readonly int _max;

    /// <summary>Start a stream with <paramref name="prefix"/> bytes reserved (e.g. for the Xing/Info frame).</summary>
    public StreamWriter(int prefix, int max = ResvMax)
    {
        _out = new byte[Math.Max(prefix, 4096)];
        _len = prefix;
        _max = max;
    }

    /// <summary>Reservoir bytes available to the next frame (= its main_data_begin).</summary>
    public int Available => _free.Count;

    public int Length => _len;

    public Span<byte> Output => _out.AsSpan(0, _len);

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
        FrameOffsets.Add(_len);
        Grow(_len + head.Length + slot);
        head.CopyTo(_out.AsSpan(_len));
        _len += head.Length;
        int slotStart = _len;
        _out.AsSpan(slotStart, slot).Clear();
        _len += slot;

        int inResv = Math.Min(main.Length, _free.Count);
        for (int i = 0; i < inResv; i++) _out[_free.Dequeue()] = main[i];
        var rest = main[inResv..];
        rest.CopyTo(_out.AsSpan(slotStart));
        for (int p = slotStart + rest.Length; p < slotStart + slot; p++) _free.Enqueue(p);
        while (_free.Count > _max) _free.Dequeue(); // stays zero (ancillary data)
    }
}
