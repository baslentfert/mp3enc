package mp3

// Huffman coding of the quantized spectrum (part3), with an optimal region split.

// Tables without linbits that may code values up to xlen − 1.
var smallTables = [13]int{1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15}

const huffInf = uint32(1) << 24

type huffInfo struct {
	// Number of big-value pairs.
	bigValues int
	// Line index after the last count1 quadruple.
	count1End    int
	tableSelect  [3]int
	region0Count int
	region1Count int
	// Region boundaries in lines (as the decoder derives them, clipped to 2·big_values).
	region1Start int
	region2Start int
	// 0 → table 32 (A), 1 → table 33 (B).
	count1Table int
	// Total part3 bits.
	bits uint32
}

// pairBits[t][x'·16 + y'] = codeword length + sign bits for clamped values x', y' ≤ 15.
var pairBits = func() *[32][256]uint8 {
	var t [32][256]uint8
	for tab := range t {
		for i := range t[tab] {
			t[tab][i] = 255
		}
		if tab == 0 {
			continue
		}
		h := &huffTables[tab]
		for x := 0; x < h.xlen; x++ {
			for y := 0; y < h.xlen; y++ {
				v := h.lens[x*h.xlen+y]
				if x > 0 {
					v++
				}
				if y > 0 {
					v++
				}
				t[tab][x*16+y] = v
			}
		}
	}
	return &t
}()

// segmentCosts computes the cost of lines [a, b) with every table (huffInf where the table
// cannot code them) and returns the maximum value in the range.
func segmentCosts(ix *[576]uint32, a, b int, out *[32]uint32) uint32 {
	if a >= b {
		*out = [32]uint32{}
		return 0
	}
	for i := range out {
		out[i] = huffInf
	}
	seg := ix[a:b]
	var max uint32
	for _, v := range seg {
		if v > max {
			max = v
		}
	}
	if max == 0 {
		out[0] = 0
	}
	pb := pairBits
	if max <= 15 {
		for _, t := range smallTables {
			if int(max) >= huffTables[t].xlen {
				continue
			}
			row := &pb[t]
			var s uint32
			for i := 0; i+1 < len(seg); i += 2 {
				s += uint32(row[seg[i]*16+seg[i+1]])
			}
			out[t] = s
		}
	}
	var b16, b24, n15 uint32
	for i := 0; i+1 < len(seg); i += 2 {
		p0, p1 := seg[i], seg[i+1]
		x, y := min(p0, 15), min(p1, 15)
		k := x*16 + y
		b16 += uint32(pb[16][k])
		b24 += uint32(pb[24][k])
		if p0 >= 15 {
			n15++
		}
		if p1 >= 15 {
			n15++
		}
	}
	for t := 16; t < 32; t++ {
		lb := huffTables[t].linbits
		if max < 15+(uint32(1)<<lb) {
			if t < 24 {
				out[t] = b16 + lb*n15
			} else {
				out[t] = b24 + lb*n15
			}
		}
	}
	return max
}

// bestTable returns the cheapest table for a region with maximum value max, given per-table
// costs cost[t] = hi[t] − lo[t] (lo = nil: zero).
func bestTable(max uint32, hi, lo *[32]uint32) (int, uint32) {
	if max == 0 {
		return 0, 0
	}
	var zero [32]uint32
	if lo == nil {
		lo = &zero
	}
	bt, bc := 0, huffInf
	// Escape tables (16..31) may also be cheapest for values ≤ 15; huffInf costs rule out
	// tables that cannot code max.
	if max <= 15 {
		for _, t := range smallTables {
			if c := hi[t] - lo[t]; c < bc {
				bt, bc = t, c
			}
		}
	}
	for t := 16; t < 32; t++ {
		if c := hi[t] - lo[t]; c < bc {
			bt, bc = t, c
		}
	}
	return bt, bc
}

type regionMemo struct {
	t   int
	c   uint32
	set bool
}

