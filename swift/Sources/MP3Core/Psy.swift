import Foundation

/// Band partition of one granule's xr[576], shared by the psy model and the quantizer.
/// Long: 22 bands (sfb 0..20 + tail). Short: 39 bands, index 3·b + w (bitstream order).
struct BandLayout {
    let start: [Int]
    let end: [Int]
    /// Short blocks: window of each band (long: 0).
    let window: [Int]
    /// Frequency-domain line range of each band (long: 0..576, short: 0..192).
    let lines: [Range<Int>]
    /// xr range of the contiguous neighbourhood a band may look into for tonality.
    let windowStart: [Int]
    let windowEnd: [Int]
    let bark: [Double]
    /// Absolute threshold of hearing as band noise energy.
    let ath: [Double]
    /// spread[b] = [(masker j, linear spreading weight)], same window only.
    let spread: [[(Int, Double)]]
    /// Allowed-noise tilt factor 10^(tilt·(z − 10)/10).
    let tilt: [Double]
    /// 1 / Σ spreading weights, so a flat spectrum is not over-masked (ISO model 2 renormalization).
    let spreadNorm: [Double]

    var count: Int { start.count }

    static func bark(_ f: Double) -> Double { 13 * atan(0.00076 * f) + 3.5 * atan((f / 7500) * (f / 7500)) }

    static func athDB(_ hz: Double) -> Double {
        let f = max(hz, 20) / 1000
        return 3.64 * pow(f, -0.8) - 6.5 * exp(-0.6 * (f - 3.3) * (f - 3.3)) + 0.001 * pow(f, 4)
    }

    static func spreadDB(_ dz: Double) -> Double {
        let x = dz + 0.474
        return 15.81 + 7.5 * x - 17.5 * (1 + x * x).squareRoot()
    }

    /// `lines`: per band, the frequency-domain line range (long: 0..576, short: 0..192).
    private init(start: [Int], end: [Int], window: [Int], lines: [Range<Int>], lineCount: Int, sampleRate: Int, athOffset: Double) {
        self.start = start
        self.end = end
        self.window = window
        self.lines = lines
        // Long: whole spectrum. Short (bitstream order): only the band itself is contiguous.
        windowStart = lineCount == 576 ? Array(repeating: 0, count: start.count) : start
        windowEnd = lineCount == 576 ? Array(repeating: 576, count: start.count) : end
        let hzPerLine = Double(sampleRate) / 2 / Double(lineCount)
        var bark = [Double](), ath = [Double]()
        for r in lines {
            let center = (Double(r.lowerBound + r.upperBound) / 2) * hzPerLine
            bark.append(Self.bark(center))
            var minAth = Double.infinity
            for i in r { minAth = min(minAth, Self.athDB((Double(i) + 0.5) * hzPerLine)) }
            ath.append(Double(r.count) * pow(10, (minAth + athOffset) / 10))
        }
        self.bark = bark
        self.ath = ath
        spread = (0..<start.count).map { b in
            (0..<start.count).compactMap { j -> (Int, Double)? in
                guard window[j] == window[b] else { return nil }
                let db = Self.spreadDB(bark[b] - bark[j])
                return db < -60 ? nil : (j, pow(10, db / 10))
            }
        }
        tilt = bark.map { pow(10, Tuning.tiltDBPerBark * ($0 - 10) / 10) }
        spreadNorm = spread.map { 1 / $0.reduce(0) { $0 + $1.1 } }
    }

    static func long(sfb: [Int], sampleRate: Int, athOffset: Double) -> BandLayout {
        let lines = (0..<22).map { sfb[$0]..<sfb[$0 + 1] }
        return BandLayout(start: lines.map(\.lowerBound), end: lines.map(\.upperBound),
                          window: Array(repeating: 0, count: 22), lines: lines, lineCount: 576, sampleRate: sampleRate, athOffset: athOffset)
    }

    static func short(sfb: [Int], sampleRate: Int, athOffset: Double) -> BandLayout {
        var start = [Int](), end = [Int](), window = [Int](), lines = [Range<Int>]()
        for b in 0..<13 {
            let width = sfb[b + 1] - sfb[b]
            for w in 0..<3 {
                start.append(3 * sfb[b] + w * width)
                end.append(3 * sfb[b] + (w + 1) * width)
                window.append(w)
                lines.append(sfb[b]..<sfb[b + 1])
            }
        }
        return BandLayout(start: start, end: end, window: window, lines: lines, lineCount: 192, sampleRate: sampleRate, athOffset: athOffset)
    }
}

