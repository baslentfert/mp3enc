package mp3

// Bit writer, frame header, side information and main data (DESIGN §8).

var bitratesMPEG1 = [15]uint32{0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320}

// MPEG-2 LSF (16 / 22.05 / 24 kHz) bitrates.
var bitratesLSF = [15]uint32{0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160}

// bitrates returns the bitrate table of the MPEG version.
func bitrates(lsf bool) *[15]uint32 {
	if lsf {
		return &bitratesLSF
	}
	return &bitratesMPEG1
}

// bitWriter is an MSB-first bit writer.
type bitWriter struct {
	buf []byte
	acc uint64
	n   uint32
}

// put appends the low `bits` bits of value (bits ≤ 32).
func (w *bitWriter) put(value uint32, bits uint32) {
	if bits == 0 {
		return
	}
	w.acc = (w.acc << bits) | (uint64(value) & ((uint64(1) << bits) - 1))
	w.n += bits
	for w.n >= 8 {
		w.n -= 8
		w.buf = append(w.buf, byte(w.acc>>w.n))
	}
}

func (w *bitWriter) bitLen() int { return len(w.buf)*8 + int(w.n) }

// bytes returns the bytes written so far, the last one zero-padded.
func (w *bitWriter) bytes() []byte {
	if w.n > 0 {
		w.put(0, 8-w.n)
	}
	return w.buf
}

// Mode is the channel mode field of the header.
type Mode uint32

const (
	ModeStereo Mode = 0
	ModeJoint  Mode = 1
	ModeMono   Mode = 3
)

func sideInfoBytes(nch int, lsf bool) int {
	switch {
	case !lsf && nch == 1:
		return 17
	case !lsf:
		return 32
	case nch == 1:
		return 9
	default:
		return 17
	}
}

func b2u(b bool) uint32 {
	if b {
		return 1
	}
	return 0
}

// frameBytes is the frame length in bytes: 144000·kbps/fs (MPEG-1, 1152 samples) or
// 72000·kbps/fs (LSF, 576).
func frameBytes(kbps, fs uint32, padding, lsf bool) int {
	k := uint32(144000)
	if lsf {
		k = 72000
	}
	return int(k*kbps/fs) + int(b2u(padding))
}

// header: srIndex is the table index from sampleRateIndex (0..2 MPEG-1, 3..5 MPEG-2 LSF,
// 6..8 MPEG-2.5).
func header(bitrateIndex, srIndex int, padding bool, mode Mode, modeExt uint32) [4]byte {
	var w bitWriter
	w.put(0x7FF, 11) // sync
	// Version: 3 = MPEG-1, 2 = MPEG-2, 0 = MPEG-2.5.
	w.put([3]uint32{3, 2, 0}[srIndex/3], 2)
	w.put(1, 2) // layer III
	w.put(1, 1) // no CRC
	w.put(uint32(bitrateIndex), 4)
	w.put(uint32(srIndex%3), 2)
	w.put(b2u(padding), 1)
	w.put(0, 1) // private
	w.put(uint32(mode), 2)
	w.put(modeExt, 2)
	w.put(0, 1) // copyright
	w.put(1, 1) // original
	w.put(0, 2) // emphasis
	b := w.bytes()
	return [4]byte{b[0], b[1], b[2], b[3]}
}

// sideInfo writes the side information for one frame; gr[g][ch] (2 granules MPEG-1, 1 LSF).
func sideInfo(mainDataBegin int, gr [][]*coded) []byte {
	nch := len(gr[0])
	lsf := len(gr) == 1
	var w bitWriter
	if lsf {
		w.put(uint32(mainDataBegin), 8)
		if nch == 1 {
			w.put(0, 1)
		} else {
			w.put(0, 2)
		}
	} else {
		w.put(uint32(mainDataBegin), 9)
		if nch == 1 {
			w.put(0, 5)
		} else {
			w.put(0, 3)
		}
		for _, c := range gr[1] {
			for _, s := range c.scfsi {
				w.put(b2u(s), 1)
			}
		}
	}
	for _, granule := range gr {
		for _, c := range granule {
			h := &c.huff
			w.put(c.part23Length(), 12)
			w.put(uint32(h.bigValues), 9)
			w.put(uint32(c.params.gg), 8)
			if lsf {
				w.put(uint32(c.scalefacCompress), 9)
			} else {
				w.put(uint32(c.scalefacCompress), 4)
			}
			if c.blockType != 0 {
				w.put(1, 1)
				w.put(uint32(c.blockType), 2)
				w.put(0, 1) // mixed_block_flag
				w.put(uint32(h.tableSelect[0]), 5)
				w.put(uint32(h.tableSelect[1]), 5)
				w.put(0, 9) // subblock_gain[3]
			} else {
				w.put(0, 1)
				for _, t := range h.tableSelect {
					w.put(uint32(t), 5)
				}
				w.put(uint32(h.region0Count), 4)
				w.put(uint32(h.region1Count), 3)
			}
			if !lsf {
				w.put(b2u(c.params.preflag), 1) // LSF: implied by scalefac_compress >= 500
			}
			w.put(b2u(c.params.scalefacScale), 1)
			w.put(uint32(h.count1Table), 1)
		}
	}
	return w.bytes()
}

// writeScalefactorsLSF: slots in order, partition i in slen[i] bits (ISO 13818-3 2.4.3.2).
func writeScalefactorsLSF(w *bitWriter, c *coded) {
	slen, nr, _ := lsfSlen(c.scalefacCompress, c.blockType == 2)
	slot := 0
	for i := 0; i < 4; i++ {
		for j := 0; j < nr[i]; j++ {
			w.put(uint32(c.params.sf[slot]), slen[i])
			slot++
		}
	}
}

// writeScalefactors writes part2 of one granule/channel. scfsi is all-false for granule 0.
func writeScalefactors(w *bitWriter, c *coded, scfsi [4]bool) {
	s1, s2 := slen1[c.scalefacCompress], slen2[c.scalefacCompress]
	sf := &c.params.sf
	if c.blockType == 2 {
		for slot := 0; slot < 36; slot++ {
			if slot < 18 {
				w.put(uint32(sf[slot]), s1)
			} else {
				w.put(uint32(sf[slot]), s2)
			}
		}
		return
	}
	for g, grp := range scfsiGroups {
		if scfsi[g] {
			continue
		}
		for _, v := range sf[grp[0]:grp[1]] {
			if g < 2 {
				w.put(uint32(v), s1)
			} else {
				w.put(uint32(v), s2)
			}
		}
	}
}

// mainData writes part2 + part3 for each granule and channel of one frame, byte-padded.
func mainData(gr [][]*coded) []byte {
	lsf := len(gr) == 1
	var w bitWriter
	for g, granule := range gr {
		for _, c := range granule {
			if lsf {
				writeScalefactorsLSF(&w, c)
			} else {
				var scfsi [4]bool
				if g == 1 {
					scfsi = c.scfsi
				}
				writeScalefactors(&w, c, scfsi)
			}
			huffWrite(&w, &c.ix, &c.neg, &c.huff)
		}
	}
	return w.bytes()
}
