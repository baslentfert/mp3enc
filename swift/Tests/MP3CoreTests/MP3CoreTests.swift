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
        for trial in 0..<400 {
            let sr = trial % 9  // MPEG-1, LSF and MPEG-2.5 (start/stop region0 = sfbLong[8])
            let sfb = Tables.sfbLong[sr], shortRegion0 = 3 * Tables.sfbShort[sr][3]
            let type = [BlockType.normal, .start, .short, .stop][trial % 4]
            let scale = [1, 2, 4, 16, 200, 9000][trial % 6]
            var ix = [Int32](repeating: 0, count: 576)
            let len = Int.random(in: 0...576, using: &rng)
            for i in 0..<len {
                let decay = max(1, scale * (576 - i) / 576)
                ix[i] = Int32(min(8191, Int.random(in: 0...decay, using: &rng) * (Int.random(in: 0..<3, using: &rng) == 0 ? 0 : 1)))
            }
            let sign = (0..<576).map { _ in Bool.random(using: &rng) }
            let info = Huffman.analyze(ix, type: type, sfbLong: sfb, shortRegion0: shortRegion0)
            var w = BitWriter()
            Huffman.write(ix, sign, info, type: type, sfbLong: sfb, shortRegion0: shortRegion0, to: &w)
            XCTAssertEqual(w.bitCount, info.bits, "trial \(trial) type \(type)")
            XCTAssertLessThanOrEqual(info.bigValues, 288)
        }
    }

    /// Walks the frames of a stream: (ID bit of the last frame, its sample-rate field, frame count).
    /// Handles MPEG-1, MPEG-2 LSF and MPEG-2.5 frame sizes.
    private func walk(_ mp3: [UInt8], file: StaticString = #filePath, line: UInt = #line) -> (id: Int, srField: Int, frames: Int) {
        var o = 0, frames = 0, id = 0, srf = 0
        while o + 4 <= mp3.count {
            guard mp3[o] == 0xFF, mp3[o + 1] & 0xE0 == 0xE0, mp3[o + 2] >> 4 != 0 else {
                XCTFail("sync at \(o)", file: file, line: line); break
            }
            let version = Int(mp3[o + 1] >> 3) & 3  // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
            guard let table = [3: 0, 2: 1, 0: 2][version] else {
                XCTFail("reserved version at \(o)", file: file, line: line); break
            }
            id = version & 1
            let lsf = id == 0
            srf = Int((mp3[o + 2] >> 2) & 3)
            let br = MP3Encoder.bitrateTable(lsf: lsf)[Int(mp3[o + 2] >> 4)]
            let sr = MP3Encoder.sampleRates[srf + 3 * table]
            o += MP3Encoder.frameBytes(kbps: br, sampleRate: sr, padding: Int((mp3[o + 2] >> 1) & 1), lsf: lsf)
            frames += 1
        }
        XCTAssertEqual(o, mp3.count, file: file, line: line)
        return (id, srf, frames)
    }

    private func tone(_ fs: Int, seconds: Double) -> PCMAudio {
        let n = Int(Double(fs) * seconds)
        func ch(_ f: Double) -> [Float] { (0..<n).map { Float(8000 * sin(2 * Double.pi * f * Double($0) / Double(fs))) } }
        return PCMAudio(sampleRate: fs, channels: [ch(440), ch(1250)])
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
        let w = walk(mp3)
        XCTAssertEqual(w.id, 1)
        XCTAssertEqual(w.srField, 2)  // 128 kbps is coded at 32 kHz
        XCTAssertEqual(w.frames, enc.stats.frames + 1)  // + Info tag frame
    }

    /// MPEG-2 LSF streams at 16 / 22.05 / 24 kHz (DESIGN.md §12), mirrors rust encoder::tests::lsf_streams.
    func testLSFStreams() throws {
        for (fs, field) in [(22050, 0), (24000, 1), (16000, 2)] {
            for rate in [EncoderConfig.Rate.cbr(32), .cbr(160), .cbr(8), .vbr(4)] {
                var config = EncoderConfig()
                config.rate = rate
                config.outRate = fs
                let enc = try MP3Encoder(audio: tone(fs, seconds: 1), config: config)
                let mp3 = enc.encode()
                XCTAssertEqual(enc.sampleRate, fs)
                let w = walk(mp3)
                XCTAssertEqual(w.id, 0)
                XCTAssertEqual(w.srField, field)
                XCTAssertEqual(w.frames, enc.stats.frames + 1)
                XCTAssertEqual(enc.stats.frames, (fs + 1057 + 575) / 576)
                let tag = String(decoding: mp3[(4 + 17)..<(4 + 21)], as: UTF8.self)
                if case .cbr = rate { XCTAssertEqual(tag, "Info") } else { XCTAssertEqual(tag, "Xing") }
            }
        }
    }

    /// MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples,
    /// mirrors rust encoder::tests::mpeg25_streams.
    func testMPEG25Streams() throws {
        for (fs, field) in [(11025, 0), (12000, 1), (8000, 2)] {
            for rate in [EncoderConfig.Rate.cbr(8), .cbr(16), .cbr(64), .vbr(4)] {
                let stereo = tone(fs, seconds: 1)
                for audio in [stereo, PCMAudio(sampleRate: fs, channels: [stereo.channels[0]])] {
                    var config = EncoderConfig()
                    config.rate = rate
                    let enc = try MP3Encoder(audio: audio, config: config)
                    let mp3 = enc.encode()
                    XCTAssertEqual(enc.sampleRate, fs)
                    XCTAssertEqual((mp3[1] >> 3) & 3, 0, "version bits")
                    let w = walk(mp3)
                    XCTAssertEqual(w.srField, field)
                    XCTAssertEqual(w.frames, (fs + 1057 + 575) / 576 + 1)  // + tag frame
                }
            }
        }
        // Downsampling to an MPEG-2.5 rate on request.
        var config = EncoderConfig()
        config.rate = .cbr(16)
        config.outRate = 8000
        let e = try MP3Encoder(audio: tone(44100, seconds: 0.5), config: config)
        XCTAssertEqual(e.sampleRate, 8000)
        XCTAssertEqual(walk(e.encode()).srField, 2)
    }

    /// Automatic and forced coded rates, mirrors rust encoder::tests::forced_lsf_resampling.
    func testLSFRateChoice() throws {
        func enc(_ audio: PCMAudio, _ rate: EncoderConfig.Rate, outRate: Int? = nil) throws -> MP3Encoder {
            var config = EncoderConfig()
            config.rate = rate
            config.outRate = outRate
            return try MP3Encoder(audio: audio, config: config)
        }
        let a = tone(44100, seconds: 0.5)
        var e = try enc(a, .cbr(40), outRate: 24000)
        XCTAssertEqual(e.sampleRate, 24000)
        XCTAssertEqual(walk(e.encode()).id, 0)
        // 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
        XCTAssertThrowsError(try enc(a, .cbr(320), outRate: 22050))
        XCTAssertThrowsError(try enc(a, .cbr(64), outRate: 48000))
        XCTAssertEqual(walk(try enc(a, .cbr(8)).encode()).id, 0)
        // Defaults (DESIGN.md §12): 32 kbps stereo -> 16 kHz, V7 -> 24 kHz, 22.05 kHz input at 64 kbps stays.
        e = try enc(a, .cbr(32))
        XCTAssertEqual(e.sampleRate, 16000); XCTAssertEqual(e.cutoff, 5500)
        e = try enc(a, .vbr(7))
        XCTAssertEqual(e.sampleRate, 24000); XCTAssertEqual(e.cutoff, 11000)
        e = try enc(tone(22050, seconds: 0.5), .cbr(64))
        XCTAssertEqual(e.sampleRate, 22050); XCTAssertEqual(e.cutoff, 9000)
        // MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate; 192 kbps needs >= 32 kHz.
        e = try enc(a, .cbr(128))
        XCTAssertEqual(e.sampleRate, 32000); XCTAssertEqual(walk(e.encode()).id, 1)
        e = try enc(a, .cbr(192))
        XCTAssertEqual(e.sampleRate, 44100); XCTAssertEqual(walk(e.encode()).id, 1)
        XCTAssertThrowsError(try enc(tone(24000, seconds: 0.1), .cbr(192)))
    }

    /// Every LSF scalefac_compress decodes within the table limits and re-encodes to a code at
    /// most as expensive that holds every scalefactor (mirrors the Rust round-trip test).
    func testLSFScalefacCompressRoundTrip() {
        let pretab = Quantizer.pretab
        for short in [false, true] {
            for c in 0..<512 {
                let (slen, nr, preflag) = Quantizer.lsfSlen(c, short: short)
                XCTAssertEqual(nr.reduce(0, +), short ? 36 : 21)
                XCTAssertEqual(preflag, c >= 500)
                if preflag && short { continue }
                var sf = [Int](repeating: 0, count: 39)
                var slot = 0
                for i in 0..<4 {
                    for _ in 0..<nr[i] {
                        sf[slot] = (1 << slen[i]) - 1 + (preflag ? pretab[min(slot, 20)] : 0)
                        slot += 1
                    }
                }
                let want = (0..<4).reduce(0) { $0 + nr[$1] * slen[$1] }
                let r = Quantizer.lsfCompress(sf, short: short)
                XCTAssertLessThanOrEqual(r.bits, want, "c=\(c) short=\(short)")
                let (slen2, nr2, pf2) = Quantizer.lsfSlen(r.c, short: short)
                XCTAssertEqual(pf2, r.preflag)
                XCTAssertEqual((0..<4).reduce(0) { $0 + nr2[$1] * slen2[$1] }, r.bits)
                slot = 0
                for i in 0..<4 {
                    for _ in 0..<nr2[i] {
                        let v = sf[slot] - (pf2 ? pretab[slot] : 0)
                        XCTAssert(v >= 0 && v < 1 << slen2[i], "c=\(c) -> \(r.c) slot \(slot)")
                        slot += 1
                    }
                }
                if want == r.bits && c < 400 { XCTAssert(r.c == c || r.c >= 400, "c=\(c) -> \(r.c)") }
            }
        }
        // Table 0 holds every scalefactor within the MPEG-1 limits; pretab alone costs nothing.
        var sf = (0..<39).map { $0 < 11 ? 15 : ($0 < 21 ? 7 : 0) }
        XCTAssertEqual(Quantizer.lsfCompress(sf, short: false).c, 399)
        XCTAssertEqual(Quantizer.lsfCompress(sf, short: false).bits, 6 * 4 + 5 * 4 + 5 * 3 + 5 * 3)
        sf = (0..<39).map { $0 < 18 ? 15 : ($0 < 36 ? 7 : 0) }
        XCTAssertEqual(Quantizer.lsfCompress(sf, short: true).c, 399)
        sf = [Int](repeating: 0, count: 39)
        for b in 11..<21 { sf[b] = pretab[b] }
        let r = Quantizer.lsfCompress(sf, short: false)
        XCTAssertEqual(r.c, 500); XCTAssertEqual(r.bits, 0); XCTAssertTrue(r.preflag)
    }

    func testRejectsUnsupportedRate() {
        XCTAssertThrowsError(try MP3Encoder(audio: PCMAudio(sampleRate: 11000, channels: [[0]]), config: EncoderConfig()))
    }

    /// Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes
    /// as one call: resampling, LSF, mono downmix, attacks across piece boundaries, no tag.
    func testStreamingMatchesWhole() throws {
        var rng = SystemRandomNumberGenerator()
        let fs = 44100, n = fs * 3 / 2
        // Tones with clicks every 0.3 s (short blocks) and a silent stretch.
        let sig: [[Float]] = [440.0, 1250.0].map { f in
            (0..<n).map { i in
                if i > fs / 2 && i < fs { return 0 }
                let click: Double = i % (fs * 3 / 10) < 40 ? 20000 : 0
                return Float(6000 * sin(2 * Double.pi * f * Double(i) / Double(fs)) + click)
            }
        }
        var configs: [(EncoderConfig, Bool)] = []
        for (rate, mode, tag) in [(EncoderConfig.Rate.vbr(2), EncoderConfig.Mode.jointStereo, true),
                                  (.cbr(128), .jointStereo, true), (.cbr(32), .jointStereo, true),
                                  (.vbr(7), .mono, true), (.cbr(320), .stereo, false)] {
            var c = EncoderConfig()
            c.rate = rate; c.mode = mode; c.writeTag = tag
            configs.append((c, false))
        }
        configs.append((EncoderConfig(), true))  // mono input
        for (config, mono) in configs {
            let channels = mono ? [sig[0]] : sig
            let enc = try MP3Encoder(audio: PCMAudio(sampleRate: fs, channels: channels), config: config)
            let whole = enc.encode()

            let stream = try MP3StreamEncoder(sampleRate: fs, channels: channels.count, config: config)
            var out = [UInt8](), pos = 0
            while pos < n {
                let len = min(n - pos, [0, 1, 575, 577, 1152, 4000, 30000].randomElement(using: &rng)!)
                out += stream.encode(channels.map { Array($0[pos..<pos + len]) })
                pos += len
            }
            out += stream.finish()
            if let tag = stream.tagFrame() { out.replaceSubrange(0..<tag.count, with: tag) }
            XCTAssertEqual(out.count, whole.count, "\(config.rate) \(config.mode)")
            XCTAssertTrue(out == whole, "\(config.rate) \(config.mode)")
            XCTAssertEqual(stream.stats.frames, enc.stats.frames)
            XCTAssertEqual(stream.stats.bytes, whole.count)
            XCTAssertEqual(stream.tagFrame() == nil, !config.writeTag)
        }
    }

    /// Bytes come out while encoding, not only at the end.
    func testStreamingEmitsEarly() throws {
        var config = EncoderConfig()
        config.rate = .cbr(64)
        let stream = try MP3StreamEncoder(sampleRate: 22050, channels: 1, config: config)
        let second = (0..<22050).map { Float(8000 * sin(Double($0) * 0.1)) }
        var early = 0
        for _ in 0..<5 { early += stream.encode([second]).count }
        let rest = stream.finish().count
        XCTAssertGreaterThan(early, 4 * 8000 * 4 / 5)  // ≈ 64 kbps × 5 s, minus what is still held
        XCTAssertEqual(early + rest, stream.stats.bytes)
    }
}
