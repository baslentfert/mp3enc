package mp3

// Streaming encoder (DESIGN §9, "Streaming"): the frame loop keeps its state between calls
// and works on a sliding PCM buffer, so memory stays a few frames of PCM plus one offset per
// frame for the Xing seek table. Encode is a wrapper around it (same bytes).

import (
	"fmt"
	"math"
	"os"
	"slices"
)

// Input is processed in pieces of at most this many samples, so the buffers stay small
// however much is passed at once.
const streamChunk = 1 << 16

// StreamStats describes a stream encoder's progress.
type StreamStats struct {
	// Audio frames encoded so far (excluding the tag frame).
	Frames int
	// Bytes returned so far by Encode and Finish (including the tag placeholder).
	Bytes int
	// Samples per channel received so far, at the coded sample rate.
	Samples int
	// Coded sample rate and lowpass (Hz).
	SampleRate uint32
	Lowpass    float64
}

// StreamEncoder encodes PCM given in pieces of any length and returns the MP3 bytes as soon
// as they are final. The output is byte-identical to Encode on the whole signal.
//
// With Config.WriteTag the stream starts with an empty frame; after Finish, TagFrame returns
// the Xing/Info frame of the same size to write over it.
type StreamEncoder struct {
	cfg       Config
	tn        *Tuning
	fs        uint32
	sr        int
	lsf       bool
	ngr       int
	nch       int
	inCh      int
	mode      Mode
	rates     *[15]uint32
	rMax      int
	cbrIndex  int
	sideBytes int
	lowpass   float64
	lays      *layouts
	md        *mdct
	psy       *psyModel
	writer    *streamWriter
	chans     []channelState
	cbr       *cbrFrames
	minKbps   uint32

	// Tag frame placeholder (header + zeros); nil without tag.
	tagIndex       int
	tagPlaceholder []byte

	// One resampler per input channel (nil: no resampling).
	resamplers []*resampler
	// Coded-rate PCM (int16 units) from absolute sample bufBase on; avail samples received.
	buf     [][]float64
	bufBase int
	avail   int
	// Attack-detection segment energies from segment eBase on, per channel.
	energies [][]float64
	eBase    int
	// Total audio frames; -1 until Finish.
	nFrames    int
	framesDone int
	prevType   uint8

	pcmBuf   [576]float64
	xr, xrMS [2][2][576]float64 // [gr][ch]
	qpool    [2]quantizer       // per channel, reused
	cpool    [2][2]coded        // [gr][ch], reused (frames are written before the next one)

	emitted  int
	musicCRC uint16
	finished bool
}

