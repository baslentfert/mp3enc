import Foundation

/// Decoded PCM, one array per channel, scaled to int16 units (±32768).
public struct PCMAudio {
    public var sampleRate: Int
    public var channels: [[Float]]

    public init(sampleRate: Int, channels: [[Float]]) {
        self.sampleRate = sampleRate
        self.channels = channels
    }

    public var frameCount: Int { channels.first?.count ?? 0 }
}

public enum WavError: Error, CustomStringConvertible {
    case notWav, noFormat, noData, unsupported(String)

    public var description: String {
        switch self {
        case .notWav: return "not a RIFF/WAVE file"
        case .noFormat: return "WAV has no fmt chunk"
        case .noData: return "WAV has no data chunk"
        case .unsupported(let s): return "unsupported WAV: \(s)"
        }
    }
}

public enum WavReader {
    public static func read(url: URL) throws -> PCMAudio {
        try parse(Data(contentsOf: url))
    }

    public static func parse(_ data: Data) throws -> PCMAudio {
        let b = [UInt8](data)
        func u16(_ o: Int) -> Int { Int(b[o]) | Int(b[o + 1]) << 8 }
        func u32(_ o: Int) -> Int { u16(o) | u16(o + 2) << 16 }
        func tag(_ o: Int) -> String { String(bytes: b[o..<o + 4], encoding: .ascii) ?? "" }

        guard b.count >= 12, tag(0) == "RIFF", tag(8) == "WAVE" else { throw WavError.notWav }
        var format = -1, channels = 0, rate = 0, bits = 0
        var dataRange: Range<Int>?
        var o = 12
        while o + 8 <= b.count {
            let id = tag(o)
            var size = u32(o + 4)
            let body = o + 8
            if id == "data" && (size == 0 || size == 0xFFFF_FFFF || body + size > b.count) {
                size = b.count - body  // streamed / truncated file: read to EOF
            }
            if id == "fmt " {
                guard size >= 16 else { throw WavError.noFormat }
                format = u16(body)
                channels = u16(body + 2)
                rate = u32(body + 4)
                bits = u16(body + 14)
                if format == 0xFFFE && size >= 26 { format = u16(body + 24) }  // EXTENSIBLE subformat
            } else if id == "data" {
                dataRange = body..<min(b.count, body + size)
            }
            o = body + size + (size & 1)
        }
        guard format >= 0 else { throw WavError.noFormat }
        guard let range = dataRange else { throw WavError.noData }
        guard channels >= 1 && channels <= 2 else { throw WavError.unsupported("\(channels) channels (1 or 2 supported)") }

        let bytesPer = bits / 8
        let isFloat = format == 3
        guard (format == 1 && [8, 16, 24, 32].contains(bits)) || (isFloat && (bits == 32 || bits == 64)) else {
            throw WavError.unsupported("format \(format), \(bits) bits")
        }
        let frames = range.count / (bytesPer * channels)
        var out = [[Float]](repeating: [Float](repeating: 0, count: frames), count: channels)
        b.withUnsafeBufferPointer { p in
            var pos = range.lowerBound
            for i in 0..<frames {
                for c in 0..<channels {
                    let v: Float
                    switch (isFloat, bits) {
                    case (false, 8):
                        v = Float(Int(p[pos]) - 128) * 256
                    case (false, 16):
                        v = Float(Int16(bitPattern: UInt16(p[pos]) | UInt16(p[pos + 1]) << 8))
                    case (false, 24):
                        let raw = Int32(p[pos]) << 8 | Int32(p[pos + 1]) << 16 | Int32(p[pos + 2]) << 24
                        v = Float(raw >> 8) / 256
                    case (false, _):
                        let raw = UInt32(p[pos]) | UInt32(p[pos + 1]) << 8 | UInt32(p[pos + 2]) << 16 | UInt32(p[pos + 3]) << 24
                        v = Float(Int32(bitPattern: raw)) / 65536
                    case (true, 32):
                        let raw = UInt32(p[pos]) | UInt32(p[pos + 1]) << 8 | UInt32(p[pos + 2]) << 16 | UInt32(p[pos + 3]) << 24
                        v = Float(bitPattern: raw) * 32768
                    default:
                        var raw: UInt64 = 0
                        for k in 0..<8 { raw |= UInt64(p[pos + k]) << UInt64(8 * k) }
                        v = Float(Double(bitPattern: raw) * 32768)
                    }
                    out[c][i] = v
                    pos += bytesPer
                }
            }
        }
        return PCMAudio(sampleRate: rate, channels: out)
    }
}
