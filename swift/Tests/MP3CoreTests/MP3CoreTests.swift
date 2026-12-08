import XCTest
@testable import MP3Core

final class MP3CoreTests: XCTestCase {
    func testCRC16ARC() {
        XCTAssertEqual(CRC16.update(0, Array("123456789".utf8)[...]), 0xBB3D)
    }

    func testBitWriter() {
        var w = BitWriter()
        w.write(0b101, 3)
        w.write(0x1F, 5)
        w.write(0xABC, 12)
        w.padToByte()
        XCTAssertEqual(w.bytes, [0b1011_1111, 0xAB, 0xC0])
    }

    /// Huffman bit counting must match the bits actually written, for every block type.
    func testHuffmanCountMatchesWrite() {
        var rng = SystemRandomNumberGenerator()
        let sfb = Tables.sfbLong[0]
        for trial in 0..<400 {
            let type = [BlockType.normal, .start, .short, .stop][trial % 4]
            let scale = [1, 2, 4, 16, 200, 9000][trial % 6]
            var ix = [Int32](repeating: 0, count: 576)
            let len = Int.random(in: 0...576, using: &rng)
            for i in 0..<len {
                let decay = max(1, scale * (576 - i) / 576)
                ix[i] = Int32(min(8191, Int.random(in: 0...decay, using: &rng) * (Int.random(in: 0..<3, using: &rng) == 0 ? 0 : 1)))
            }
            let sign = (0..<576).map { _ in Bool.random(using: &rng) }
            let info = Huffman.analyze(ix, type: type, sfbLong: sfb)
            var w = BitWriter()
            Huffman.write(ix, sign, info, type: type, sfbLong: sfb, to: &w)
            XCTAssertEqual(w.bitCount, info.bits, "trial \(trial) type \(type)")
            XCTAssertLessThanOrEqual(info.bigValues, 288)
        }
    }

    /// End-to-end: a 440 Hz tone survives encoding with a valid frame structure.
    func testEncodeProducesFrames() throws {
        let n = 44100
        let tone = (0..<n).map { Float(sin(2 * Double.pi * 440 * Double($0) / 44100) * 16000) }
        var config = EncoderConfig()
        config.rate = .cbr(128)
        let enc = try MP3Encoder(audio: PCMAudio(sampleRate: 44100, channels: [tone, tone]), config: config)
        let mp3 = enc.encode()
        XCTAssertEqual(mp3[0], 0xFF)
        XCTAssertEqual(mp3[1] & 0xE0, 0xE0)
        // Every frame header is where the previous frame's length says it should be.
        var o = 0, frames = 0
        while o + 4 <= mp3.count {
            guard mp3[o] == 0xFF, mp3[o + 2] >> 4 != 0 else { XCTFail("sync at \(o)"); return }
            let br = MP3Encoder.bitrates[Int(mp3[o + 2] >> 4)]
            let sr = [44100, 48000, 32000][Int((mp3[o + 2] >> 2) & 3)]  // 128 kbps is coded at 32 kHz
            o += 144000 * br / sr + Int((mp3[o + 2] >> 1) & 1)
            frames += 1
        }
        XCTAssertEqual(o, mp3.count)
        XCTAssertEqual(frames, enc.stats.frames + 1)  // + Info tag frame
    }

    func testRejectsUnsupportedRate() {
        XCTAssertThrowsError(try MP3Encoder(audio: PCMAudio(sampleRate: 22050, channels: [[0]]), config: EncoderConfig()))
    }
}