// NewStreamEncoder creates a stream encoder for input at sampleRate Hz with channels (1 or 2)
// channels. Rate choice, resampling, MPEG-2 LSF and errors are as for Encode.
func NewStreamEncoder(sampleRate uint32, channels int, cfg Config) (*StreamEncoder, error) {
	tn := GetTuning()
	codedCh := 2
	if channels == 1 || cfg.ChannelMode == Mono {
		codedCh = 1
	}
	fs, lp, err := chooseRate(sampleRate, &cfg, codedCh)
	if err != nil {
		return nil, err
	}
	sr, ok := sampleRateIndex(fs)
	if !ok {
		return nil, fmt.Errorf("sample rate %d Hz not supported (MPEG-1: 32000, 44100, 48000; MPEG-2: 16000, 22050, 24000; MPEG-2.5: 8000, 11025, 12000)", fs)
	}
	if channels <= 0 || channels > 2 {
		return nil, fmt.Errorf("%d channels not supported (1 or 2 only)", channels)
	}
	// MPEG-2 LSF: one granule per frame, 8-bit main_data_begin, own bitrate table.
	lsf := sr >= 3
	ngr := 2
	if lsf {
		ngr = 1
	}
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

	e := &StreamEncoder{
		cfg: cfg, tn: tn, fs: fs, sr: sr, lsf: lsf, ngr: ngr, inCh: channels,
		rates: rates, rMax: rMax, cbrIndex: cbrIndex, tagIndex: -1, nFrames: -1,
		minKbps: math.MaxUint32,
	}
	switch {
	case channels == 1 || cfg.ChannelMode == Mono:
		e.nch, e.mode = 1, ModeMono
	case cfg.ChannelMode == Stereo:
		e.nch, e.mode = 2, ModeStereo
	default:
		e.nch, e.mode = 2, ModeJoint
	}
	nch := e.nch
	if fs != sampleRate {
		// Each input channel is resampled (a mono downmix follows, as in the batch encoder).
		cutoff := minF(lp, float64(15500.0*float64(fs))/32000.0)
		e.resamplers = make([]*resampler, channels)
		for i := range e.resamplers {
			e.resamplers[i] = newResampler(sampleRate, fs, cutoff)
		}
	}
	e.sideBytes = sideInfoBytes(nch, lsf)
	e.lowpass = minF(lp, float64(0.98*float64(fs))/2.0)
	e.lays = newLayouts(sr, fs)
	e.md = newMdct(fs, e.lowpass, e.lays.sfbShort)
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
	e.psy = newPsy(e.lays, qDB, ath)

	// Tag frame (frame 0): CBR uses the stream bitrate, VBR index 9 (128 kbps, LSF 80); grow if too small.
	if cfg.WriteTag {
		i := cbrIndex
		if i < 0 {
			i = 9
		}
		for frameBytes(rates[i], fs, false, lsf) < 4+e.sideBytes+tagBytes {
			i++
		}
		e.tagIndex = i
		e.tagPlaceholder = make([]byte, frameBytes(rates[i], fs, false, lsf))
		h := header(i, sr, false, e.mode, 0)
		copy(e.tagPlaceholder, h[:])
	}
	e.writer = newStreamWriter(e.tagPlaceholder, rMax)
	e.chans = make([]channelState, nch)
	if cbrIndex >= 0 {
		e.cbr = &cbrFrames{kbps: rates[cbrIndex], fs: fs, lsf: lsf}
	}
	e.buf = make([][]float64, nch)
	e.energies = make([][]float64, nch)
	return e, nil
}

// Encode adds samples (int16 units, one slice per input channel, all the same length, any
// length including 0) and returns the MP3 bytes that are final so far (possibly none). The
// input is not modified or retained. It panics after Finish or on a wrong number of channels
// or unequal lengths.
func (e *StreamEncoder) Encode(channels [][]float32) []byte {
	if e.finished {
		panic("mp3: StreamEncoder.Encode after Finish")
	}
	if len(channels) != e.inCh {
		panic(fmt.Sprintf("mp3: StreamEncoder.Encode: %d channels, want %d", len(channels), e.inCh))
	}
	n := len(channels[0])
	for _, c := range channels[1:] {
		if len(c) != n {
			panic("mp3: StreamEncoder.Encode: channels of unequal length")
		}
	}
	var out []byte
	for start := 0; start < n; start += streamChunk {
		end := min(start+streamChunk, n)
		e.appendInput(channels, start, end)
		e.encodeFrames()
		out = append(out, e.drain()...)
	}
	return out
}

// Finish encodes the rest (resampler tail, pipeline lag, zero padding to whole frames) and
// returns the last bytes. It panics if called twice.
func (e *StreamEncoder) Finish() []byte {
	if e.finished {
		panic("mp3: StreamEncoder.Finish called twice")
	}
	if e.resamplers != nil {
		tail := make([][]float64, len(e.resamplers))
		for i, r := range e.resamplers {
			tail[i] = r.finish()
		}
		e.appendCoded(tail)
	}
	e.finished = true
	spf := 576 * e.ngr
	e.nFrames = (e.avail + TotalLag + spf - 1) / spf
	e.encodeFrames()
	return e.drain()
}

// TagFrame returns the Xing/Info frame with LAME extension to write over the first frame of
// the stream (same size), or nil before Finish or without Config.WriteTag.
func (e *StreamEncoder) TagFrame() []byte {
	if !e.finished || e.tagIndex < 0 {
		return nil
	}
	spf := 576 * e.ngr
	startPad := TotalLag - decoderDelay
	endPad := e.nFrames*spf - startPad - e.avail
	frame := slices.Clone(e.tagPlaceholder)
	info := tagInfo{
		vbr:        e.cbrIndex < 0,
		frames:     uint32(e.nFrames),
		bytes:      uint32(e.emitted),
		toc:        makeTOC(e.writer.frameOffsets, e.emitted),
		lowpassHz:  e.lowpass,
		encDelay:   uint32(startPad),
		padding:    uint32(endPad),
		sampleRate: e.fs,
		musicCRC:   e.musicCRC,
	}
	if e.cfg.Rate.VBR {
		info.quality = e.cfg.Rate.Value * 10
		info.bitrate = min(e.minKbps, 320)
	} else {
		info.bitrate = e.cfg.Rate.Value
	}
	writeTag(frame, e.sideBytes, &info)
	return frame
}

