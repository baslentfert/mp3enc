import Foundation
import MP3Core

func usage() -> Never {
    FileHandle.standardError.write("""
    usage: mp3enc-swift [-b kbps | -V 0-9] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] input output.mp3|output.m4a

      -b kbps     constant bitrate (8 … 320; ≤ 80 kbps codes MPEG-2 LSF at 16–24 kHz)
      -V 0-9      variable bitrate quality, 0 = best (default -V 2)
      -m j|s|m    joint stereo (default), stereo, mono
      --lowpass   lowpass frequency in Hz (default depends on bitrate/quality)
      --resample  coded sample rate in Hz (16000 … 48000, ≤ input; default depends on bitrate)
      --no-tag    no Xing/LAME info frame (no gapless info)
      input       WAV, or anything macOS can decode (FLAC, AIFF, M4A, MP3 …)
      output      .mp3 uses this encoder; .m4a uses Apple's AAC encoder

    """.data(using: .utf8)!)
    exit(2)
}

var config = EncoderConfig()
var quiet = false
var files = [String]()
var args = CommandLine.arguments.dropFirst()
while let a = args.popFirst() {
    switch a {
    case "-b": guard let v = args.popFirst().flatMap(Int.init) else { usage() }; config.rate = .cbr(v)
    case "-V": guard let v = args.popFirst().flatMap(Int.init), (0...9).contains(v) else { usage() }; config.rate = .vbr(v)
    case "-m": guard let v = args.popFirst().flatMap(EncoderConfig.Mode.init(rawValue:)) else { usage() }; config.mode = v
    case "--lowpass": guard let v = args.popFirst().flatMap(Double.init) else { usage() }; config.lowpass = v
    case "--resample": guard let v = args.popFirst().flatMap(Int.init) else { usage() }; config.outRate = v
    case "--no-tag": config.writeTag = false
    case "-q": quiet = true
    case "-h", "--help": usage()
    default: files.append(a)
    }
}
guard files.count == 2 else { usage() }

do {
    let t0 = Date()
    var audio = try AudioIO.load(URL(fileURLWithPath: files[0]))
    let output = URL(fileURLWithPath: files[1])
    let seconds = Double(audio.frameCount) / Double(audio.sampleRate)

    if output.pathExtension.lowercased() == "m4a" {
        if config.mode == .mono && audio.channels.count == 2 {
            audio.channels = [zip(audio.channels[0], audio.channels[1]).map { ($0 + $1) / 2 }]
        }
        var kbps: Int?, quality = 2
        switch config.rate {
        case .cbr(let k): kbps = k
        case .vbr(let v): quality = v
        }
        try AudioIO.writeM4A(audio, to: output, kbps: kbps, quality: quality)
        if !quiet {
            let size = (try? FileManager.default.attributesOfItem(atPath: files[1])[.size] as? Int) ?? 0
            print(String(format: "%@: AAC (Apple), %.1f kbps avg, %.2f s audio, %.1fx realtime",
                         files[1], Double(size) * 8 / seconds / 1000, seconds, seconds / Date().timeIntervalSince(t0)))
        }
        exit(0)
    }

    let encoder = try MP3Encoder(audio: audio, config: config)
    let mp3 = encoder.encode()
    try Data(mp3).write(to: output)
    let s = encoder.stats
    if !quiet {
        print(String(format: "%@: %d frames, %.1f kbps avg, %.2f s audio, %.1fx realtime, MS %d%%, short granules %d",
                     files[1], s.frames, Double(s.bytes) * 8 / s.seconds / 1000, s.seconds,
                     s.seconds / Date().timeIntervalSince(t0),
                     s.frames > 0 ? 100 * s.msFrames / s.frames : 0, s.shortGranules))
    }
} catch {
    FileHandle.standardError.write("error: \(error)\n".data(using: .utf8)!)
    exit(1)
}
