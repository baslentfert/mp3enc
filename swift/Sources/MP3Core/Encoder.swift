import Foundation

public struct EncoderConfig {
    public enum Mode: String { case jointStereo = "j", stereo = "s", mono = "m" }
    public enum Rate { case cbr(Int), vbr(Int) }

    public var rate: Rate = .vbr(2)
    public var mode: Mode = .jointStereo
    public var lowpass: Double?
    public var writeTag = true

    public init() {}
}

public enum EncoderError: Error, CustomStringConvertible {
    case sampleRate(Int), bitrate(Int)

    public var description: String {
        switch self {
        case .sampleRate(let r): return "sample rate \(r) Hz not supported (MPEG-1: 32000, 44100, 48000)"
        case .bitrate(let b): return "bitrate \(b) kbps not supported (32,40,48,56,64,80,96,112,128,160,192,224,256,320)"
        }
    }
}

public struct EncodeStats {
    public var frames = 0
    public var bytes = 0
    public var seconds = 0.0
    public var msFrames = 0
    public var shortGranules = 0
}

/// MPEG-1 Layer III encoder (DESIGN.md).
public final class MP3Encoder {
    static let bitrates = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]
    /// Encoder + decoder lag of the bare pipeline, measured (DESIGN.md §9).
    static let pipelineLag = 1057
    static let decoderDelay = 529

    let config: EncoderConfig
    let pcm: [[Float]]
    let sampleRate: Int
    let nch: Int
    let sfbLong: [Int]
    let sfbShort: [Int]
    let cutoff: Double
    /// Zeros prepended so that start_pad = pipelineLag + prepend - 529 is non-negative.
    let prepend: Int
    let qualityFactor: Double

    public private(set) var stats = EncodeStats()
    let debug = ProcessInfo.processInfo.environment["MP3DEBUG"] != nil

    public init(audio: PCMAudio, config: EncoderConfig) throws {
        guard [44100, 48000, 32000].contains(audio.sampleRate) else {
            throw EncoderError.sampleRate(audio.sampleRate)
        }
        if case .cbr(let kbps) = config.rate, !Self.bitrates.dropFirst().contains(kbps) {
            throw EncoderError.bitrate(kbps)
        }
        var cfg = config
        var channels = audio.channels
        if channels.count == 1 {
            cfg.mode = .mono
        } else if cfg.mode == .mono {
            channels = [zip(channels[0], channels[1]).map { ($0 + $1) / 2 }]
        }

        var lp: Double
        switch cfg.rate {
        case .cbr(let kbps):
            let perCh = kbps / channels.count
            let table: [(Int, Double)] = [(48, 15000), (56, 15600), (64, 17000), (80, 17500), (96, 18600), (112, 19400), (128, 19700)]
            lp = table.first(where: { perCh <= $0.0 })?.1 ?? 20500
            qualityFactor = pow(10, Tuning.cbrQualityDB / 10)
        case .vbr(let v):
            lp = [19500, 19000, 18500, 18000, 17500, 16500, 15600, 14800, 12500, 11000][min(max(v, 0), 9)]
            qualityFactor = pow(10, Tuning.vbrQualityDB(v) / 10)
        }
        lp *= Tuning.lowpassScale
        if let l = cfg.lowpass { lp = l }

        // Low rates (CBR, and VBR with an equally low lowpass): encode at 32 kHz (finer
        // resolution, less overhead), like LAME.
        var rate = audio.sampleRate
        if rate > 32000, lp <= Tuning.resampleLowpass {
            channels = channels.map { Resampler.resample($0, from: rate, to: 32000, cutoff: min(lp, 15500)) }
            rate = 32000
        }
        let srIndex = [44100, 48000, 32000].firstIndex(of: rate)!

        self.config = cfg
        pcm = channels
        nch = channels.count
        sampleRate = rate
        sfbLong = Tables.sfbLong[srIndex]
        sfbShort = Tables.sfbShort[srIndex]
        prepend = max(0, Self.decoderDelay - Self.pipelineLag)
        cutoff = min(lp, 0.98 * Double(sampleRate) / 2)
    }

    // MARK: attack detection

    /// Segment energies of the high-passed signal; segment s starts at 192·s − 608.
    private func segmentEnergies(count: Int) -> [[Double]] {
        pcm.map { x in
            var e = [Double](repeating: 0, count: count + 2)
            for s in 0..<count {
                let start = 192 * s - 608 - prepend
                var sum = 0.0
                for n in start..<start + 192 where n >= 0 && n < x.count {
                    let x1 = n >= 1 ? Double(x[n - 1]) : 0, x2 = n >= 2 ? Double(x[n - 2]) : 0
                    let h = Double(x[n]) - 2 * x1 + x2
                    sum += h * h
                }
                e[s + 2] = sum  // offset 2 so segments -2, -1 exist
            }
            return e
        }
    }

    private func attack(_ g: Int, _ energies: [[Double]]) -> Bool {
        for e in energies {
            // Four segments: the region overlaps the next granule's so an attack near a granule
            // boundary (which also lands in the next window's slope) makes both blocks short.
            for k in 0..<4 {
                let s = 3 * g + k + 2
                guard s < e.count else { continue }
                if e[s] > Tuning.attackFloor && e[s] > Tuning.attackRatio * max(e[s - 1], e[s - 2]) { return true }
            }
        }
        return false
    }

    // MARK: encode

    public func encode() -> [UInt8] {
        let n = pcm[0].count
        let startPad = Self.pipelineLag + prepend - Self.decoderDelay
        let nFrames = (n + prepend + Self.pipelineLag + 1151) / 1152
        let energies = segmentEnergies(count: 3 * (2 * nFrames + 1) + 4)

        var analyzers = [PolyphaseAnalyzer](repeating: PolyphaseAnalyzer(), count: nch)
        var mdct = MDCT(sampleRate: sampleRate, sfbShort: sfbShort, cutoff: cutoff)
        // CBR: lower ATH at high rates; VBR keeps the base ATH (DESIGN.md §5).
        var athOffset = Tuning.athOffsetDB
        if case .cbr(let kbps) = config.rate { athOffset = Tuning.athOffset(kbpsPerChannel: Double(kbps) / Double(nch)) }
        var psy = PsyModel(sampleRate: sampleRate, sfbLong: sfbLong, sfbShort: sfbShort, channels: nch, athOffset: athOffset)
        let quant = Quantizer(long: psy.long, short: psy.short, sfbLong: sfbLong)
        var writer = FrameWriter(sampleRate: sampleRate, channels: nch, mode: config.mode)
        let srIndex = [44100, 48000, 32000].firstIndex(of: sampleRate)!

        var sbPrev = [[Double]](repeating: [Double](repeating: 0, count: 576), count: nch)
        var sbCur = sbPrev
        var prevType = BlockType.normal
        var paddingRem = 0

        // Tag frame placeholder.
        // The tag frame needs room for side info + Xing (120 bytes) + LAME extension (36 bytes).
        let tagKbps: Int
        if case .cbr(let k) = config.rate { tagKbps = k } else { tagKbps = 128 }
        let tagMinBytes = 4 + (nch == 1 ? 17 : 32) + 156
        let tagIndex = (Self.bitrates.firstIndex(of: tagKbps)!...14).first {
            144000 * Self.bitrates[$0] / sampleRate >= tagMinBytes
        } ?? 14
        if config.writeTag { writer.writeEmptyFrame(bitrateIndex: tagIndex) }

        for f in 0..<nFrames {
            // 1. Analysis and MDCT for both granules.
            var xr = [[[Double]]](repeating: [[Double]](repeating: [Double](repeating: 0, count: 576), count: nch), count: 2)
            var types = [BlockType](repeating: .normal, count: 2)
            for gr in 0..<2 {
                let g = 2 * f + gr
                let type: BlockType
                if attack(g, energies) { type = .short }
                else if attack(g + 1, energies) { type = prevType == .short ? .short : .start }
                else { type = prevType == .short ? .stop : .normal }
                types[gr] = type
                prevType = type
                if type == .short { stats.shortGranules += 1 }
                for ch in 0..<nch {
                    analyzers[ch].granule(pcm[ch], from: 576 * g - prepend, into: &sbCur[ch])
                    mdct.transform(prev: sbPrev[ch], cur: sbCur[ch], type: type, into: &xr[gr][ch])
                    swap(&sbPrev[ch], &sbCur[ch])
                }
            }

            // 2. Psy model per channel.
            var energy = [[[Double]]](repeating: [], count: 2), xmin = energy
            for gr in 0..<2 {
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
                for gr in 0..<2 {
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
                    for gr in 0..<2 {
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
            var gcs = [[GranuleChannel]](repeating: [GranuleChannel](repeating: GranuleChannel(), count: nch), count: 2)
            let sideBytes = nch == 1 ? 17 : 32
            let resvBytes = writer.reservoirBytes
            var resvBits = 8 * resvBytes
            var bitrateIndex = 0
            var padding = 0

            switch config.rate {
            case .cbr(let kbps):
                bitrateIndex = Self.bitrates.firstIndex(of: kbps)!
                paddingRem += (144000 * kbps) % sampleRate
                if paddingRem >= sampleRate { padding = 1; paddingRem -= sampleRate }
                let slot = 144000 * kbps / sampleRate + padding - 4 - sideBytes
                let meanGr = 8 * slot / 2
                for gr in 0..<2 {
                    var ideal = [Int](repeating: 0, count: nch)
                    for ch in 0..<nch {
                        gcs[gr][ch].type = types[gr]
                        quant.ideal(xr[gr][ch], xmin: xmin[gr][ch], gc: &gcs[gr][ch])
                        ideal[ch] = gcs[gr][ch].bits
                    }
                    let need = ideal.reduce(0, +)
                    let avail = resvBits + meanGr - (gr == 1 ? 8 : 0)
                    let grant = min(need, min(avail, meanGr + Int((gr == 0 ? 0.6 : 1.0) * Double(resvBits))))
                    let over = resvBits + meanGr - need - 8 * FrameWriter.maxReservoir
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
                let maxSlot = 144000 * 320 / sampleRate - 4 - sideBytes
                let maxBits = min(4095, 8 * (maxSlot + resvBytes) / (2 * nch) - 8)
                var total = 0
                for gr in 0..<2 {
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
                bitrateIndex = (1...14).first { 144000 * Self.bitrates[$0] / sampleRate - 4 - sideBytes + resvBytes >= bytes } ?? 14
            }

            // 5. scfsi for granule 1 (long blocks in both granules).
            var scfsi = [[Bool]](repeating: [false, false, false, false], count: nch)
            for ch in 0..<nch where types[0] != .short && types[1] != .short {
                let groups = [0..<6, 6..<11, 11..<16, 16..<21]
                for (gi, r) in groups.enumerated() {
                    scfsi[ch][gi] = r.allSatisfy { gcs[0][ch].sf[$0] == gcs[1][ch].sf[$0] }
                }
                if scfsi[ch].contains(true) {
                    gcs[1][ch].part2Bits = Quantizer.part2(&gcs[1][ch], scfsi: scfsi[ch])
                }
            }

            if debug && f % 20 == 10 {
                for gr in 0..<2 {
                    let d = gcs[gr].map { "gg=\($0.globalGain) sf=\($0.scalefacScale)/\($0.preflag) bits=\($0.part2Bits)+\($0.huff.bits) bv=\($0.huff.bigValues) t=\($0.type.rawValue) max=\($0.ix.max()!)" }
                    FileHandle.standardError.write("f\(f) gr\(gr) br=\(Self.bitrates[bitrateIndex]) resv=\(resvBytes) ms=\(useMS) | \(d.joined(separator: " | "))\n".data(using: .utf8)!)
                }
            }
            writer.writeFrame(bitrateIndex: bitrateIndex, padding: padding, srIndex: srIndex,
                              modeExtension: useMS ? 2 : 0, granules: gcs, scfsi: scfsi, sfbLong: sfbLong)
        }

        stats.frames = nFrames
        stats.seconds = Double(n) / Double(sampleRate)
        var out = writer.output
        if config.writeTag {
            let vbrQuality: Int?
            if case .vbr(let v) = config.rate { vbrQuality = v } else { vbrQuality = nil }
            XingTag.patch(&out, frameOffsets: writer.frameOffsets, nch: nch, sampleRate: sampleRate,
                          vbrQuality: vbrQuality, cbrKbps: tagKbps, lowpass: cutoff,
                          startPad: startPad, endPad: nFrames * 1152 - startPad - n)
        }
        stats.bytes = out.count
        return out
    }
}
