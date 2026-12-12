package mp3

// Scalefactor-band layouts shared by the psychoacoustic model and the quantizer.
//
// Long blocks: 22 bands (sfb 0..20 plus the tail band 21 without a scalefactor).
// Short blocks: 13 bands × 3 windows, indexed 3·s + w, each a contiguous range of
// the spectrum in bitstream order (band s, window w).

var pretab = [21]int{0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2}

type band struct {
	// Line range in xr (bitstream order).
	start, end int
	// Scalefactor slot (long: sfb, short: 3·sfb + window); -1 for the tail band.
	sf     int
	sfmax  int
	pretab int
	window int
	// sfb index (long 0..21, short 0..12).
	part int
	// Line range within one window's spectrum (for frequencies).
	lo, hi int
}

func (b *band) width() int { return b.end - b.start }

type layout struct {
	short bool
	// MPEG-2 LSF sample rate (scalefactors coded with the 9-bit scalefac_compress).
	lsf   bool
	bands []band
	// Frequency spacing of the lines in Hz.
	lineHz float64
	// Number of distinct sfb parts (22 long, 13 short).
	parts int
	// Sample-rate table index (for the precomputed psy tables).
	sr int
}

// sampleRateIndex: 0..2 MPEG-1 (44.1 / 48 / 32 kHz), 3..5 MPEG-2 LSF (22.05 / 24 / 16 kHz),
// 6..8 MPEG-2.5 (11.025 / 12 / 8 kHz). The header field is index % 3, the version index / 3.
func sampleRateIndex(fs uint32) (int, bool) {
	switch fs {
	case 44100:
		return 0, true
	case 48000:
		return 1, true
	case 32000:
		return 2, true
	case 22050:
		return 3, true
	case 24000:
		return 4, true
	case 16000:
		return 5, true
	case 11025:
		return 6, true
	case 12000:
		return 7, true
	case 8000:
		return 8, true
	}
	return 0, false
}

func longLayout(sr int, fs uint32) *layout {
	t := &sfbLongTab[sr]
	bands := make([]band, 22)
	for b := 0; b < 22; b++ {
		bd := band{start: t[b], end: t[b+1], sf: -1, sfmax: 7, part: b, lo: t[b], hi: t[b+1]}
		if b < 21 {
			bd.sf = b
			bd.pretab = pretab[b]
		}
		if b < 11 {
			bd.sfmax = 15
		}
		bands[b] = bd
	}
	return &layout{short: false, lsf: sr >= 3, bands: bands, lineHz: float64(fs) / 2.0 / 576.0, parts: 22, sr: sr}
}

func shortLayout(sr int, fs uint32) *layout {
	t := &sfbShortTab[sr]
	bands := make([]band, 0, 39)
	for s := 0; s < 13; s++ {
		b0, b1 := t[s], t[s+1]
		width := b1 - b0
		for w := 0; w < 3; w++ {
			start := 3*b0 + w*width
			bd := band{start: start, end: start + width, sf: -1, sfmax: 7, window: w, part: s, lo: b0, hi: b1}
			if s < 12 {
				bd.sf = 3*s + w
			}
			if s < 6 {
				bd.sfmax = 15
			}
			bands = append(bands, bd)
		}
	}
	return &layout{short: true, lsf: sr >= 3, bands: bands, lineHz: float64(fs) / 2.0 / 192.0, parts: 13, sr: sr}
}

// layouts holds both layouts for one sample rate.
type layouts struct {
	long, short *layout
	sfbLong     [23]int
	sfbShort    [14]int
}

func newLayouts(sr int, fs uint32) *layouts {
	return &layouts{long: longLayout(sr, fs), short: shortLayout(sr, fs), sfbLong: sfbLongTab[sr], sfbShort: sfbShortTab[sr]}
}

func (l *layouts) forBlock(blockType uint8) *layout {
	if blockType == 2 {
		return l.short
	}
	return l.long
}
