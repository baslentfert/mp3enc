package mp3

// Frame loop: analysis, psy, stereo decision, rate control and stream assembly.

import (
	"fmt"
	"math"
	"os"
	"slices"
	"strconv"
	"strings"
)

// TotalLag is the encoder + decoder delay in samples, measured with a click (DESIGN §9).
const TotalLag = 1057

// 1/√2 (Rust's FRAC_1_SQRT_2).
const frac1Sqrt2 = 0.70710678118654752440084436210484903928483593768847

// Decoder delay that ffmpeg adds to the LAME start padding.
const decoderDelay = 529

// RateMode selects CBR (kbps) or VBR (quality 0..9).
type RateMode struct {
	VBR   bool
	Value uint32
}

func CBR(kbps uint32) RateMode { return RateMode{Value: kbps} }
func VBR(q uint32) RateMode    { return RateMode{VBR: true, Value: q} }

type ChannelMode int

const (
	Joint ChannelMode = iota
	Stereo
	Mono
)

// Config holds the encoder settings.
type Config struct {
	Rate        RateMode
	ChannelMode ChannelMode
	// Lowpass in Hz; nil = default.
	Lowpass  *float64
	WriteTag bool
	// Force the coded sample rate (input is resampled down to it); nil = automatic.
	OutRate *uint32
}

// DefaultConfig is -V 2, joint stereo, with tag.
func DefaultConfig() Config {
	return Config{Rate: VBR(2), ChannelMode: Joint, WriteTag: true}
}

// Encoded is the encoder result.
type Encoded struct {
	Bytes []byte
	// Audio frames (excluding the tag frame).
	Frames  int
	Lowpass float64
	// Coded sample rate.
	SampleRate uint32
}

// VBR ATH offset relative to Tuning.Ath per level.
var vbrAthDelta = [10]float64{-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0}

// VBR quality offset Q_DB per V level (V5..V9 are encoded at 32 kHz / LSF).
var vbrQDB = [10]float64{-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8}

// Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12).
var vbrQDBLSF = [10]float64{-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79}

func defaultLowpass(rate RateMode, nch int) float64 {
	if rate.VBR {
		return [10]float64{19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0}[min(rate.Value, 9)]
	}
	perCh := rate.Value
	if nch == 2 {
		perCh = rate.Value / 2
	}
	switch {
	case perCh <= 48:
		return 15000.0
	case perCh <= 56:
		return 15600.0
	case perCh <= 64:
		return 17000.0
	case perCh <= 80:
		return 17500.0
	case perCh <= 96:
		return 18600.0
	case perCh <= 112:
		return 19400.0
	case perCh <= 159:
		return 19700.0
	}
	return 20500.0
}

// lsfChoice returns the MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12);
// ok = false means MPEG-1.
func lsfChoice(rate RateMode, codedCh int) (uint32, float64, bool) {
	tn := GetTuning()
	if rate.VBR {
		if float64(rate.Value) < tn.LsfVbr {
			return 0, 0, false
		}
		if rate.Value >= 9 {
			return 16000, 7000.0, true
		}
		return 24000, 11000.0, true
	}
	perCh := rate.Value
	if codedCh == 2 {
		perCh = rate.Value / 2
	}
	if float64(perCh) > tn.LsfKbps {
		return 0, 0, false
	}
	switch {
	case perCh <= 8:
		return 16000, 4000.0, true
	case perCh <= 16:
		return 16000, 5500.0, true
	case perCh <= 24:
		return 16000, 7000.0, true
	case perCh <= 32:
		return 22050, 9000.0, true
	}
	return 24000, 11000.0, true
}

func containsNZ(t *[15]uint32, kbps uint32) bool {
	return kbps != 0 && slices.Contains(t[:], kbps)
}

