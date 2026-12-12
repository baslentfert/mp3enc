import Foundation

/// Streaming MPEG-1 / MPEG-2 LSF Layer III encoder: feed PCM in pieces of any length, get the MP3
/// bytes that are final so far. The output is byte-identical to `MP3Encoder` on the whole signal;
/// memory stays a few frames of PCM plus one offset per frame for the Xing seek table.
///
/// The stream starts with an empty frame when `config.writeTag` is set; after `finish()`,
/// `tagFrame()` returns the Xing/LAME frame of the same size to write over it.
public final class MP3StreamEncoder {
    let config: EncoderConfig
    /// Coded sample rate and channel count.
    let sampleRate: Int
    let nch: Int
    let inputChannels: Int
    let sfbLong: [Int]
    let cutoff: Double
    /// Zeros prepended so that start_pad = pipelineLag + prepend - 529 is non-negative.
    let prepend: Int
    let qualityFactor: Double
    /// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    let lsf: Bool
    let ngr: Int
    let rates: [Int]
    let sideBytes: Int
    let resvMax: Int
    let tagKbps: Int

    public private(set) var stats = EncodeStats()
    let debug = ProcessInfo.processInfo.environment["MP3DEBUG"] != nil

    private var resamplers: [Resampler]?
    /// Coded-rate PCM from absolute sample `bufBase` on; `avail` samples received so far.
    private var buf: [[Float]]
    private var bufBase = 0
    private var avail = 0
    /// Attack-detection segment energies from segment `eBase` on (DESIGN.md §2).
    private var energies: [[Double]]
    private var eBase = 0
    private var nFrames: Int?

    private var analyzers: [PolyphaseAnalyzer]
    private var mdct: MDCT
    private var psy: PsyModel
    private let quant: Quantizer
    private var writer: FrameWriter
    private var sbPrev: [[Double]]
    private var sbCur: [[Double]]
    private var prevType = BlockType.normal
    private var paddingRem = 0
    private var framesDone = 0

    private var tagPlaceholder: [UInt8] = []
    private var emitted = 0
    private var musicCRC: UInt16 = 0
    private var finished = false

    /// `sampleRate` and `channels` (1 or 2) of the input; rate choice, resampling and LSF as
    /// `MP3Encoder`.
    public init(sampleRate fsIn: Int, channels: Int, config: EncoderConfig) throws {
        precondition(channels == 1 || channels == 2, "1 or 2 channels")
        var cfg = config
        if channels == 1 { cfg.mode = .mono }
        let coded = cfg.mode == .mono ? 1 : 2

        // Coded sample rate and lowpass (DESIGN.md §0, §12); resample down if needed.
        var (rate, lp) = try MP3Encoder.chooseRate(fsIn, cfg, codedChannels: coded)
        if rate != fsIn {
            let cutoff = min(lp, 15500 * Double(rate) / 32000)
            resamplers = Array(repeating: Resampler(from: fsIn, to: rate, cutoff: cutoff), count: coded)
        }
        guard let srIndex = MP3Encoder.sampleRates.firstIndex(of: rate) else { throw EncoderError.sampleRate(rate) }
        lsf = srIndex >= 3
        ngr = lsf ? 1 : 2
        rates = MP3Encoder.bitrateTable(lsf: lsf)
        if case .cbr(let kbps) = cfg.rate, kbps == 0 || !rates.contains(kbps) {
            throw EncoderError.bitrate(kbps, rate)
        }
        switch cfg.rate {
        case .cbr: qualityFactor = pow(10, Tuning.cbrQualityDB / 10)
        case .vbr(let v): qualityFactor = pow(10, (lsf ? Tuning.vbrQualityDBLSF(v) : Tuning.vbrQualityDB(v)) / 10)
        }
        lp = min(lp, 0.98 * Double(rate) / 2)

        self.config = cfg
        inputChannels = channels
        nch = coded
        sampleRate = rate
        sfbLong = Tables.sfbLong[srIndex]
        let sfbShort = Tables.sfbShort[srIndex]
        prepend = max(0, MP3Encoder.decoderDelay - MP3Encoder.pipelineLag)
        cutoff = lp
        sideBytes = MP3Encoder.sideInfoBytes(nch: nch, lsf: lsf)
        resvMax = lsf ? FrameWriter.maxReservoirLSF : FrameWriter.maxReservoir

        buf = Array(repeating: [], count: nch)
        energies = Array(repeating: [], count: nch)
        analyzers = Array(repeating: PolyphaseAnalyzer(), count: nch)
        mdct = MDCT(sampleRate: rate, sfbShort: sfbShort, cutoff: lp)
        // CBR: lower ATH at high rates; VBR: per-level offset (DESIGN.md §5).
        var athOffset = Tuning.athOffsetDB
        switch cfg.rate {
        case .cbr(let kbps): athOffset = Tuning.athOffset(kbpsPerChannel: Double(kbps) / Double(nch))
        case .vbr(let v): athOffset += Tuning.vbrAthDelta[min(max(v, 0), 9)]
        }
        psy = PsyModel(sampleRate: rate, sfbLong: sfbLong, sfbShort: sfbShort, channels: nch, athOffset: athOffset)
        quant = Quantizer(long: psy.long, short: psy.short, sfbLong: sfbLong, lsf: lsf, shortRegion0: 3 * sfbShort[3])
        writer = FrameWriter(sampleRate: rate, channels: nch, mode: cfg.mode)
        sbPrev = Array(repeating: Array(repeating: 0, count: 576), count: nch)
        sbCur = sbPrev

        // Tag frame placeholder: CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80).
        // The tag frame needs room for side info + Xing (120 bytes) + LAME extension (36 bytes).
        if case .cbr(let k) = cfg.rate { tagKbps = k } else { tagKbps = rates[9] }
        if cfg.writeTag {
            let tagMinBytes = 4 + sideBytes + 156
            let tagIndex = (rates.firstIndex(of: tagKbps)!...14).first {
                MP3Encoder.frameBytes(kbps: rates[$0], sampleRate: rate, padding: 0, lsf: lsf) >= tagMinBytes
            } ?? 14
            writer.writeEmptyFrame(bitrateIndex: tagIndex)
            tagPlaceholder = writer.output
        }
    }

