/// Assembles frames: header, side info, and main data placed through the bit reservoir
/// (DESIGN.md §8). The whole stream is kept in memory.
struct FrameWriter {
    static let maxReservoir = 511

    let sampleRate: Int
    let nch: Int
    let modeBits: Int
    private(set) var output: [UInt8] = []
    /// Byte offsets of the audio frames (excluding the tag frame).
    private(set) var frameOffsets: [Int] = []
    /// Unused main-data bytes of earlier frames, oldest first (main_data_begin candidates).
    private var free: [Int] = []

    init(sampleRate: Int, channels: Int, mode: EncoderConfig.Mode) {
        self.sampleRate = sampleRate
        nch = channels
        switch mode {
        case .mono: modeBits = 3
        case .jointStereo: modeBits = channels == 2 ? 1 : 3
        case .stereo: modeBits = 0
        }
    }

    var sideInfoBytes: Int { nch == 1 ? 17 : 32 }
    var reservoirBytes: Int { free.count }

    private func header(_ w: inout BitWriter, bitrateIndex: Int, padding: Int, modeExtension: Int) {
        let srIndex = [44100, 48000, 32000].firstIndex(of: sampleRate)!
        w.write(0xFFF, 12)
        w.write(1, 1)           // MPEG-1
        w.write(1, 2)           // Layer III
        w.write(1, 1)           // no CRC
        w.write(bitrateIndex, 4)
        w.write(srIndex, 2)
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
        let size = 144000 * MP3Encoder.bitrates[bitrateIndex] / sampleRate
        output += w.bytes
        output += [UInt8](repeating: 0, count: size - 4)
    }

    mutating func writeFrame(bitrateIndex: Int, padding: Int, srIndex: Int, modeExtension: Int,
                             granules: [[GranuleChannel]], scfsi: [[Bool]], sfbLong: [Int]) {
        // Main data.
        var main = BitWriter(capacity: 2048)
        for gr in 0..<2 {
            for ch in 0..<nch {
                let gc = granules[gr][ch]
                let before = main.bitCount
                let s1 = Quantizer.slen1[gc.scalefacCompress], s2 = Quantizer.slen2[gc.scalefacCompress]
                if gc.type == .short {
                    for i in 0..<36 { main.write(gc.sf[i], i / 3 < 6 ? s1 : s2) }
                } else {
                    let groups = [0..<6, 6..<11, 11..<16, 16..<21]
                    for (g, r) in groups.enumerated() where !(gr == 1 && scfsi[ch][g]) {
                        for b in r { main.write(gc.sf[b], b < 11 ? s1 : s2) }
                    }
                }
                precondition(main.bitCount - before == gc.part2Bits, "part2 mismatch")
                Huffman.write(gc.ix, gc.sign, gc.huff, type: gc.type, sfbLong: sfbLong, to: &main)
                precondition(main.bitCount - before == gc.bits, "part3 mismatch \(main.bitCount - before) vs \(gc.bits)")
            }
        }
        main.padToByte()
        let data = main.bytes

        // Header + side info.
        let frameBytes = 144000 * MP3Encoder.bitrates[bitrateIndex] / sampleRate + padding
        let slot = frameBytes - 4 - sideInfoBytes
        let begin = free.count
        precondition(data.count <= begin + slot, "reservoir overflow: \(data.count) > \(begin) + \(slot)")

        var w = BitWriter(capacity: 40)
        header(&w, bitrateIndex: bitrateIndex, padding: padding, modeExtension: modeExtension)
        w.write(begin, 9)
        w.write(0, nch == 1 ? 5 : 3)
        for ch in 0..<nch { for g in 0..<4 { w.write(scfsi[ch][g] ? 1 : 0, 1) } }
        for gr in 0..<2 {
            for ch in 0..<nch {
                let gc = granules[gr][ch]
                w.write(gc.bits, 12)
                w.write(gc.huff.bigValues, 9)
                w.write(gc.globalGain, 8)
                w.write(gc.scalefacCompress, 4)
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
                w.write(gc.preflag, 1)
                w.write(gc.scalefacScale, 1)
                w.write(gc.huff.count1Table, 1)
            }
        }
        precondition(w.bytes.count == 4 + sideInfoBytes)

        frameOffsets.append(output.count)
        output += w.bytes
        let slotStart = output.count
        output += [UInt8](repeating: 0, count: slot)

        // Place main data: first into the reservoir bytes of earlier frames, then this slot.
        var k = 0
        let fromReservoir = min(data.count, free.count)
        for i in 0..<fromReservoir { output[free[i]] = data[k]; k += 1 }
        var remainingFree = Array(free[fromReservoir...])
        var p = slotStart
        while k < data.count { output[p] = data[k]; k += 1; p += 1 }
        if fromReservoir < free.count {
            // Data ended inside the old reservoir: everything after it stays free.
            p = slotStart
        }
        remainingFree += Array(p..<slotStart + slot)
        free = Array(remainingFree.suffix(Self.maxReservoir))
    }
}