// chooseRate picks the coded sample rate and lowpass for an input rate (DESIGN §0, §12).
func chooseRate(fsIn uint32, cfg *Config, codedCh int) (uint32, float64, error) {
	tn := GetTuning()
	lpDefault := float64(defaultLowpass(cfg.Rate, codedCh) * tn.LpScale)
	lp := lpDefault
	if cfg.Lowpass != nil {
		lp = *cfg.Lowpass
	}
	if cfg.OutRate != nil {
		r := *cfg.OutRate
		if _, ok := sampleRateIndex(r); !ok || r > fsIn {
			return 0, 0, fmt.Errorf("cannot encode %d Hz input at %d Hz", fsIn, r)
		}
		return r, lp, nil
	}
	if _, ok := sampleRateIndex(fsIn); !ok {
		return fsIn, lp, nil // rejected by encodeAt with a clear message
	}
	// Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
	if r, lsfLp, ok := lsfChoice(cfg.Rate, codedCh); ok {
		l := lsfLp
		if cfg.Lowpass != nil {
			l = *cfg.Lowpass
		}
		if fsIn > r {
			return r, l, nil
		}
		if fsIn <= 24000 {
			return fsIn, l, nil
		}
	}
	// CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
	if !cfg.Rate.VBR {
		kbps := cfg.Rate.Value
		inMPEG1 := containsNZ(bitrates(false), kbps)
		inLSF := containsNZ(bitrates(true), kbps)
		if !inMPEG1 && inLSF && fsIn > 24000 {
			r := uint32(16000)
			if kbps >= 144 {
				r = 24000
			}
			return r, minF(lp, float64(0.98*float64(r))/2.0), nil
		}
		if !inLSF && inMPEG1 && fsIn < 32000 {
			return 0, 0, fmt.Errorf("%d kbps needs a sample rate of 32 kHz or more", kbps)
		}
	}
	if fsIn > 32000 && lp <= tn.ResampleLp {
		return 32000, lp, nil
	}
	return fsIn, lp, nil
}

type channelState struct {
	fb     analysis
	prevSb subbands
	psy    psyState
}

// cbrFrames computes CBR frame sizes with the padding accumulator.
type cbrFrames struct {
	kbps, fs, rem uint32
	lsf           bool
}

func (c *cbrFrames) next() bool {
	k := uint32(144000)
	if c.lsf {
		k = 72000
	}
	c.rem += (k * c.kbps) % c.fs
	if c.rem >= c.fs {
		c.rem -= c.fs
		return true
	}
	return false
}

// SampleLimit is the largest sample magnitude in int16 units (64× full scale, +36 dBFS).
// Louder or non-finite input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
const SampleLimit float32 = 2_097_152.0

// sanitize returns audio with NaN mapped to 0 and samples clamped to ±SampleLimit, or audio
// itself when every sample is already within range.
func sanitize(audio *Audio) *Audio {
	clean := true
	for _, c := range audio.Channels {
		for _, s := range c {
			if !(float32(math.Abs(float64(s))) <= SampleLimit) {
				clean = false
			}
		}
	}
	if clean {
		return audio
	}
	chans := make([][]float32, len(audio.Channels))
	for i, c := range audio.Channels {
		out := make([]float32, len(c))
		for j, s := range c {
			switch {
			case s != s:
				out[j] = 0
			case s > SampleLimit:
				out[j] = SampleLimit
			case s < -SampleLimit:
				out[j] = -SampleLimit
			default:
				out[j] = s
			}
		}
		chans[i] = out
	}
	return &Audio{SampleRate: audio.SampleRate, Channels: chans}
}

// Encode encodes audio. Low rates resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate)
// first (finer frequency resolution, less overhead per second).
func Encode(audio *Audio, cfg Config) (*Encoded, error) {
	audio = sanitize(audio)
	codedCh := 2
	if len(audio.Channels) == 1 || cfg.ChannelMode == Mono {
		codedCh = 1
	}
	to, lp, err := chooseRate(audio.SampleRate, &cfg, codedCh)
	if err != nil {
		return nil, err
	}
	cfg.Lowpass = &lp
	if to != audio.SampleRate {
		cutoff := minF(lp, float64(15500.0*float64(to))/32000.0)
		chans := make([][]float32, len(audio.Channels))
		for i, c := range audio.Channels {
			x := make([]float64, len(c))
			for j, s := range c {
				x[j] = float64(s)
			}
			y := resample(x, audio.SampleRate, to, cutoff)
			out := make([]float32, len(y))
			for j, s := range y {
				out[j] = float32(s)
			}
			chans[i] = out
		}
		return encodeAt(&Audio{SampleRate: to, Channels: chans}, &cfg)
	}
	return encodeAt(audio, &cfg)
}

var dbgFrame = func() int {
	v, err := strconv.ParseUint(os.Getenv("MP3_DBG_FRAME"), 10, 64)
	if err != nil {
		return -1
	}
	return int(v)
}()

func dbFmt(v []float64) string {
	parts := make([]string, len(v))
	for i, x := range v {
		parts[i] = fmt.Sprintf("%.1f", 10.0*math.Log10(x+1e-30))
	}
	return strings.Join(parts, " ")
}

