package mp3

// MDCT-domain psychoacoustic model (DESIGN §5). Spectrum units: full scale = 1.0.

// Small energy added in the tonality measure (full-scale units).
const tonalityEps = 1e-14

// bark is the critical-band rate of f Hz (the encoder uses the generated barkLong/barkShort
// tables, which hold exactly these values computed with libm).
func bark(f float64) float64 {
	t := f / 7500.0
	return float64(13.0*xatan(0.00076*f)) + float64(3.5*xatan(t*t))
}

// athDB is the absolute threshold of hearing in dB SPL (Terhardt), f in Hz (tabulated per
// line in athDbLong/athDbShort).
func athDB(fHz float64) float64 {
	f := maxF(fHz/1000.0, 0.02)
	d := f - 3.3
	f2 := f * f
	return float64(3.64*xpow(f, -0.8)) - float64(6.5*xexp(-0.6*float64(d*d))) + float64(0.001*float64(f2*f2))
}

// partTables are the precomputed per-part tables for one layout.
type partTables struct {
	parts int
	// Linear spreading factor, [maskee*parts + masker].
	spread []float64
	// 1 / Σ_j spread[b][j] (model-2 style renormalization).
	norm []float64
	// ATH energy per part (band width × min line ATH).
	ath []float64
	// Tonal masking offset in dB per part.
	tmnDB []float64
	// Spectral tilt of the allowed noise: 10^(tilt·(z − 10)/10).
	tilt []float64
}

func newPartTables(l *layout, athOff float64) *partTables {
	parts := l.parts
	var z, athLine, spread []float64
	if l.short {
		z, athLine, spread = barkShort[l.sr][:], athDbShort[l.sr][:], spreadShort[l.sr][:]
	} else {
		z, athLine, spread = barkLong[l.sr][:], athDbLong[l.sr][:], spreadLong[l.sr][:]
	}
	ath := make([]float64, parts)
	for i := range l.bands {
		b := &l.bands[i]
		if b.window != 0 {
			continue
		}
		minLine := posInf
		for li := b.lo; li < b.hi; li++ {
			minLine = minF(minLine, fPow(10, (athLine[li]+athOff)/10.0))
		}
		ath[b.part] = float64(float64(b.hi-b.lo) * minLine)
	}
	norm := make([]float64, parts)
	for b := 0; b < parts; b++ {
		s := 0.0
		for _, v := range spread[b*parts : (b+1)*parts] {
			s += v
		}
		norm[b] = 1.0 / s
	}
	tn := GetTuning()
	tmn := make([]float64, parts)
	tilt := make([]float64, parts)
	for p := 0; p < parts; p++ {
		tmn[p] = maxF(tn.TmnBark+z[p], tn.Tmn)
		tilt[p] = fPow(10, float64(tn.Tilt*(z[p]-10.0))/10.0)
	}
	return &partTables{parts: parts, spread: spread, norm: norm, ath: ath, tmnDB: tmn, tilt: tilt}
}

type psyModel struct {
	long, short *partTables
	// 10^(Q_DB/10).
	qGain float64
	// Long band line ranges (to map a long threshold onto short bands).
	longBands [][2]int
}

const (
	prevNone = iota
	prevLong
	prevShort
)

// psyState is the per-channel model state: thresholds (pre-ATH, after pre-echo limiting) of
// the previous granule.
type psyState struct {
	kind int
	// Long: 22 band thresholds. Short: limited thresholds of the last short window per band.
	long  [22]float64
	short [13]float64
}

// bandStats holds band energies and allowed noise, indexed like layout.bands.
type bandStats struct {
	en, xmin []float64
}

func newPsy(l *layouts, qDB, athOff float64) *psyModel {
	p := &psyModel{
		long:  newPartTables(l.long, athOff),
		short: newPartTables(l.short, athOff),
		qGain: fPow(10, qDB/10.0),
	}
	for _, b := range l.long.bands {
		p.longBands = append(p.longBands, [2]int{b.start, b.end})
	}
	return p
}