/// MDCT-domain psychoacoustic model (DESIGN.md §5).
struct PsyModel {
    let long: BandLayout
    let short: BandLayout
    /// Previous long-block thresholds per channel, for pre-echo control.
    private var prevThr: [[Double]?]
    /// Last short window's thresholds per channel (13 bands) when the previous granule was short.
    private var prevShortThr: [[Double]?]

    init(sampleRate: Int, sfbLong: [Int], sfbShort: [Int], channels: Int, athOffset: Double = Tuning.athOffsetDB) {
        long = .long(sfb: sfbLong, sampleRate: sampleRate, athOffset: athOffset)
        short = .short(sfb: sfbShort, sampleRate: sampleRate, athOffset: athOffset)
        prevThr = Array(repeating: nil, count: channels)
        prevShortThr = Array(repeating: nil, count: channels)
    }

    /// Returns band energies and allowed noise (before the quality factor is applied) for one channel.
    mutating func analyze(_ xr: [Double], type: BlockType, channel: Int) -> (energy: [Double], xmin: [Double]) {
        let layout = type == .short ? short : long
        let n = layout.count
        var en = [Double](repeating: 0, count: n)
        var masker = [Double](repeating: 0, count: n)
        for b in 0..<n {
            var sum = 0.0
            for i in layout.start[b]..<layout.end[b] { sum += xr[i] * xr[i] }
            en[b] = sum
        }
        for b in 0..<n {
            // Tonality from the spectral flatness of a neighbourhood of at least ±8 lines (same
            // window), so the leakage skirt of a tone counts as tonal rather than as noise.
            let a = layout.start[b], e = layout.end[b]
            let ext = max(Tuning.tonalityExtLines, e - a)
            let lo = max(a - ext, layout.windowStart[b]), hi = min(e + ext, layout.windowEnd[b])
            var sum = 0.0, logSum = 0.0
            for i in lo..<hi {
                let p = xr[i] * xr[i] + 1e-14
                sum += p
                logSum += log(p)
            }
            let width = Double(hi - lo)
            let sfm = 10 * log10(exp(logSum / width) / (sum / width))
            let tonality = type == .short ? 0 : min(max((-sfm - Tuning.tonalityLowDB) / Tuning.tonalityRangeDB, 0), 1)
            let offsetDB = tonality * max(Tuning.toneMaskOffsetDB, Tuning.toneMaskBarkDB + layout.bark[b]) + (1 - tonality) * Tuning.noiseMaskOffsetDB
            masker[b] = en[b] * pow(10, -offsetDB / 10)
        }
        var thr = [Double](repeating: 0, count: n)
        for b in 0..<n {
            var t = 0.0
            for (j, w) in layout.spread[b] { t += masker[j] * w }
            thr[b] = t * layout.spreadNorm[b]
        }
        if type == .short {
            // Pre-echo control across short windows: a window's threshold may rise at most shortPreEchoRatio
            // above the window before it (window 0: the previous granule), but never below
            // energy·10^(-maxSNR/10) so a short granule is not starved.
            let floorFactor = pow(10, -Tuning.shortMaxSNRDB / 10)
            for sb in 0..<13 {
                var before: Double
                if let last = prevShortThr[channel] {
                    before = last[sb]
                } else if let prev = prevThr[channel] {
                    // Long threshold density mapped onto this short band; short-block lines
                    // carry 3x the energy of long-block lines for the same signal.
                    let s0 = short.lines[3 * sb].lowerBound, s1 = short.lines[3 * sb].upperBound
                    let center = 3 * (s0 + s1) / 2
                    let lb = (0..<22).first { long.end[$0] > center } ?? 21
                    before = 3 * prev[lb] / Double(long.end[lb] - long.start[lb]) * Double(s1 - s0)
                } else {
                    before = .infinity
                }
                for w in 0..<3 {
                    let b = 3 * sb + w
                    thr[b] = max(min(thr[b], Tuning.shortPreEchoRatio * before), en[b] * floorFactor)
                    before = thr[b]
                }
            }
            prevShortThr[channel] = (0..<13).map { thr[3 * $0 + 2] }
            prevThr[channel] = nil
        } else {
            prevShortThr[channel] = nil
            if let prev = prevThr[channel] {
                // Previous threshold floored at the ATH: digital silence would otherwise pin it at 0.
                for b in 0..<n { thr[b] = min(thr[b], Tuning.longPreEchoRatio * max(prev[b], layout.ath[b])) }
            }
            prevThr[channel] = thr
        }
        let xmin = (0..<n).map { max(thr[$0] * layout.tilt[$0], layout.ath[$0]) }
        return (en, xmin)
    }

