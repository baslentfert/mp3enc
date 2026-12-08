import Foundation

public struct EncoderConfig {
    public enum Mode: String { case jointStereo = "j", stereo = "s", mono = "m" }
    public enum Rate { case cbr(Int), vbr(Int) }

    public var rate: Rate = .vbr(2)
    public var mode: Mode = .jointStereo
    public var lowpass: Double?
    public var writeTag = true
    /// Force the coded sample rate (input is resampled down to it); nil = automatic (DESIGN.md §12).
    public var outRate: Int?

    public init() {}
}

public enum EncoderError: Error, CustomStringConvertible {
    case sampleRate(Int), bitrate(Int, Int), resample(Int, Int), bitrateNeedsMPEG1(Int)

    public var description: String {
        switch self {
        case .sampleRate(let r): return "sample rate \(r) Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)"
        case .bitrate(let b, let r): return "invalid bitrate \(b) kbps at \(r) Hz (MPEG-1: 32…320, MPEG-2 LSF: 8…160)"
        case .resample(let from, let to): return "cannot encode \(from) Hz input at \(to) Hz"
        case .bitrateNeedsMPEG1(let b): return "\(b) kbps needs a sample rate of 32 kHz or more"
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

/// MPEG-1 / MPEG-2 LSF Layer III encoder (DESIGN.md).
public final class MP3Encoder {
    static let bitrates = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]
    /// MPEG-2 LSF (16 / 22.05 / 24 kHz) bitrates.
    static let bitratesLSF = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    /// Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
    /// (22.05 / 24 / 16 kHz). The header field is `index % 3`, the ID bit `index < 3`.
    static let sampleRates = [44100, 48000, 32000, 22050, 24000, 16000]
    static func bitrateTable(lsf: Bool) -> [Int] { lsf ? bitratesLSF : bitrates }
    /// Frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or 72000·kbps/fs (LSF, 576).
    static func frameBytes(kbps: Int, sampleRate: Int, padding: Int, lsf: Bool) -> Int {
        (lsf ? 72000 : 144000) * kbps / sampleRate + padding
    }
    static func sideInfoBytes(nch: Int, lsf: Bool) -> Int {
        lsf ? (nch == 1 ? 9 : 17) : (nch == 1 ? 17 : 32)
    }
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
    /// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
    let lsf: Bool
    let ngr: Int

    public private(set) var stats = EncodeStats()
    let debug = ProcessInfo.processInfo.environment["MP3DEBUG"] != nil

    /// Largest sample magnitude in int16 units (64× full scale, +36 dBFS); NaN becomes 0.
    static let sampleLimit: Float = 2_097_152

    public init(audio: PCMAudio, config: EncoderConfig) throws {
        var cfg = config
        var channels = audio.channels
        // Non-finite or absurdly loud input (±inf in a float WAV) would overflow the quantizer.
        if channels.contains(where: { $0.contains { !(abs($0) <= Self.sampleLimit) } }) {
            channels = channels.map { $0.map { $0.isNaN ? 0 : min(max($0, -Self.sampleLimit), Self.sampleLimit) } }
        }
        if channels.count == 1 {
            cfg.mode = .mono
        } else if cfg.mode == .mono {
            channels = [zip(channels[0], channels[1]).map { ($0 + $1) / 2 }]
        }

        // Coded sample rate and lowpass (DESIGN.md §0, §12); resample down if needed.
        var (rate, lp) = try Self.chooseRate(audio.sampleRate, cfg, codedChannels: channels.count)
        if rate != audio.sampleRate {
            let cutoff = min(lp, 15500 * Double(rate) / 32000)
            let from = audio.sampleRate
            channels = channels.map { Resampler.resample($0, from: from, to: rate, cutoff: cutoff) }
        }
        guard let srIndex = Self.sampleRates.firstIndex(of: rate) else { throw EncoderError.sampleRate(rate) }
        lsf = srIndex >= 3
        ngr = lsf ? 1 : 2
        if case .cbr(let kbps) = cfg.rate, kbps == 0 || !Self.bitrateTable(lsf: lsf).contains(kbps) {
            throw EncoderError.bitrate(kbps, rate)
        }
        switch cfg.rate {
        case .cbr: qualityFactor = pow(10, Tuning.cbrQualityDB / 10)
        case .vbr(let v): qualityFactor = pow(10, (lsf ? Tuning.vbrQualityDBLSF(v) : Tuning.vbrQualityDB(v)) / 10)
        }
        lp = min(lp, 0.98 * Double(rate) / 2)

        self.config = cfg
        pcm = channels
        nch = channels.count
        sampleRate = rate
        sfbLong = Tables.sfbLong[srIndex]
        sfbShort = Tables.sfbShort[srIndex]
        prepend = max(0, Self.decoderDelay - Self.pipelineLag)
        cutoff = lp
    }

    static func defaultLowpass(_ rate: EncoderConfig.Rate, codedChannels: Int) -> Double {
        switch rate {
        case .cbr(let kbps):
            let perCh = kbps / codedChannels
            let table: [(Int, Double)] = [(48, 15000), (56, 15600), (64, 17000), (80, 17500), (96, 18600), (112, 19400), (159, 19700)]
            return table.first(where: { perCh <= $0.0 })?.1 ?? 20500
        case .vbr(let v):
            return [19500, 19000, 18500, 18000, 17500, 16500, 15600, 14800, 12500, 11000][min(max(v, 0), 9)]
        }
    }

    /// MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN.md §12); nil = MPEG-1.
    /// CBR by kbps per channel (stereo: kbps/2) up to `Tuning.lsfKbps`; VBR from `Tuning.lsfVBR` up.
    static func lsfChoice(_ rate: EncoderConfig.Rate, codedChannels: Int) -> (Int, Double)? {
        switch rate {
        case .cbr(let kbps):
            let perCh = codedChannels == 2 ? kbps / 2 : kbps
            if Double(perCh) > Tuning.lsfKbps { return nil }
            switch perCh {
            case ...8: return (16000, 4000)
            case 9...16: return (16000, 5500)
            case 17...24: return (16000, 7000)
            case 25...32: return (22050, 9000)
            default: return (24000, 11000)
            }
        case .vbr(let v):
            if Double(v) < Tuning.lsfVBR { return nil }
            return v >= 9 ? (16000, 7000) : (24000, 11000)
        }
    }

    /// Coded sample rate and lowpass chosen for an input rate (DESIGN.md §0, §12).
    static func chooseRate(_ fsIn: Int, _ cfg: EncoderConfig, codedChannels: Int) throws -> (Int, Double) {
        let lpDefault = defaultLowpass(cfg.rate, codedChannels: codedChannels) * Tuning.lowpassScale
        let lp = cfg.lowpass ?? lpDefault
        if let r = cfg.outRate {
            guard sampleRates.contains(r), r <= fsIn else { throw EncoderError.resample(fsIn, r) }
            return (r, lp)
        }
        guard sampleRates.contains(fsIn) else { throw EncoderError.sampleRate(fsIn) }
        // Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
        if let (r, lsfLp) = lsfChoice(cfg.rate, codedChannels: codedChannels) {
            let lp = cfg.lowpass ?? lsfLp
            if fsIn > r { return (r, lp) }
            if fsIn <= 24000 { return (fsIn, lp) }
        }
        // CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
        if case .cbr(let kbps) = cfg.rate, kbps != 0 {
            let inMPEG1 = bitrates.contains(kbps), inLSF = bitratesLSF.contains(kbps)
            if !inMPEG1 && inLSF && fsIn > 24000 {
                let r = kbps >= 144 ? 24000 : 16000
                return (r, min(lp, 0.98 * Double(r) / 2))
            }
            if !inLSF && inMPEG1 && fsIn < 32000 { throw EncoderError.bitrateNeedsMPEG1(kbps) }
        }
        // Low rates (CBR, and VBR with an equally low lowpass): encode at 32 kHz (finer
        // resolution, less overhead), like LAME.
        if fsIn > 32000 && lp <= Tuning.resampleLowpass { return (32000, lp) }
        return (fsIn, lp)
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
        let spf = 576 * ngr
        let nFrames = (n + prepend + Self.pipelineLag + spf - 1) / spf
        let energies = segmentEnergies(count: 3 * (ngr * nFrames + 1) + 4)
        let rates = Self.bitrateTable(lsf: lsf)
        let sideBytes = Self.sideInfoBytes(nch: nch, lsf: lsf)
        let resvMax = lsf ? FrameWriter.maxReservoirLSF : FrameWriter.maxReservoir

        var analyzers = [PolyphaseAnalyzer](repeating: PolyphaseAnalyzer(), count: nch)
        var mdct = MDCT(sampleRate: sampleRate, sfbShort: sfbShort, cutoff: cutoff)
        // CBR: lower ATH at high rates; VBR: per-level offset (DESIGN.md §5).
        var athOffset = Tuning.athOffsetDB
        switch config.rate {
        case .cbr(let kbps): athOffset = Tuning.athOffset(kbpsPerChannel: Double(kbps) / Double(nch))
        case .vbr(let v): athOffset += Tuning.vbrAthDelta[min(max(v, 0), 9)]
        }
        var psy = PsyModel(sampleRate: sampleRate, sfbLong: sfbLong, sfbShort: sfbShort, channels: nch, athOffset: athOffset)
        let quant = Quantizer(long: psy.long, short: psy.short, sfbLong: sfbLong, lsf: lsf)
        var writer = FrameWriter(sampleRate: sampleRate, channels: nch, mode: config.mode)

        var sbPrev = [[Double]](repeating: [Double](repeating: 0, count: 576), count: nch)
        var sbCur = sbPrev
        var prevType = BlockType.normal
        var paddingRem = 0

        // Tag frame placeholder: CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80).
        // The tag frame needs room for side info + Xing (120 bytes) + LAME extension (36 bytes).
        let tagKbps: Int
        if case .cbr(let k) = config.rate { tagKbps = k } else { tagKbps = rates[9] }
        let tagMinBytes = 4 + sideBytes + 156
        let tagIndex = (rates.firstIndex(of: tagKbps)!...14).first {
            Self.frameBytes(kbps: rates[$0], sampleRate: sampleRate, padding: 0, lsf: lsf) >= tagMinBytes
        } ?? 14
        if config.writeTag { writer.writeEmptyFrame(bitrateIndex: tagIndex) }

        for f in 0..<nFrames {
            // 1. Analysis and MDCT for all granules of the frame.
            var xr = [[[Double]]](repeating: [[Double]](repeating: [Double](repeating: 0, count: 576), count: nch), count: ngr)
            var types = [BlockType](repeating: .normal, count: ngr)
            for gr in 0..<ngr {
                let g = ngr * f + gr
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
                let slot = Self.frameBytes(kbps: kbps, sampleRate: sampleRate, padding: padding, lsf: lsf) - 4 - sideBytes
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
                let maxSlot = Self.frameBytes(kbps: rates[14], sampleRate: sampleRate, padding: 0, lsf: lsf) - 4 - sideBytes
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
                    Self.frameBytes(kbps: rates[$0], sampleRate: sampleRate, padding: 0, lsf: lsf) - 4 - sideBytes + resvBytes >= bytes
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

        stats.frames = nFrames
        stats.seconds = Double(n) / Double(sampleRate)
        var out = writer.output
        if config.writeTag {
            let vbrQuality: Int?
            if case .vbr(let v) = config.rate { vbrQuality = v } else { vbrQuality = nil }
            XingTag.patch(&out, frameOffsets: writer.frameOffsets, sideBytes: sideBytes, sampleRate: sampleRate,
                          vbrQuality: vbrQuality, cbrKbps: tagKbps, lowpass: cutoff,
                          startPad: startPad, endPad: nFrames * spf - startPad - n)
        }
        stats.bytes = out.count
        return out
    }
}
