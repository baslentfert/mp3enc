/// MSB-first bit writer.
public struct BitWriter {
    public private(set) var bytes: [UInt8] = []
    private var acc: UInt64 = 0
    private var pending = 0

    public init(capacity: Int = 0) {
        bytes.reserveCapacity(capacity)
    }

    public var bitCount: Int { bytes.count * 8 + pending }

    /// Writes the low `count` bits of `value` (count ≤ 32).
    public mutating func write(_ value: Int, _ count: Int) {
        guard count > 0 else { return }
        acc = (acc << UInt64(count)) | (UInt64(truncatingIfNeeded: value) & ((1 << UInt64(count)) - 1))
        pending += count
        while pending >= 8 {
            pending -= 8
            bytes.append(UInt8(truncatingIfNeeded: acc >> UInt64(pending)))
        }
        acc &= (1 << UInt64(pending)) - 1
    }

    public mutating func padToByte() {
        if pending > 0 { write(0, 8 - pending) }
    }
}

/// CRC-16/ARC (reflected polynomial 0xA001, init 0), as used by the LAME tag.
public enum CRC16 {
    private static let table: [UInt16] = (0..<256).map { n -> UInt16 in
        var c = UInt16(n)
        for _ in 0..<8 { c = (c & 1) != 0 ? (c >> 1) ^ 0xA001 : c >> 1 }
        return c
    }

    public static func update(_ crc: UInt16, _ bytes: ArraySlice<UInt8>) -> UInt16 {
        var c = crc
        for b in bytes { c = (c >> 8) ^ table[Int((c ^ UInt16(b)) & 0xFF)] }
        return c
    }
}
