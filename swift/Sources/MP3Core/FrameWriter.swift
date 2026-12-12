/// Assembles frames: header, side info, and main data placed through the bit reservoir
/// (DESIGN.md §8). Bytes stay in `output` until `take` hands them out; offsets are absolute
/// (counted from the start of the stream).
struct FrameWriter {
    /// Largest main_data_begin: 9 bits (MPEG-1), 8 bits (MPEG-2 LSF).
    static let maxReservoir = 511
    static let maxReservoirLSF = 255

    let sampleRate: Int
    let nch: Int
    let modeBits: Int
    /// MPEG-2 LSF (16 / 22.05 / 24 kHz): one granule per frame, no scfsi, 9-bit scalefac_compress.
    let lsf: Bool
    let srIndex: Int
    let maxResv: Int
    /// Bytes not yet taken, starting at stream offset `outputBase`.
    private(set) var output: [UInt8] = []
    private(set) var outputBase = 0
    /// Byte offsets of the audio frames (excluding the tag frame).
    private(set) var frameOffsets: [Int] = []
    /// Unused main-data bytes of earlier frames, oldest first (main_data_begin candidates).
    private var free: [Int] = []

    init(sampleRate: Int, channels: Int, mode: EncoderConfig.Mode) {
        self.sampleRate = sampleRate
        nch = channels
        srIndex = MP3Encoder.sampleRates.firstIndex(of: sampleRate)!
        lsf = srIndex >= 3
        maxResv = lsf ? Self.maxReservoirLSF : Self.maxReservoir
        switch mode {
        case .mono: modeBits = 3
        case .jointStereo: modeBits = channels == 2 ? 1 : 3
        case .stereo: modeBits = 0
        }
    }

    /// End of Huffman region0 in short blocks: 3 · sfbShort[3] (36; 72 at 8 kHz).
    var shortRegion0: Int { 3 * Tables.sfbShort[srIndex][3] }
    var sideInfoBytes: Int { MP3Encoder.sideInfoBytes(nch: nch, lsf: lsf) }
    var bitrates: [Int] { MP3Encoder.bitrateTable(lsf: lsf) }
    var reservoirBytes: Int { free.count }

    private func header(_ w: inout BitWriter, bitrateIndex: Int, padding: Int, modeExtension: Int) {
        w.write(0x7FF, 11)      // sync
        w.write([3, 2, 0][srIndex / 3], 2) // version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5
        w.write(1, 2)           // Layer III
        w.write(1, 1)           // no CRC
        w.write(bitrateIndex, 4)
        w.write(srIndex % 3, 2)
        w.write(padding, 1)
        w.write(0, 1)           // private
        w.write(modeBits, 2)
        w.write(modeExtension, 2)
        w.write(0, 1)           // copyright
        w.write(1, 1)           // original
        w.write(0, 2)           // emphasis
    }

    /// An all-zero frame (used for the Xing/Info tag).
    mutating func writeEmptyFrame(bitrateIndex: Int) {
        var w = BitWriter()
        header(&w, bitrateIndex: bitrateIndex, padding: 0, modeExtension: 0)
        let size = MP3Encoder.frameBytes(kbps: bitrates[bitrateIndex], sampleRate: sampleRate, padding: 0, lsf: lsf)
        output += w.bytes
        output += [UInt8](repeating: 0, count: size - 4)
    }

