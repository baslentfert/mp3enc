/// Xing/Info header with LAME-format extension written into the first (empty) frame (DESIGN.md §9).
enum XingTag {
    /// `out` is the empty tag frame; `total` the stream length in bytes, `musicCRC` the CRC of
    /// everything after the tag frame.
    static func patch(_ out: inout [UInt8], frameOffsets: [Int], total: Int, musicCRC: UInt16, sideBytes: Int,
                      sampleRate: Int, vbrQuality: Int?, cbrKbps: Int, lowpass: Double, startPad: Int, endPad: Int) {
        var o = 4 + sideBytes
        func put32(_ v: Int) {
            for s in stride(from: 24, through: 0, by: -8) { out[o] = UInt8(truncatingIfNeeded: v >> s); o += 1 }
        }
        func putBytes(_ b: [UInt8]) { for x in b { out[o] = x; o += 1 } }

        let frames = frameOffsets.count
        putBytes(Array((vbrQuality != nil ? "Xing" : "Info").utf8))
        put32(0x0F)
        put32(frames)
        put32(total)
        for i in 0..<100 {
            let idx = min(frames - 1, i * frames / 100)
            let offset = frames > 0 ? frameOffsets[idx] : 0
            out[o] = UInt8(min(255, offset * 256 / total)); o += 1
        }
        put32(vbrQuality.map { $0 * 10 } ?? 0)

        // LAME extension (36 bytes).
        putBytes(Array("LAMESwift".utf8))
        putBytes([vbrQuality != nil ? 0x04 : 0x01])
        putBytes([UInt8(min(255, Int(lowpass / 100)))])
        putBytes([UInt8](repeating: 0, count: 8))  // replay gain
        putBytes([0])                              // flags / ATH type
        putBytes([UInt8(vbrQuality != nil ? 32 : min(255, cbrKbps))])
        let sp = min(max(startPad, 0), 4095), ep = min(max(endPad, 0), 4095)
        putBytes([UInt8(sp >> 4), UInt8((sp & 0xF) << 4 | ep >> 8), UInt8(ep & 0xFF)])
        let srBits: UInt8 = sampleRate <= 32000 ? 0 : (sampleRate == 44100 ? 1 : 2)
        putBytes([srBits << 6])
        putBytes([0, 0, 0])                        // mp3 gain, preset/surround
        put32(total)
        putBytes([UInt8(musicCRC >> 8), UInt8(musicCRC & 0xFF)])
        let tagCRC = CRC16.update(0, out[0..<o])
        putBytes([UInt8(tagCRC >> 8), UInt8(tagCRC & 0xFF)])
    }
}