    /// Adds samples (int16 units, one array per input channel, all the same length, any length)
    /// and returns the MP3 bytes that are complete (possibly none).
    public func encode(_ channels: [[Float]]) -> [UInt8] {
        precondition(!finished, "encode after finish")
        precondition(channels.count == inputChannels && channels.allSatisfy { $0.count == channels[0].count },
                     "one array per channel, equal lengths")
        var out = [UInt8]()
        // In pieces, so the buffers stay small however much is passed at once.
        let chunk = 1 << 16
        for start in stride(from: 0, to: channels[0].count, by: chunk) {
            let end = min(start + chunk, channels[0].count)
            append(channels.map { Array($0[start..<end]) })
            encodeFrames()
            out += drain()
        }
        return out
    }

    /// Encodes the rest (incl. the pipeline lag) and returns the last bytes.
    public func finish() -> [UInt8] {
        precondition(!finished, "finish called twice")
        if let r = resamplers {
            var rs = r
            let tail = (0..<nch).map { rs[$0].finish() }
            resamplers = rs
            appendCoded(tail)
        }
        finished = true
        let spf = 576 * ngr
        nFrames = (avail + prepend + MP3Encoder.pipelineLag + spf - 1) / spf
        encodeFrames()
        stats.seconds = Double(avail) / Double(sampleRate)
        return drain()
    }

    /// The Xing/Info frame with LAME tag to write over the first frame of the stream; nil before
    /// `finish()` or without `writeTag`.
    public func tagFrame() -> [UInt8]? {
        guard finished, config.writeTag, let nFrames else { return nil }
        let spf = 576 * ngr
        let startPad = MP3Encoder.pipelineLag + prepend - MP3Encoder.decoderDelay
        let vbrQuality: Int?
        if case .vbr(let v) = config.rate { vbrQuality = v } else { vbrQuality = nil }
        var tag = tagPlaceholder
        XingTag.patch(&tag, frameOffsets: writer.frameOffsets, total: emitted, musicCRC: musicCRC,
                      sideBytes: sideBytes, sampleRate: sampleRate, vbrQuality: vbrQuality, cbrKbps: tagKbps,
                      lowpass: cutoff, startPad: startPad, endPad: nFrames * spf - startPad - avail)
        return tag
    }

    // MARK: input

