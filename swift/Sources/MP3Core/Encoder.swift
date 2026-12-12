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
        case .sampleRate(let r): return "sample rate \(r) Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000; MPEG-2.5: 8000, 11025, 12000)"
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
    /// MPEG-2 LSF (16 / 22.05 / 24 kHz) and MPEG-2.5 (8 / 11.025 / 12 kHz) bitrates.
    static let bitratesLSF = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    /// Table index of a sample rate: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF
    /// (22.05 / 24 / 16 kHz), 6..8 MPEG-2.5 (11.025 / 12 / 8 kHz, coded like LSF). The header
    /// field is `index % 3`, the version bits `[3, 2, 0][index / 3]`.
    static let sampleRates = [44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000]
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

    /// Largest sample magnitude in int16 units (64× full scale, +36 dBFS); NaN becomes 0.
    static let sampleLimit: Float = 2_097_152

    let audio: PCMAudio
    let stream: MP3StreamEncoder
    public var stats: EncodeStats { stream.stats }
    var sampleRate: Int { stream.sampleRate }
    var cutoff: Double { stream.cutoff }

    public init(audio: PCMAudio, config: EncoderConfig) throws {
        stream = try MP3StreamEncoder(sampleRate: audio.sampleRate, channels: audio.channels.count, config: config)
        self.audio = audio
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

    /// Encodes the whole signal, Xing/LAME tag frame included (once per encoder).
    public func encode() -> [UInt8] {
        var out = stream.encode(audio.channels)
        out += stream.finish()
        if let tag = stream.tagFrame() { out.replaceSubrange(0..<tag.count, with: tag) }
        return out
    }
}