// Stats returns the progress so far.
func (e *StreamEncoder) Stats() StreamStats {
	return StreamStats{Frames: e.framesDone, Bytes: e.emitted, Samples: e.avail, SampleRate: e.fs, Lowpass: e.lowpass}
}

// --- input ---

// clampSample maps NaN to 0 and clamps to ±SampleLimit.
func clampSample(s float32) float32 {
	switch {
	case s != s:
		return 0
	case s > SampleLimit:
		return SampleLimit
	case s < -SampleLimit:
		return -SampleLimit
	}
	return s
}

// appendInput sanitizes, resamples and downmixes channels[*][start:end] and appends it.
func (e *StreamEncoder) appendInput(channels [][]float32, start, end int) {
	x := make([][]float64, len(channels))
	for i, c := range channels {
		v := make([]float64, end-start)
		for j, s := range c[start:end] {
			v[j] = float64(clampSample(s))
		}
		x[i] = v
	}
	if e.resamplers != nil {
		for i, r := range e.resamplers {
			x[i] = r.process(x[i])
		}
	}
	e.appendCoded(x)
}

// appendCoded appends input-channel PCM at the coded rate (mono downmix if needed).
func (e *StreamEncoder) appendCoded(x [][]float64) {
	if e.resamplers != nil {
		// The batch encoder rounds the resampled signal to f32.
		for _, v := range x {
			for j, s := range v {
				v[j] = float64(float32(s))
			}
		}
	}
	if len(x) == 2 && e.nch == 1 {
		l, r := x[0], x[1]
		m := make([]float64, len(l))
		for i := range m {
			m[i] = (l[i] + r[i]) / 2.0
		}
		x = [][]float64{m}
	}
	for ch := range e.buf {
		e.buf[ch] = append(e.buf[ch], x[ch]...)
	}
	e.avail += len(x[0])
}

// trim drops PCM and energies that no later frame reads.
func (e *StreamEncoder) trim() {
	g := e.ngr * e.framesDone
	// Attack detection reads segments 3g−2 on.
	if first := max(0, 3*g-2); first > e.eBase {
		n := min(first-e.eBase, len(e.energies[0]))
		for ch := range e.energies {
			e.energies[ch] = e.energies[ch][:copy(e.energies[ch], e.energies[ch][n:])]
		}
		e.eBase += n
	}
	// Granule g reads from 576g on; the next segment's high-pass looks two samples back.
	keep := min(e.avail, 576*g, 192*(e.eBase+len(e.energies[0]))-608-2)
	if n := keep - e.bufBase; n > 16384 {
		for ch := range e.buf {
			e.buf[ch] = e.buf[ch][:copy(e.buf[ch], e.buf[ch][n:])]
		}
		e.bufBase = keep
	}
}

// --- attack detection ---

// ensureEnergies computes segment energies up to segment last. Before Finish only segments
// whose samples are all in are requested (encodeFrames waits for them).
func (e *StreamEncoder) ensureEnergies(last int) {
	for e.eBase+len(e.energies[0]) <= last {
		s := e.eBase + len(e.energies[0])
		start := 192*s - 608
		for ch, b := range e.buf {
			var sum float64
			if start >= 2 && start+192 <= e.avail {
				// Fast path: the whole segment and its two samples of history are in.
				x := b[start-2-e.bufBase : start+192-e.bufBase]
				for i := 2; i < len(x); i++ {
					h := (x[i] - float64(2.0*x[i-1])) + x[i-2]
					sum += float64(h * h)
				}
			} else {
				base, ln := e.bufBase, e.avail
				sum = segmentEnergy(s, ln, func(i int) float64 {
					if i >= 0 && i < ln {
						return b[i-base]
					}
					return 0.0
				})
			}
			e.energies[ch] = append(e.energies[ch], sum)
		}
	}
}