// huffAnalyze chooses the big_values / count1 split, region split and tables, and counts
// the part3 bits. shortRegion0: end of region0 in short blocks, 3·sfbShort[3] (36; 72 at 8 kHz).
func huffAnalyze(ix *[576]uint32, blockType uint8, sfbLong *[23]int, shortRegion0 int) huffInfo {
	i := 576
	for i > 1 && ix[i-1] == 0 && ix[i-2] == 0 {
		i -= 2
	}
	count1End := i
	for i > 3 && ix[i-1] <= 1 && ix[i-2] <= 1 && ix[i-3] <= 1 && ix[i-4] <= 1 {
		i -= 4
	}
	bigEnd := i

	// count1 region: table A vs table B (fixed 4 bits).
	var ca, cb uint32
	hl32 := huffTables[32].lens
	for q := bigEnd; q+4 <= count1End; q += 4 {
		idx := 8*ix[q] + 4*ix[q+1] + 2*ix[q+2] + ix[q+3]
		signs := ix[q] + ix[q+1] + ix[q+2] + ix[q+3]
		ca += uint32(hl32[idx]) + signs
		cb += 4 + signs
	}
	count1Table := 0
	if cb < ca {
		count1Table = 1
	}

	info := huffInfo{bigValues: bigEnd / 2, count1End: count1End, count1Table: count1Table}
	var costs [32]uint32
	var bigBits uint32
	if blockType != 0 {
		// Window switching: region0 = lines 0..sfbShort[3]·3 (short) or 0..sfbLong[8]
		// (start/stop: 36 in MPEG-1, 54 in LSF, 108 at 8 kHz), region1 = rest.
		r1 := sfbLong[8]
		if blockType == 2 {
			r1 = shortRegion0
		}
		r1 = min(r1, bigEnd)
		m0 := segmentCosts(ix, 0, r1, &costs)
		t0, c0 := bestTable(m0, &costs, nil)
		m1 := segmentCosts(ix, r1, bigEnd, &costs)
		t1, c1 := bestTable(m1, &costs, nil)
		info.tableSelect = [3]int{t0, t1, 0}
		info.region1Start = r1
		info.region2Start = bigEnd
		bigBits = c0 + c1
	} else {
		// Segments = scalefactor bands clipped to the big-values region.
		nseg := 0
		for nseg < 22 && sfbLong[nseg] < bigEnd {
			nseg++
		}
		var prefix [23][32]uint32 // [segment boundary][table]
		var segMax [22]uint32
		for s := 0; s < nseg; s++ {
			segMax[s] = segmentCosts(ix, sfbLong[s], min(sfbLong[s+1], bigEnd), &costs)
			for t := 0; t < 32; t++ {
				prefix[s+1][t] = prefix[s][t] + costs[t]
			}
		}
		var memo [23][23]regionMemo
		region := func(a, b int) (int, uint32) {
			if a >= b {
				return 0, 0
			}
			m := &memo[a][b]
			if !m.set {
				var max uint32
				for _, v := range segMax[a:b] {
					if v > max {
						max = v
					}
				}
				m.t, m.c = bestTable(max, &prefix[b], &prefix[a])
				m.set = true
			}
			return m.t, m.c
		}
		bestC, bestR0, bestR1 := ^uint32(0), 0, 0
		var bestTs [3]int
		for r0 := 0; r0 < 16; r0++ {
			for r1 := 0; r1 < 8; r1++ {
				if r0+r1+2 > 22 {
					continue
				}
				a1 := min(r0+1, nseg)
				a2 := min(r0+r1+2, nseg)
				t0, c0 := region(0, a1)
				t1, c1 := region(a1, a2)
				t2, c2 := region(a2, nseg)
				c := c0 + c1 + c2
				if c < bestC {
					bestC, bestR0, bestR1, bestTs = c, r0, r1, [3]int{t0, t1, t2}
				}
			}
		}
		info.tableSelect = bestTs
		info.region0Count = bestR0
		info.region1Count = bestR1
		info.region1Start = min(sfbLong[bestR0+1], bigEnd)
		info.region2Start = min(sfbLong[bestR0+bestR1+2], bigEnd)
		bigBits = bestC
	}
	info.bits = bigBits + min(ca, cb)
	return info
}

func writeValueExtra(w *bitWriter, v uint32, neg bool, linbits uint32) {
	if linbits > 0 && v >= 15 {
		w.put(v-15, linbits)
	}
	if v != 0 {
		w.put(b2u(neg), 1)
	}
}

// huffWrite writes part3 for one granule/channel. neg[i] is the sign of line i.
func huffWrite(w *bitWriter, ix *[576]uint32, neg *[576]bool, info *huffInfo) {
	bigEnd := 2 * info.bigValues
	for i := 0; i < bigEnd; i += 2 {
		var t int
		switch {
		case i < info.region1Start:
			t = info.tableSelect[0]
		case i < info.region2Start:
			t = info.tableSelect[1]
		default:
			t = info.tableSelect[2]
		}
		if t == 0 {
			continue
		}
		h := &huffTables[t]
		x, y := ix[i], ix[i+1]
		xc, yc := x, y
		if h.linbits > 0 {
			xc, yc = min(x, 15), min(y, 15)
		}
		idx := int(xc)*h.xlen + int(yc)
		w.put(h.codes[idx], uint32(h.lens[idx]))
		writeValueExtra(w, x, neg[i], h.linbits)
		writeValueExtra(w, y, neg[i+1], h.linbits)
	}
	h := &huffTables[32+info.count1Table]
	for i := bigEnd; i < info.count1End; i += 4 {
		idx := 8*ix[i] + 4*ix[i+1] + 2*ix[i+2] + ix[i+3]
		w.put(h.codes[idx], uint32(h.lens[idx]))
		for k := 0; k < 4; k++ {
			if ix[i+k] != 0 {
				w.put(b2u(neg[i+k]), 1)
			}
		}
	}
}