    /// Perceptual entropy estimate in bits.
    static func perceptualEntropy(_ layout: BandLayout, energy: [Double], xmin: [Double]) -> Double {
        var pe = 0.0
        for b in 0..<layout.count where energy[b] > xmin[b] {
            pe += Double(layout.end[b] - layout.start[b]) * 0.5 * log2(energy[b] / xmin[b])
        }
        return pe
    }
}

/// Perceptual tuning (DESIGN.md §5/§12). Tuned on PEAQ ODG over EBU SQAM with tools/tune.py
/// (CBR 96 + 128 kbps); identical to rust/src/tuning.rs defaults.
public enum Tuning {
    static let athOffsetDB = -106.0
    /// CBR only: the ATH offset falls linearly from athOffsetDB at athLowKbps per channel to
    /// athHighDB at athHighKbps per channel (spare bits go to quiet high bands).
    static let athHighDB = -160.0
    static let athLowKbps = 48.0
    static let athHighKbps = 64.0
    static func athOffset(kbpsPerChannel k: Double) -> Double {
        let t = min(1, max(0, (k - athLowKbps) / (athHighKbps - athLowKbps)))
        return athOffsetDB + t * (athHighDB - athOffsetDB)
    }
    /// Tone-masking offset max(tmn, tmnBark + z), noise-masking offset.
    static let toneMaskOffsetDB = 30.8
    static let toneMaskBarkDB = 12.5
    static let noiseMaskOffsetDB = 13.125
    /// Tonality = clamp((−sfm − tonalityLowDB) / tonalityRangeDB, 0, 1) over band ± max(W, tonalityExtLines).
    static let tonalityLowDB = 5.4
    static let tonalityRangeDB = 27.6
    static let tonalityExtLines = 27
    static let longPreEchoRatio = 2.25
    static let shortPreEchoRatio = 3.9
    static let shortMaxSNRDB = 27.6
    static let attackRatio = 2.0
    static let attackFloor = 192.0 * 40 * 40
    static let tailSlack = 8
    /// MS is used when PE_MS < msBias · PE_LR.
    static let msBias = 1.25
    static let cbrQualityDB = -6.972
    static let lowpassScale = 1.024
    /// Allowed-noise tilt, dB per bark relative to bark 10.
    static let tiltDBPerBark = 0.95
    /// Outer-loop iterations after a budget fit (DESIGN.md §7).
    static let outerIterations = 8
    /// CBR encodes at 32 kHz when the lowpass is at or below this (Hz).
    static let resampleLowpass = 17500.0
    /// VBR quality offset per V level, calibrated so each level's bitrate on the SQAM holdout
    /// matches LAME's (V5…V9 are encoded at 32 kHz).
    /// VBR ATH offset relative to athOffsetDB per level (lower at V0–V2; DESIGN.md §5).
    static let vbrAthDelta = [-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
    static let vbrQualityTable = [-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8]
    static func vbrQualityDB(_ v: Int) -> Double { vbrQualityTable[min(max(v, 0), 9)] }
    /// VBR quality offset when the level is coded as MPEG-2 LSF (DESIGN.md §12); V6…V9 calibrated
    /// to LAME's bitrates, V0…V5 (only when forced) copies of the MPEG-1 values.
    static let vbrQualityTableLSF = [-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79]
    static func vbrQualityDBLSF(_ v: Int) -> Double { vbrQualityTableLSF[min(max(v, 0), 9)] }
    /// CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables).
    static let lsfKbps = 40.0
    /// VBR encodes as MPEG-2 LSF from this V level up (10 disables).
    static let lsfVBR = 6.0
}