func (ps *psyModel) analyze(state *psyState, l *layout, xr *[576]float64) bandStats {
	tabs := ps.long
	if l.short {
		tabs = ps.short
	}
	tn := GetTuning()
	nb := len(l.bands)
	en := make([]float64, nb)
	for i := range l.bands {
		b := &l.bands[i]
		s := 0.0
		for _, x := range xr[b.start:b.end] {
			s += float64(x * x)
		}
		en[i] = s
	}

	// Tonality (long blocks only): flatness over the band widened by max(8, W) lines
	// on each side, via prefix sums of p and ln p.
	var tonality [39]float64
	if !l.short {
		var cp, cl [577]float64
		for i := 0; i < 576; i++ {
			p := float64(xr[i]*xr[i]) + tonalityEps
			cp[i+1] = cp[i] + p
			cl[i+1] = cl[i] + fLog(p)
		}
		for i := range l.bands {
			b := &l.bands[i]
			ext := max(b.width(), tn.TonExt)
			lo := max(b.start-ext, 0)
			hi := min(b.end+ext, 576)
			n := float64(hi - lo)
			geoOverMean := fExp((cl[hi]-cl[lo])/n) / ((cp[hi] - cp[lo]) / n)
			sfm := float64(10.0 * fLog10(geoOverMean))
			tonality[i] = clampF((-sfm-tn.TonLo)/tn.TonRange, 0.0, 1.0)
		}
	}
	// Masker energy after the tonality-dependent offset: en · 10^(−o/10).
	src := make([]float64, nb)
	for i := range l.bands {
		t := tonality[i]
		o := float64(t*tabs.tmnDB[l.bands[i].part]) + float64((1.0-t)*tn.Nmt)
		src[i] = float64(en[i] * fPow(10, -o/10.0))
	}

	// Spreading within each window (long blocks: one window), renormalized.
	thr := make([]float64, nb)
	for bi := range l.bands {
		b := &l.bands[bi]
		row := tabs.spread[b.part*tabs.parts : (b.part+1)*tabs.parts]
		s := 0.0
		for mi := range l.bands {
			m := &l.bands[mi]
			if m.window == b.window {
				s += float64(src[mi] * row[m.part])
			}
		}
		thr[bi] = float64(s * tabs.norm[b.part])
	}

	// Pre-echo control.
	if l.short {
		// Per short band across windows: thr ≤ rise·(previous window's limited thr),
		// floored at en·10^(−SHORT_MAX_SNR/10). Window 0 looks at the previous granule.
		var before [13]float64
		for i := range before {
			before[i] = posInf
		}
		switch state.kind {
		case prevShort:
			before = state.short
		case prevLong:
			p := &state.long
			for bi := range l.bands {
				b := &l.bands[bi]
				if b.window != 0 {
					continue
				}
				// Short lines carry 3× the energy of long lines.
				line := 3 * (b.lo + b.hi) / 2
				for li, lb := range ps.longBands {
					if line >= lb[0] && line < lb[1] {
						before[b.part] = float64(float64(3.0*p[li])/float64(lb[1]-lb[0])) * float64(b.width())
						break
					}
				}
			}
		}
		floor := fPow(10, -tn.ShortSnr/10.0)
		rise := tn.ShortEcho
		for w := 0; w < 3; w++ {
			for sb := 0; sb < 13; sb++ {
				b := 3*sb + w
				thr[b] = maxF(minF(thr[b], float64(rise*before[sb])), float64(en[b]*floor))
				before[sb] = thr[b]
			}
		}
		state.kind = prevShort
		state.short = before
	} else {
		if state.kind == prevLong {
			for b := range thr {
				p := state.long[b]
				// Floor the previous threshold (digital silence would otherwise pin it at 0).
				if tn.EchoAth > 0.0 {
					p = maxF(p, tabs.ath[l.bands[b].part])
				}
				thr[b] = minF(thr[b], float64(tn.LongEcho*p))
			}
		}
		state.kind = prevLong
		copy(state.long[:], thr)
	}

	xmin := make([]float64, nb)
	for i := range l.bands {
		part := l.bands[i].part
		xmin[i] = float64(maxF(float64(thr[i]*tabs.tilt[part]), tabs.ath[part]) * ps.qGain)
	}
	return bandStats{en: en, xmin: xmin}
}

// perceptualEntropy estimates Σ W_b · ½·log2(max(1, en_b / xmin_b)).
func perceptualEntropy(l *layout, en, xmin []float64) float64 {
	s := 0.0
	for i := range l.bands {
		s += float64(float64(float64(l.bands[i].width())*0.5) * fLog2(maxF(en[i]/xmin[i], 1.0)))
	}
	return s
}

// bandEnergies returns the band energies of a spectrum.
func bandEnergies(l *layout, xr *[576]float64) []float64 {
	out := make([]float64, len(l.bands))
	for i := range l.bands {
		b := &l.bands[i]
		s := 0.0
		for _, x := range xr[b.start:b.end] {
			s += float64(x * x)
		}
		out[i] = s
	}
	return out
}