func encodeAt(audio *Audio, cfg *Config) (*Encoded, error) {
	tn := GetTuning()
	fs := audio.SampleRate
	sr, ok := sampleRateIndex(fs)
	if !ok {
		return nil, fmt.Errorf("sample rate %d Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000)", fs)
	}
	if len(audio.Channels) == 0 || len(audio.Channels) > 2 {
		return nil, fmt.Errorf("%d channels not supported (1 or 2 only)", len(audio.Channels))
	}
	// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
	lsf := sr >= 3
	ngr := 2
	if lsf {
		ngr = 1
	}
	spf := 576 * ngr
	rates := bitrates(lsf)
	rMax := resvMax
	if lsf {
		rMax = resvMaxLSF
	}
	cbrIndex := -1
	if !cfg.Rate.VBR {
		kbps := cfg.Rate.Value
		for i, b := range rates {
			if b == kbps && b != 0 {
				cbrIndex = i
				break
			}
		}
		if cbrIndex < 0 {
			return nil, fmt.Errorf("invalid bitrate %d kbps at %d Hz", kbps, fs)
		}
	} else if cfg.Rate.Value > 9 {
		return nil, fmt.Errorf("invalid VBR quality %d (0..9)", cfg.Rate.Value)
	}

	// Coded channels in int16 units.
	toF64 := func(c []float32) []float64 {
		out := make([]float64, len(c))
		for i, s := range c {
			out[i] = float64(s)
		}
		return out
	}
	var pcm [][]float64
	var mode Mode
	switch {
	case len(audio.Channels) == 1:
		pcm, mode = [][]float64{toF64(audio.Channels[0])}, ModeMono
	case cfg.ChannelMode == Mono:
		l, r := audio.Channels[0], audio.Channels[1]
		m := make([]float64, min(len(l), len(r)))
		for i := range m {
			m[i] = (float64(l[i]) + float64(r[i])) / 2.0
		}
		pcm, mode = [][]float64{m}, ModeMono
	case cfg.ChannelMode == Stereo:
		pcm, mode = [][]float64{toF64(audio.Channels[0]), toF64(audio.Channels[1])}, ModeStereo
	default:
		pcm, mode = [][]float64{toF64(audio.Channels[0]), toF64(audio.Channels[1])}, ModeJoint
	}
	nch := len(pcm)
	n := len(pcm[0])
	sideBytes := sideInfoBytes(nch, lsf)

	nFrames := (n + TotalLag + spf - 1) / spf
	nGr := ngr * nFrames
	startPad := TotalLag - decoderDelay
	endPad := nFrames*spf - startPad - n

	attacks := detectAttacks(pcm, nGr+1)
	types := blockTypes(attacks, nGr)

	var lowpass float64
	if cfg.Lowpass != nil {
		lowpass = *cfg.Lowpass
	} else {
		lowpass = float64(defaultLowpass(cfg.Rate, nch) * tn.LpScale)
	}
	lowpass = minF(lowpass, float64(0.98*float64(fs))/2.0)
	lays := newLayouts(sr, fs)
	md := newMdct(fs, lowpass, lays.sfbShort)
	var qDB, ath float64
	if !cfg.Rate.VBR {
		qDB = tn.CbrQ
		ath = tn.AthAt(float64(cfg.Rate.Value) / float64(nch))
	} else {
		v := cfg.Rate.Value
		if lsf {
			qDB = vbrQDBLSF[v] + tn.VbrBase + 15.5 + tn.LsfQ
		} else {
			qDB = vbrQDB[v] + tn.VbrBase + 15.5
		}
		// CBR: the ATH drops at high rates. VBR: a per-level offset.
		ath = tn.Ath + vbrAthDelta[v]
	}
	psy := newPsy(lays, qDB, ath)

	// Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
	tagIndex := -1
	if cfg.WriteTag {
		i := cbrIndex
		if i < 0 {
			i = 9
		}
		for frameBytes(rates[i], fs, false, lsf) < 4+sideBytes+tagBytes {
			i++
		}
		tagIndex = i
	}
	tagLen := 0
	if tagIndex >= 0 {
		tagLen = frameBytes(rates[tagIndex], fs, false, lsf)
	}

	writer := newStreamWriter(tagLen, rMax)
	chans := make([]channelState, nch)
	var cbr *cbrFrames
	if cbrIndex >= 0 {
		cbr = &cbrFrames{kbps: rates[cbrIndex], fs: fs, lsf: lsf}
	}
	minKbps := uint32(math.MaxUint32)

	const scale = 1.0 / 32768.0
	pcmBuf := make([]float64, 576)
	var xr, xrMS [2][2][576]float64 // [gr][ch]
	var qpool [2]quantizer          // per channel, reused
	var cpool [2][2]coded           // [gr][ch], reused (frames are written before the next one)
	for k := 0; k < nFrames; k++ {
		// Analysis and psychoacoustics for all granules of the frame.
		var stats [2][]bandStats
		var bt [2]uint8
		for gr := 0; gr < ngr; gr++ {
			g := ngr*k + gr
			bt[gr] = types[g]
			for ch := range chans {
				st := &chans[ch]
				src := pcm[ch]
				for i := range pcmBuf {
					if j := 576*g + i; j < len(src) {
						pcmBuf[i] = float64(src[j] * scale)
					} else {
						pcmBuf[i] = 0.0
					}
				}
				var sb subbands
				st.fb.granule(pcmBuf, &sb)
				md.transform(&st.prevSb, &sb, bt[gr], &xr[gr][ch])
				st.prevSb = sb
				stats[gr] = append(stats[gr], psy.analyze(&st.psy, lays.forBlock(bt[gr]), &xr[gr][ch]))
				if dbgFrame == k {
					s := stats[gr][len(stats[gr])-1]
					fmt.Fprintf(os.Stderr, "gr%d ch%d bt%d\n  en   %s\n  xmin %s\n", gr, ch, bt[gr], dbFmt(s.en), dbFmt(s.xmin))
				}
			}
		}

		// Stereo decision (per frame).
		ms := false
		if mode == ModeJoint {
			peLR, peMS := 0.0, 0.0
			var xminMS [2][]float64
			for gr := 0; gr < ngr; gr++ {
				l := lays.forBlock(bt[gr])
				sl, sr := stats[gr][0], stats[gr][1]
				xminMS[gr] = make([]float64, len(sl.xmin))
				for i := range sl.xmin {
					xminMS[gr][i] = minF(sl.xmin[i], sr.xmin[i])
				}
				for i := 0; i < 576; i++ {
					a, b := xr[gr][0][i], xr[gr][1][i]
					xrMS[gr][0][i] = float64((a + b) * frac1Sqrt2)
					xrMS[gr][1][i] = float64((a - b) * frac1Sqrt2)
				}
				for ch := 0; ch < 2; ch++ {
					peLR += perceptualEntropy(l, stats[gr][ch].en, stats[gr][ch].xmin)
					en := bandEnergies(l, &xrMS[gr][ch])
					peMS += perceptualEntropy(l, en, xminMS[gr])
				}
			}
			if peMS < float64(tn.MsBias*peLR) {
				ms = true
				for gr := 0; gr < ngr; gr++ {
					xr[gr] = xrMS[gr]
					for ch := range stats[gr] {
						stats[gr][ch].xmin = slices.Clone(xminMS[gr])
					}
				}
			}
		}

		// Rate control.
		r := writer.available()
		coded := make([][]*coded, ngr)
		var bitrateIndex, slot int
		var padding bool
		if cbr != nil {
			padding = cbr.next()
			bitrateIndex = cbrIndex
			slot = frameBytes(cbr.kbps, fs, padding, lsf) - 4 - sideBytes
			meanGr := int64(8*slot) / int64(ngr)
			resvBits := int64(8 * r)
			for gr := 0; gr < ngr; gr++ {
				last := gr+1 == ngr
				l := lays.forBlock(bt[gr])
				qs := []*quantizer{&qpool[0], &qpool[1]}[:nch]
				ideal := make([]params, nch)
				idealBits := make([]int64, nch)
				var need int64
				for ch := 0; ch < nch; ch++ {
					qs[ch].reset(l, bt[gr], &lays.sfbLong, &xr[gr][ch], stats[gr][ch].xmin)
					ideal[ch] = qs[ch].ideal()
					b, _ := qs[ch].bits(&ideal[ch])
					idealBits[ch] = int64(b)
					need += int64(b)
				}
				factor := tn.ResvFrac
				var keep int64
				if last {
					factor, keep = 1.0, 8
				}
				// The last granule keeps 8 bits back for the byte padding at the end of the frame.
				grant := min(need, meanGr+int64(satI64(float64(factor*float64(resvBits))))-keep)
				budgets := make([]int64, nch)
				for ch := range budgets {
					b := idealBits[ch]
					if need > grant {
						b = grant * b / max(need, 1)
					}
					budgets[ch] = min(b, 4095)
				}
				over := resvBits + meanGr - need - 8*int64(rMax)
				var used int64
				for ch, q := range qs {
					p, b := &ideal[ch], idealBits[ch]
					var fp params
					switch {
					case b > budgets[ch]:
						f := q.fit(p, uint32(budgets[ch]))
						fp = q.outerLoop(&f, uint32(budgets[ch]))
					case over > 0:
						fp = q.fill(p, uint32(min(b+over/int64(nch), 4095)))
					default:
						fp = *p
					}
					c := q.finish(&fp, &cpool[gr][ch])
					if dbgFrame == k {
						fmt.Fprintf(os.Stderr, "RC gr%d ch%d resv=%d need=%d grant=%d over=%d ideal_gg=%d ideal_bits=%d budget=%d final_gg=%d bits=%d sf=%v\n",
							gr, ch, resvBits, need, grant, over, ideal[ch].gg, idealBits[ch], budgets[ch], fp.gg, c.part23Length(), fp.sf[:21])
					}
					used += int64(c.part23Length())
					coded[gr] = append(coded[gr], c)
				}
				resvBits += meanGr - used
			}
			if !lsf {
				applyScfsi(coded)
			}
		} else {
			sMax := frameBytes(rates[14], fs, false, lsf) - 4 - sideBytes
			maxBits := uint32(min(8*(sMax+r)/(ngr*nch), 4095))
			for gr := 0; gr < ngr; gr++ {
				l := lays.forBlock(bt[gr])
				for ch := 0; ch < nch; ch++ {
					q := &qpool[ch]
					q.reset(l, bt[gr], &lays.sfbLong, &xr[gr][ch], stats[gr][ch].xmin)
					ideal := q.ideal()
					p := q.fit(&ideal, maxBits)
					// Outer loop only when the budget forced a coarser gain than the ideal.
					if p.gg != ideal.gg {
						p = q.outerLoop(&p, maxBits)
					}
					coded[gr] = append(coded[gr], q.finish(&p, &cpool[gr][ch]))
				}
			}
			if !lsf {
				applyScfsi(coded)
			}
			bits := 0
			for _, g := range coded {
				for _, c := range g {
					bits += int(c.part23Length())
				}
			}
			bytes := (bits + 7) / 8
			bitrateIndex = -1
			for i := 1; i <= 14; i++ {
				if frameBytes(rates[i], fs, false, lsf)-4-sideBytes+r >= bytes {
					bitrateIndex = i
					break
				}
			}
			if bitrateIndex < 0 {
				panic("frame exceeds the largest bitrate")
			}
			padding = false
			slot = frameBytes(rates[bitrateIndex], fs, false, lsf) - 4 - sideBytes
			minKbps = min(minKbps, rates[bitrateIndex])
		}

		modeExt := uint32(0)
		if ms {
			modeExt = 2
		}
		h := header(bitrateIndex, sr, padding, mode, modeExt)
		head := append(h[:], sideInfo(r, coded)...)
		main := mainData(coded)
		writer.pushFrame(head, main, slot)
	}

	bytes := writer.out
	if tagIndex >= 0 {
		total := len(bytes)
		h := header(tagIndex, sr, false, mode, 0)
		copy(bytes[:4], h[:])
		info := tagInfo{
			vbr:        cbrIndex < 0,
			frames:     uint32(nFrames),
			bytes:      uint32(total),
			toc:        makeTOC(writer.frameOffsets, total),
			lowpassHz:  lowpass,
			encDelay:   uint32(startPad),
			padding:    uint32(endPad),
			sampleRate: fs,
			musicCRC:   crc16ARC(bytes[tagLen:]),
		}
		if cfg.Rate.VBR {
			info.quality = cfg.Rate.Value * 10
			info.bitrate = min(minKbps, 320)
		} else {
			info.bitrate = cfg.Rate.Value
		}
		writeTag(bytes[:tagLen], sideBytes, &info)
	}
	return &Encoded{Bytes: bytes, Frames: nFrames, Lowpass: lowpass, SampleRate: fs}, nil
}

// applyScfsi sets scfsi for granule 1 of every channel (MPEG-1 only; after quantization,
// saved bits stay unused).
func applyScfsi(c [][]*coded) {
	for ch := range c[1] {
		c[1][ch].applyScfsi(c[0][ch])
	}
}

// satI64 converts like Rust's `as i64`.
func satI64(x float64) int64 {
	switch {
	case x != x:
		return 0
	case x >= 9.223372036854775807e18:
		return math.MaxInt64
	case x <= -9.223372036854775808e18:
		return math.MinInt64
	}
	return int64(x)
}