    private func append(_ channels: [[Float]]) {
        // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer.
        let limit = MP3Encoder.sampleLimit
        var x = channels.map { $0.map { $0.isNaN ? 0 : min(max($0, -limit), limit) } }
        if inputChannels == 2 && nch == 1 {
            x = [zip(x[0], x[1]).map { ($0 + $1) / 2 }]
        }
        if let r = resamplers {
            var rs = r
            x = (0..<nch).map { rs[$0].process(x[$0]) }
            resamplers = rs
        }
        appendCoded(x)
    }

    private func appendCoded(_ x: [[Float]]) {
        for ch in 0..<nch { buf[ch] += x[ch] }
        avail += x[0].count
    }

    /// Drops PCM and energies that no later frame reads.
    private func trim() {
        let g = ngr * framesDone
        // Attack detection reads segments 3g-2 on; segment s starts at 192·s − 608 − prepend
        // and its high-pass looks two samples back.
        let firstSeg = max(0, 3 * g - 2)
        if firstSeg > eBase {
            let n = min(firstSeg - eBase, energies[0].count)
            for ch in 0..<nch { energies[ch].removeFirst(n) }
            eBase += n
        }
        let keep = min(avail, 576 * g - prepend, 192 * (eBase + energies[0].count) - 608 - prepend - 2)
        if keep - bufBase > 16384 {
            for ch in 0..<nch { buf[ch].removeFirst(keep - bufBase) }
            bufBase = keep
        }
    }

    // MARK: attack detection

    /// Computes segment energies of the high-passed signal up to segment `last`.
    private func ensureEnergies(through last: Int) {
        while eBase + energies[0].count <= last {
            let s = eBase + energies[0].count
            let start = 192 * s - 608 - prepend
            for ch in 0..<nch {
                var sum = 0.0
                buf[ch].withUnsafeBufferPointer { x in
                    for n in start..<start + 192 where n >= 0 && n < avail {
                        let i = n - bufBase
                        let x1 = n >= 1 ? Double(x[i - 1]) : 0, x2 = n >= 2 ? Double(x[i - 2]) : 0
                        let h = Double(x[i]) - 2 * x1 + x2
                        sum += h * h
                    }
                }
                energies[ch].append(sum)
            }
        }
    }

    private func energy(_ ch: Int, _ s: Int) -> Double { s < 0 ? 0 : energies[ch][s - eBase] }

    private func attack(_ g: Int) -> Bool {
        ensureEnergies(through: 3 * g + 3)
        for ch in 0..<nch {
            // Four segments: the region overlaps the next granule's so an attack near a granule
            // boundary (which also lands in the next window's slope) makes both blocks short.
            for k in 0..<4 {
                let s = 3 * g + k
                let e = energy(ch, s)
                if e > Tuning.attackFloor && e > Tuning.attackRatio * max(energy(ch, s - 1), energy(ch, s - 2)) { return true }
            }
        }
        return false
    }

    // MARK: encode

    /// Encodes every frame whose input (incl. one granule of look-ahead for attack detection)
    /// is available, or, after `finish`, every remaining frame.
    private func encodeFrames() {
        let spf = 576 * ngr
        while true {
            if let nFrames {
                if framesDone >= nFrames { break }
            } else if avail < spf * (framesDone + 1) + 160 - prepend {
                break
            }
            encodeFrame(framesDone)
            framesDone += 1
            stats.frames = framesDone
            trim()
        }
    }

    /// Takes the final bytes from the writer and keeps the music CRC.
    private func drain() -> [UInt8] {
        let out = writer.take(all: finished)
        let skip = max(0, min(out.count, tagPlaceholder.count - emitted))
        musicCRC = CRC16.update(musicCRC, out[skip...])
        emitted += out.count
        stats.bytes = emitted
        return out
    }