func (e *StreamEncoder) attack(g int) bool {
	e.ensureEnergies(3*g + 3)
	for ch := range e.energies {
		en := e.energies[ch]
		if isAttack(g, e.tn.AttackRatio, func(s int) float64 {
			if s < 0 {
				return 0.0
			}
			return en[s-e.eBase]
		}) {
			return true
		}
	}
	return false
}

// --- encode ---

// encodeFrames encodes every frame whose input (incl. the look-ahead attack detection needs)
// is in, or, after Finish, every remaining frame.
func (e *StreamEncoder) encodeFrames() {
	spf := 576 * e.ngr
	for {
		if e.nFrames >= 0 {
			if e.framesDone >= e.nFrames {
				break
			}
		} else if e.avail < spf*(e.framesDone+1)+160 {
			break
		}
		e.encodeFrame(e.framesDone)
		e.framesDone++
		e.trim()
	}
}

// drain takes the final bytes from the writer and updates the music CRC (which covers
// everything after the tag frame).
func (e *StreamEncoder) drain() []byte {
	out := e.writer.take(e.finished)
	skip := max(0, min(len(out), len(e.tagPlaceholder)-e.emitted))
	e.musicCRC = crc16Update(e.musicCRC, out[skip:])
	e.emitted += len(out)
	return out
}

func (e *StreamEncoder) encodeFrame(k int) {
	tn, fs, ngr, nch, lsf := e.tn, e.fs, e.ngr, e.nch, e.lsf
	lays, psy, rates, sideBytes := e.lays, e.psy, e.rates, e.sideBytes
	xr, xrMS := &e.xr, &e.xrMS
	const scale = 1.0 / 32768.0
	pcmBuf := e.pcmBuf[:]

	// Analysis and psychoacoustics for all granules of the frame.
	var stats [2][]bandStats
	var bt [2]uint8
	for gr := 0; gr < ngr; gr++ {
		g := ngr*k + gr
		bt[gr] = nextBlockType(e.prevType, e.attack(g), e.attack(g+1))
		e.prevType = bt[gr]
		for ch := range e.chans {
			st := &e.chans[ch]
			src := e.buf[ch]
			for i := range pcmBuf {
				if j := 576*g + i; j < e.avail {
					pcmBuf[i] = float64(src[j-e.bufBase] * scale)
				} else {
					pcmBuf[i] = 0.0
				}
			}
			var sb subbands
			st.fb.granule(pcmBuf, &sb)
			e.md.transform(&st.prevSb, &sb, bt[gr], &xr[gr][ch])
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
	if e.mode == ModeJoint {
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
	r := e.writer.available()
	coded := make([][]*coded, ngr)
	var bitrateIndex, slot int
	var padding bool
	if cbr := e.cbr; cbr != nil {
		padding = cbr.next()
		bitrateIndex = e.cbrIndex
		slot = frameBytes(cbr.kbps, fs, padding, lsf) - 4 - sideBytes
		meanGr := int64(8*slot) / int64(ngr)
		resvBits := int64(8 * r)
		for gr := 0; gr < ngr; gr++ {
			last := gr+1 == ngr
			l := lays.forBlock(bt[gr])
			qs := []*quantizer{&e.qpool[0], &e.qpool[1]}[:nch]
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
			over := resvBits + meanGr - need - 8*int64(e.rMax)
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
				c := q.finish(&fp, &e.cpool[gr][ch])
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
				q := &e.qpool[ch]
				q.reset(l, bt[gr], &lays.sfbLong, &xr[gr][ch], stats[gr][ch].xmin)
				ideal := q.ideal()
				p := q.fit(&ideal, maxBits)
				// Outer loop only when the budget forced a coarser gain than the ideal.
				if p.gg != ideal.gg {
					p = q.outerLoop(&p, maxBits)
				}
				coded[gr] = append(coded[gr], q.finish(&p, &e.cpool[gr][ch]))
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
		e.minKbps = min(e.minKbps, rates[bitrateIndex])
	}

	modeExt := uint32(0)
	if ms {
		modeExt = 2
	}
	h := header(bitrateIndex, e.sr, padding, e.mode, modeExt)
	head := append(h[:], sideInfo(r, coded)...)
	main := mainData(coded)
	e.writer.pushFrame(head, main, slot)
}