    mutating func writeFrame(bitrateIndex: Int, padding: Int, modeExtension: Int,
                             granules: [[GranuleChannel]], scfsi: [[Bool]], sfbLong: [Int]) {
        // Main data.
        var main = BitWriter(capacity: 2048)
        for gr in 0..<granules.count {
            for ch in 0..<nch {
                let gc = granules[gr][ch]
                let before = main.bitCount
                if lsf {
                    // Slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2).
                    let (slen, nr, _) = Quantizer.lsfSlen(gc.scalefacCompress, short: gc.type == .short)
                    var slot = 0
                    for i in 0..<4 {
                        for _ in 0..<nr[i] { main.write(gc.sf[slot], slen[i]); slot += 1 }
                    }
                } else if gc.type == .short {
                    let s1 = Quantizer.slen1[gc.scalefacCompress], s2 = Quantizer.slen2[gc.scalefacCompress]
                    for i in 0..<36 { main.write(gc.sf[i], i / 3 < 6 ? s1 : s2) }
                } else {
                    let s1 = Quantizer.slen1[gc.scalefacCompress], s2 = Quantizer.slen2[gc.scalefacCompress]
                    let groups = [0..<6, 6..<11, 11..<16, 16..<21]
                    for (g, r) in groups.enumerated() where !(gr == 1 && scfsi[ch][g]) {
                        for b in r { main.write(gc.sf[b], b < 11 ? s1 : s2) }
                    }
                }
                precondition(main.bitCount - before == gc.part2Bits, "part2 mismatch")
                Huffman.write(gc.ix, gc.sign, gc.huff, type: gc.type, sfbLong: sfbLong, shortRegion0: shortRegion0, to: &main)
                precondition(main.bitCount - before == gc.bits, "part3 mismatch \(main.bitCount - before) vs \(gc.bits)")
            }
        }
        main.padToByte()
        let data = main.bytes

        // Header + side info.
        let frameBytes = MP3Encoder.frameBytes(kbps: bitrates[bitrateIndex], sampleRate: sampleRate, padding: padding, lsf: lsf)
        let slot = frameBytes - 4 - sideInfoBytes
        let begin = free.count
        precondition(data.count <= begin + slot, "reservoir overflow: \(data.count) > \(begin) + \(slot)")

        var w = BitWriter(capacity: 40)
        header(&w, bitrateIndex: bitrateIndex, padding: padding, modeExtension: modeExtension)
        if lsf {
            w.write(begin, 8)
            w.write(0, nch == 1 ? 1 : 2)
        } else {
            w.write(begin, 9)
            w.write(0, nch == 1 ? 5 : 3)
            for ch in 0..<nch { for g in 0..<4 { w.write(scfsi[ch][g] ? 1 : 0, 1) } }
        }
        for gr in 0..<granules.count {
            for ch in 0..<nch {
                let gc = granules[gr][ch]
                w.write(gc.bits, 12)
                w.write(gc.huff.bigValues, 9)
                w.write(gc.globalGain, 8)
                w.write(gc.scalefacCompress, lsf ? 9 : 4)
                if gc.type != .normal {
                    w.write(1, 1)
                    w.write(gc.type.rawValue, 2)
                    w.write(0, 1)  // mixed_block_flag
                    w.write(gc.huff.tableSelect[0], 5)
                    w.write(gc.huff.tableSelect[1], 5)
                    for _ in 0..<3 { w.write(0, 3) }  // subblock_gain
                } else {
                    w.write(0, 1)
                    for t in gc.huff.tableSelect { w.write(t, 5) }
                    w.write(gc.huff.region0Count, 4)
                    w.write(gc.huff.region1Count, 3)
                }
                if !lsf { w.write(gc.preflag, 1) }  // LSF: implied by scalefac_compress >= 500
                w.write(gc.scalefacScale, 1)
                w.write(gc.huff.count1Table, 1)
            }
        }
        precondition(w.bytes.count == 4 + sideInfoBytes)

        frameOffsets.append(outputBase + output.count)
        output += w.bytes
        let slotStart = outputBase + output.count
        output += [UInt8](repeating: 0, count: slot)

        // Place main data: first into the reservoir bytes of earlier frames, then this slot.
        var k = 0
        let fromReservoir = min(data.count, free.count)
        for i in 0..<fromReservoir { output[free[i] - outputBase] = data[k]; k += 1 }
        var remainingFree = Array(free[fromReservoir...])
        var p = slotStart
        while k < data.count { output[p - outputBase] = data[k]; k += 1; p += 1 }
        if fromReservoir < free.count {
            // Data ended inside the old reservoir: everything after it stays free.
            p = slotStart
        }
        remainingFree += Array(p..<slotStart + slot)
        free = Array(remainingFree.suffix(maxResv))
    }

    /// Removes and returns the bytes that are final: everything before the oldest reservoir
    /// byte a later frame may still fill (`all`: everything, at the end of the stream).
    mutating func take(all: Bool) -> [UInt8] {
        let end = all ? output.count : (free.first ?? outputBase + output.count) - outputBase
        let done = Array(output[..<end])
        output.removeFirst(end)
        outputBase += end
        return done
    }
}