    private func encodeFrame(_ f: Int) {
        // 1. Analysis and MDCT for all granules of the frame.
        var xr = [[[Double]]](repeating: [[Double]](repeating: [Double](repeating: 0, count: 576), count: nch), count: ngr)
        var types = [BlockType](repeating: .normal, count: ngr)
        for gr in 0..<ngr {
            let g = ngr * f + gr
            let type: BlockType
            if attack(g) { type = .short }
            else if attack(g + 1) { type = prevType == .short ? .short : .start }
            else { type = prevType == .short ? .stop : .normal }
            types[gr] = type
            prevType = type
            if type == .short { stats.shortGranules += 1 }
            for ch in 0..<nch {
                analyzers[ch].granule(buf[ch], from: 576 * g - prepend - bufBase, into: &sbCur[ch])
                mdct.transform(prev: sbPrev[ch], cur: sbCur[ch], type: type, into: &xr[gr][ch])
                swap(&sbPrev[ch], &sbCur[ch])
            }
        }

        // 2. Psy model per channel.
        var energy = [[[Double]]](repeating: [], count: ngr), xmin = energy
        for gr in 0..<ngr {
            for ch in 0..<nch {
                let r = psy.analyze(xr[gr][ch], type: types[gr], channel: ch)
                if let d = ProcessInfo.processInfo.environment["MP3_DBG_FRAME"], Int(d) == f {
                    let fmt = { (v: [Double]) in v.map { String(format: "%.1f", 10 * log10($0 + 1e-30)) }.joined(separator: " ") }
                    FileHandle.standardError.write("gr\(gr) ch\(ch) bt\(types[gr])\n  en   \(fmt(r.energy))\n  xmin \(fmt(r.xmin))\n".data(using: .utf8)!)
                }
                energy[gr].append(r.energy)
                xmin[gr].append(r.xmin.map { $0 * qualityFactor })
            }
        }

        // 3. Stereo decision.
        var useMS = false
        if config.mode == .jointStereo && nch == 2 {
            var peLR = 0.0, peMS = 0.0
            var msXmin = [[Double]](), msEnergy = [[[Double]]]()
            for gr in 0..<ngr {
                let layout = types[gr] == .short ? psy.short : psy.long
                let shared = zip(xmin[gr][0], xmin[gr][1]).map(min)
                msXmin.append(shared)
                var em = [Double](repeating: 0, count: layout.count), es = em
                for b in 0..<layout.count {
                    for i in layout.start[b]..<layout.end[b] {
                        let m = (xr[gr][0][i] + xr[gr][1][i]) * 0.5.squareRoot()
                        let s = (xr[gr][0][i] - xr[gr][1][i]) * 0.5.squareRoot()
                        em[b] += m * m; es[b] += s * s
                    }
                }
                msEnergy.append([em, es])
                for ch in 0..<2 {
                    peLR += PsyModel.perceptualEntropy(layout, energy: energy[gr][ch], xmin: xmin[gr][ch])
                    peMS += PsyModel.perceptualEntropy(layout, energy: msEnergy[gr][ch], xmin: shared)
                }
            }
            if peMS < Tuning.msBias * peLR {
                useMS = true
                stats.msFrames += 1
                for gr in 0..<ngr {
                    for i in 0..<576 {
                        let l = xr[gr][0][i], r = xr[gr][1][i]
                        xr[gr][0][i] = (l + r) * 0.5.squareRoot()
                        xr[gr][1][i] = (l - r) * 0.5.squareRoot()
                    }
                    xmin[gr] = [msXmin[gr], msXmin[gr]]
                }
            }
        }

        // 4. Quantization and rate control.
        var gcs = [[GranuleChannel]](repeating: [GranuleChannel](repeating: GranuleChannel(), count: nch), count: ngr)
        let resvBytes = writer.reservoirBytes
        var resvBits = 8 * resvBytes
        var bitrateIndex = 0
        var padding = 0

        switch config.rate {
        case .cbr(let kbps):
            bitrateIndex = rates.firstIndex(of: kbps)!
            paddingRem += ((lsf ? 72000 : 144000) * kbps) % sampleRate
            if paddingRem >= sampleRate { padding = 1; paddingRem -= sampleRate }
            let slot = MP3Encoder.frameBytes(kbps: kbps, sampleRate: sampleRate, padding: padding, lsf: lsf) - 4 - sideBytes
            let meanGr = 8 * slot / ngr
            for gr in 0..<ngr {
                // The last granule of the frame takes the whole reservoir and keeps 8 bits
                // back for the byte padding.
                let last = gr == ngr - 1
                var ideal = [Int](repeating: 0, count: nch)
                for ch in 0..<nch {
                    gcs[gr][ch].type = types[gr]
                    quant.ideal(xr[gr][ch], xmin: xmin[gr][ch], gc: &gcs[gr][ch])
                    ideal[ch] = gcs[gr][ch].bits
                }
                let need = ideal.reduce(0, +)
                let avail = resvBits + meanGr - (last ? 8 : 0)
                let grant = min(need, min(avail, meanGr + Int((last ? 1.0 : 0.6) * Double(resvBits))))
                let over = resvBits + meanGr - need - 8 * resvMax
                var used = 0
                for ch in 0..<nch {
                    let budget = need <= grant ? ideal[ch] : grant * ideal[ch] / max(need, 1)
                    let fill = over > 0 ? min(4095, ideal[ch] + over / nch) : 0
                    let idealGG = gcs[gr][ch].globalGain
                    quant.fit(&gcs[gr][ch], maxBits: min(4095, max(budget, fill)), fillTarget: fill)
                    if ideal[ch] > budget {
                        quant.outerLoop(&gcs[gr][ch], xmin: xmin[gr][ch], maxBits: min(4095, budget))
                    }
                    if let d = ProcessInfo.processInfo.environment["MP3_DBG_FRAME"], Int(d) == f {
                        FileHandle.standardError.write("RC gr\(gr) ch\(ch) resv=\(resvBits) need=\(need) grant=\(grant) over=\(over) ideal_gg=\(idealGG) ideal_bits=\(ideal[ch]) budget=\(budget) final_gg=\(gcs[gr][ch].globalGain) bits=\(gcs[gr][ch].bits) sf=\(Array(gcs[gr][ch].sf[0..<21]))\n".data(using: .utf8)!)
                    }
                    used += gcs[gr][ch].bits
                }
                resvBits += meanGr - used
            }
        case .vbr:
            let maxSlot = MP3Encoder.frameBytes(kbps: rates[14], sampleRate: sampleRate, padding: 0, lsf: lsf) - 4 - sideBytes
            // LSF as Rust (DESIGN.md §12); MPEG-1 keeps its historical 8-bit margin, which
            // only binds near 320 kbps.
            let maxBits = min(4095, 8 * (maxSlot + resvBytes) / (ngr * nch))
            var total = 0
            for gr in 0..<ngr {
                for ch in 0..<nch {
                    gcs[gr][ch].type = types[gr]
                    quant.ideal(xr[gr][ch], xmin: xmin[gr][ch], gc: &gcs[gr][ch])
                    let idealGain = gcs[gr][ch].globalGain
                    quant.fit(&gcs[gr][ch], maxBits: maxBits, fillTarget: 0)
                    if gcs[gr][ch].globalGain != idealGain {
                        quant.outerLoop(&gcs[gr][ch], xmin: xmin[gr][ch], maxBits: maxBits)
                    }
                    total += gcs[gr][ch].bits
                }
            }
            let bytes = (total + 7) / 8
            bitrateIndex = (1...14).first {
                MP3Encoder.frameBytes(kbps: rates[$0], sampleRate: sampleRate, padding: 0, lsf: lsf) - 4 - sideBytes + resvBytes >= bytes
            } ?? 14
        }

        // 5. scfsi for granule 1 (MPEG-1, long blocks in both granules). LSF: choose the
        // scalefactor partition table; table 2 signals preflag (pretab subtracted, same steps).
        var scfsi = [[Bool]](repeating: [false, false, false, false], count: nch)
        if lsf {
            for ch in 0..<nch { Quantizer.applyLSFPreflag(&gcs[0][ch]) }
        }
        for ch in 0..<nch where !lsf && types[0] != .short && types[1] != .short {
            let groups = [0..<6, 6..<11, 11..<16, 16..<21]
            for (gi, r) in groups.enumerated() {
                scfsi[ch][gi] = r.allSatisfy { gcs[0][ch].sf[$0] == gcs[1][ch].sf[$0] }
            }
            if scfsi[ch].contains(true) {
                gcs[1][ch].part2Bits = Quantizer.part2(&gcs[1][ch], scfsi: scfsi[ch])
            }
        }

        if debug && f % 20 == 10 {
            for gr in 0..<ngr {
                let d = gcs[gr].map { "gg=\($0.globalGain) sf=\($0.scalefacScale)/\($0.preflag) bits=\($0.part2Bits)+\($0.huff.bits) bv=\($0.huff.bigValues) t=\($0.type.rawValue) max=\($0.ix.max()!)" }
                FileHandle.standardError.write("f\(f) gr\(gr) br=\(rates[bitrateIndex]) resv=\(resvBytes) ms=\(useMS) | \(d.joined(separator: " | "))\n".data(using: .utf8)!)
            }
        }
        writer.writeFrame(bitrateIndex: bitrateIndex, padding: padding,
                          modeExtension: useMS ? 2 : 0, granules: gcs, scfsi: scfsi, sfbLong: sfbLong)
    }
}
