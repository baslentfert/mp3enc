import AVFoundation
import MP3Core

/// macOS-only conveniences around the core encoder: decode any input AVFoundation can read
/// (resampling to an MPEG rate if needed) and write AAC (.m4a) with Apple's encoder.
enum AudioIO {
    enum IOError: Error, CustomStringConvertible {
        case convert(String)
        var description: String { if case .convert(let s) = self { return s }; return "" }
    }

    /// Sample rates the encoder takes as-is: MPEG-1, MPEG-2 LSF and MPEG-2.5.
    static let mpegRates = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000]

    /// WAV at an MPEG rate goes through the built-in reader; everything else via AVFoundation.
    static func load(_ url: URL) throws -> PCMAudio {
        if let pcm = try? WavReader.read(url: url), mpegRates.contains(pcm.sampleRate) {
            return pcm
        }
        let file = try AVAudioFile(forReading: url)
        let inRate = Int(file.processingFormat.sampleRate)
        let channels = min(Int(file.processingFormat.channelCount), 2)
        let outRate = mpegRates.contains(inRate) ? inRate : (inRate % 8000 == 0 ? 48000 : 44100)
        guard let outFormat = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(outRate),
                                            channels: AVAudioChannelCount(channels), interleaved: false),
              let converter = AVAudioConverter(from: file.processingFormat, to: outFormat) else {
            throw IOError.convert("cannot convert \(url.lastPathComponent)")
        }
        converter.sampleRateConverterQuality = AVAudioQuality.max.rawValue
        if file.processingFormat.channelCount > 2 { converter.downmix = true }

        var out = [[Float]](repeating: [], count: channels)
        let chunk: AVAudioFrameCount = 32768
        var inputDone = false
        while true {
            guard let buffer = AVAudioPCMBuffer(pcmFormat: outFormat, frameCapacity: chunk) else { break }
            var error: NSError?
            let status = converter.convert(to: buffer, error: &error) { _, outStatus in
                if inputDone { outStatus.pointee = .endOfStream; return nil }
                guard let inBuf = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: chunk),
                      (try? file.read(into: inBuf)) != nil, inBuf.frameLength > 0 else {
                    inputDone = true
                    outStatus.pointee = .endOfStream
                    return nil
                }
                outStatus.pointee = .haveData
                return inBuf
            }
            if let error { throw error }
            let n = Int(buffer.frameLength)
            for c in 0..<channels {
                out[c].append(contentsOf: UnsafeBufferPointer(start: buffer.floatChannelData![c], count: n).map { $0 * 32768 })
            }
            if status == .endOfStream || status == .error || n == 0 { break }
        }
        return PCMAudio(sampleRate: outRate, channels: out)
    }

    /// AAC in an MPEG-4 container using Apple's encoder. `kbps` nil = VBR at `quality` (0 best … 9).
    static func writeM4A(_ pcm: PCMAudio, to url: URL, kbps: Int?, quality: Int) throws {
        let channels = pcm.channels.count
        var settings: [String: Any] = [
            AVFormatIDKey: kAudioFormatMPEG4AAC,
            AVSampleRateKey: pcm.sampleRate,
            AVNumberOfChannelsKey: channels,
        ]
        if let kbps {
            settings[AVEncoderBitRateKey] = kbps * 1000
            settings[AVEncoderBitRateStrategyKey] = AVAudioBitRateStrategy_Constant
        } else {
            settings[AVEncoderBitRateStrategyKey] = AVAudioBitRateStrategy_Variable
            let q: [AVAudioQuality] = [.max, .max, .high, .high, .medium, .medium, .low, .low, .min, .min]
            settings[AVEncoderAudioQualityForVBRKey] = q[min(max(quality, 0), 9)].rawValue
        }
        try? FileManager.default.removeItem(at: url)
        let file = try AVAudioFile(forWriting: url, settings: settings, commonFormat: .pcmFormatFloat32, interleaved: false)
        let chunk = 32768
        var pos = 0
        while pos < pcm.frameCount {
            let n = min(chunk, pcm.frameCount - pos)
            guard let buffer = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: AVAudioFrameCount(n)) else { break }
            buffer.frameLength = AVAudioFrameCount(n)
            for c in 0..<channels {
                let dst = buffer.floatChannelData![c]
                pcm.channels[c].withUnsafeBufferPointer { src in
                    for i in 0..<n { dst[i] = src[pos + i] / 32768 }
                }
            }
            try file.write(from: buffer)
            pos += n
        }
    }
}
