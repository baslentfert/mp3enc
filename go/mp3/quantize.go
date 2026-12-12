package mp3

// Noise-shaped quantization: ideal scalefactors per band, then global-gain fitting
// to a bit budget (DESIGN §7). Spectrum units: full scale = 1.0.

import (
	"math"
	"math/bits"
)

const (
	maxIX = 8191
	qLo   = -210
	qHi   = 45
	// Lowest q reachable: gg 0 − 210 − 4·(15 + 3).
	qTableMin = -290
)

var slen1 = [16]uint32{0, 0, 0, 0, 3, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4}
var slen2 = [16]uint32{0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3, 1, 2, 3, 2, 3}

// scfsi groups of long-block scalefactor bands.
var scfsiGroups = [4][2]int{{0, 6}, {6, 11}, {11, 16}, {16, 21}}

// params are the quantizer parameters of one granule/channel.
type params struct {
	gg int
	// Scalefactors by slot (long: sfb 0..20, short: 3·sfb + window).
	sf            [39]int
	scalefacScale bool
	preflag       bool
}

func (p *params) m() int {
	if p.scalefacScale {
		return 4
	}
	return 2
}

// q is the quantizer step exponent of a band.
func (p *params) q(b *band) int {
	if b.sf >= 0 {
		pre := 0
		if p.preflag {
			pre = b.pretab
		}
		return p.gg - 210 - p.m()*(p.sf[b.sf]+pre)
	}
	return p.gg - 210
}

// coded is a fully coded granule/channel.
type coded struct {
	blockType        uint8
	params           params
	ix               [576]uint32
	neg              [576]bool
	huff             huffInfo
	scalefacCompress int
	part2Bits        uint32
	// Only meaningful for granule 1.
	scfsi [4]bool
}

func (c *coded) part23Length() uint32 { return c.part2Bits + c.huff.bits }

// applyScfsi applies scfsi against granule 0 of the same channel (both must be non-short).
func (c *coded) applyScfsi(gr0 *coded) {
	if c.blockType == 2 || gr0.blockType == 2 {
		return
	}
	for g, grp := range scfsiGroups {
		eq := true
		for i := grp[0]; i < grp[1]; i++ {
			if c.params.sf[i] != gr0.params.sf[i] {
				eq = false
				break
			}
		}
		c.scfsi[g] = eq
	}
	c.scalefacCompress, c.part2Bits = scalefactorCompress(&c.params.sf, false, c.scfsi)
}

func bitsNeeded(v int) uint32 {
	if v < 0 {
		v = 0
	}
	return uint32(bits.Len32(uint32(v)))
}

func maxSlice(s []int) int {
	m := 0
	for i, v := range s {
		if i == 0 || v > m {
			m = v
		}
	}
	return m
}

// scalefactorCompress chooses scalefac_compress with minimal part2 bits; returns (index, bits).
func scalefactorCompress(sf *[39]int, short bool, scfsi [4]bool) (int, uint32) {
	var max1, max2 int
	var n1, n2 uint32
	if short {
		max1, max2, n1, n2 = maxSlice(sf[:18]), maxSlice(sf[18:36]), 18, 18
	} else {
		for g, grp := range scfsiGroups {
			if scfsi[g] {
				continue
			}
			m := maxSlice(sf[grp[0]:grp[1]])
			if g < 2 {
				max1 = max(max1, m)
				n1 += uint32(grp[1] - grp[0])
			} else {
				max2 = max(max2, m)
				n2 += uint32(grp[1] - grp[0])
			}
		}
	}
	need1, need2 := bitsNeeded(max1), bitsNeeded(max2)
	bestC, bestBits := -1, uint32(0)
	for c := 0; c < 16; c++ {
		if slen1[c] >= need1 && slen2[c] >= need2 {
			b := n1*slen1[c] + n2*slen2[c]
			if bestC < 0 || b < bestBits {
				bestC, bestBits = c, b
			}
		}
	}
	if bestC < 0 {
		panic("scalefactors exceed their limits")
	}
	return bestC, bestBits
}

// LSF scalefactor partitions (number of scalefactor slots per slen group), ISO 13818-3
// Table B.6 without intensity stereo: [table][long = 0 | short = 1].
var lsfNr = [3][2][4]int{
	{{6, 5, 5, 5}, {9, 9, 9, 9}},
	{{6, 5, 7, 3}, {9, 9, 12, 6}},
	{{11, 10, 0, 0}, {18, 18, 0, 0}},
}

// Largest slen per partition that each LSF table can signal.
var lsfMaxSlen = [3][4]uint32{{4, 4, 3, 3}, {4, 4, 3, 0}, {3, 2, 0, 0}}

func b2i(b bool) int {
	if b {
		return 1
	}
	return 0
}

// lsfSlen decodes an LSF scalefac_compress (0..511, no intensity stereo) into
// (slen per partition, slots per partition, preflag).
func lsfSlen(cc int, short bool) ([4]uint32, [4]int, bool) {
	c := uint32(cc)
	var t int
	var slen [4]uint32
	preflag := false
	switch {
	case c < 400:
		t, slen = 0, [4]uint32{(c >> 4) / 5, (c >> 4) % 5, (c & 15) >> 2, c & 3}
	case c < 500:
		c -= 400
		t, slen = 1, [4]uint32{(c >> 2) / 5, (c >> 2) % 5, c & 3, 0}
	default:
		c -= 500
		t, slen, preflag = 2, [4]uint32{c / 3, c % 3, 0, 0}, true
	}
	return slen, lsfNr[t][b2i(short)], preflag
}

// lsfScalefactorCompress finds the cheapest LSF scalefactor encoding for the canonical
// scalefactors sf (preflag not applied). Table 2 (which implies preflag) is only tried for long
// blocks, with pretab subtracted. Returns (scalefac_compress, part2 bits, preflag).
func lsfScalefactorCompress(sf *[39]int, short bool) (int, uint32, bool) {
	found := false
	var bc int
	var bb uint32
	var bp bool
	for t := 0; t < 3; t++ {
		if t == 2 && short {
			continue
		}
		v := *sf
		if t == 2 {
			skip := false
			for b := 11; b < 21; b++ {
				if v[b] < pretab[b] {
					skip = true
				}
			}
			if skip {
				continue
			}
			for b := 11; b < 21; b++ {
				v[b] -= pretab[b]
			}
		}
		nr := lsfNr[t][b2i(short)]
		var slen [4]uint32
		slot := 0
		ok := true
		for i := 0; i < 4; i++ {
			m := 0
			if nr[i] > 0 {
				m = maxSlice(v[slot : slot+nr[i]])
			}
			slot += nr[i]
			slen[i] = bitsNeeded(m)
			ok = ok && slen[i] <= lsfMaxSlen[t][i]
		}
		if !ok {
			continue
		}
		var nbits uint32
		for i := 0; i < 4; i++ {
			nbits += uint32(nr[i]) * slen[i]
		}
		var c int
		switch t {
		case 0:
			c = int(((slen[0]*5 + slen[1]) << 4) + (slen[2] << 2) + slen[3])
		case 1:
			c = 400 + int(((slen[0]*5+slen[1])<<2)+slen[2])
		default:
			c = 500 + int(slen[0]*3+slen[1])
		}
		if !found || nbits < bb {
			found, bc, bb, bp = true, c, nbits, t == 2
		}
	}
	if !found {
		panic("scalefactors exceed their limits")
	}
	return bc, bb, bp
}

// floorDiv / ceilDiv for a positive divisor m.
func floorDiv(a, m int) int {
	q := a / m
	if a%m != 0 && a < 0 {
		q--
	}
	return q
}

func ceilDiv(a, m int) int { return -floorDiv(-a, m) }

// quantizer quantizes one granule/channel spectrum.
type quantizer struct {
	layout    *layout
	blockType uint8
	sfbLong   *[23]int
	xmin      []float64
	xabs      [576]float64
	x34       [576]float64
	neg       [576]bool
	ix        [576]uint32
}

// shortRegion0 is the end of Huffman region0 in short blocks: 3·sfbShort[3] (band 3 of window 0).
func (q *quantizer) shortRegion0() int {
	if q.layout.short {
		return 3 * q.layout.bands[9].lo
	}
	return 36
}

// reset prepares q for a new granule/channel (avoids reallocating the line buffers).
func (q *quantizer) reset(l *layout, blockType uint8, sfbLong *[23]int, xr *[576]float64, xmin []float64) {
	q.layout, q.blockType, q.sfbLong, q.xmin = l, blockType, sfbLong, xmin
	for i := 0; i < 576; i++ {
		a := math.Abs(xr[i])
		q.xabs[i] = a
		s := math.Sqrt(a)
		q.x34[i] = float64(s * math.Sqrt(s)) // |x|^0.75
		q.neg[i] = xr[i] < 0.0
	}
}

// bandNoise is the quantization noise of a band at step q; ok = false if some ix > 8191.
func (qz *quantizer) bandNoise(b *band, q int) (float64, bool) {
	k := q - qTableMin
	inv, step := qInv34Tab[k], qStepTab[k]
	noise := 0.0
	for i := b.start; i < b.end; i++ {
		v := float64(qz.x34[i]*inv) + 0.4054
		if v >= maxIX+1 {
			return 0, false
		}
		d := qz.xabs[i] - float64(pow43Tab[int(v)]*step)
		noise += float64(d * d)
	}
	return noise, true
}

// bandQ (step 1): largest q with noise ≤ xmin and no overflow.
func (qz *quantizer) bandQ(b *band, xmin float64) int {
	en := 0.0
	for _, x := range qz.xabs[b.start:b.end] {
		en += float64(x * x)
	}
	if en <= xmin {
		return qHi
	}
	max34 := 0.0
	for _, x := range qz.x34[b.start:b.end] {
		max34 = maxF(max34, x)
	}
	// Smallest q without overflow: max34·2^(−3q/16) + 0.4054 < 8192.
	qmin := int(satI32(math.Floor(-fLog2((maxIX+0.5)/max34) / 0.1875)))
	qmin = min(max(qmin, qLo), qHi)
	for qmin < qHi {
		if _, ok := qz.bandNoise(b, qmin); ok {
			break
		}
		qmin++
	}
	okq := func(q int) bool {
		n, ok := qz.bandNoise(b, q)
		return ok && n <= xmin
	}
	if !okq(qmin) {
		return qmin
	}
	if okq(qHi) {
		return qHi
	}
	lo, hi := qmin, qHi
	for hi-lo > 1 {
		mid := (lo + hi) / 2
		if okq(mid) {
			lo = mid
		} else {
			hi = mid
		}
	}
	return lo
}

// quantize quantizes all lines into qz.ix; false on overflow.
func (qz *quantizer) quantize(p *params) bool {
	bands := qz.layout.bands
	for bi := range bands {
		b := &bands[bi]
		q := max(p.q(b), qTableMin)
		inv := qInv34Tab[q-qTableMin]
		for i := b.start; i < b.end; i++ {
			v := float64(qz.x34[i]*inv) + 0.4054
			if v >= maxIX+1 {
				return false
			}
			qz.ix[i] = uint32(v)
		}
	}
	return true
}

func (qz *quantizer) part2Bits(p *params) uint32 {
	if qz.layout.lsf {
		_, b, _ := lsfScalefactorCompress(&p.sf, qz.layout.short)
		return b
	}
	_, b := scalefactorCompress(&p.sf, qz.layout.short, [4]bool{})
	return b
}

// bits returns the total bits (part2 + part3) for parameters; ok = false on overflow.
func (qz *quantizer) bits(p *params) (uint32, bool) {
	if !qz.quantize(p) {
		return 0, false
	}
	h := huffAnalyze(&qz.ix, qz.blockType, qz.sfbLong, qz.shortRegion0())
	return qz.part2Bits(p) + h.bits, true
}

// ideal returns the ideal (noise-shaped) parameters, DESIGN §7 steps 1–4.
func (qz *quantizer) ideal() params {
	bands := qz.layout.bands
	var qbuf [39]int
	qb := qbuf[:len(bands)]
	for i := range bands {
		qb[i] = qz.bandQ(&bands[i], qz.xmin[i])
	}

	// Gain set by the coarsest band that actually needs coding (bands whose energy is
	// below the mask, q = 45, do not pin the gain).
	maxq := math.MinInt
	tail := math.MaxInt
	anySfBand := math.MinInt
	tailSlack := GetTuning().TailSlack
	for i := range bands {
		q := qb[i]
		if bands[i].sf >= 0 {
			anySfBand = max(anySfBand, q)
			if q < qHi {
				maxq = max(maxq, q)
			}
		} else {
			tail = min(tail, q+210+tailSlack)
		}
	}
	if maxq == math.MinInt {
		maxq = anySfBand
	}

	// Every scalefac_scale / preflag combination meets the mask (rounding only makes steps
	// finer); take the cheapest. Preflag widens the range of bands 11–20 by pretab, which
	// often keeps the finer scalefac_scale = 0 usable.
	preflags := []bool{false, true}
	if qz.layout.short || qz.layout.lsf {
		preflags = preflags[:1]
	}
	var best params
	bestBits := uint32(0)
	have := false
	for _, scale := range [2]bool{false, true} {
		for _, pre := range preflags {
			p := qz.candidate(qb, maxq, tail, scale, pre)
			for !qz.quantize(&p) && p.gg < 255 {
				p.gg++
			}
			b, ok := qz.bits(&p)
			if !ok {
				b = math.MaxUint32
			}
			if !have || b < bestBits {
				best, bestBits, have = p, b, true
			}
		}
	}
	return best
}

// candidate returns the ideal parameters for one scalefac_scale / preflag choice: gain pinned
// by the coarsest band (or lowered until every band's step fits the scalefactor range).
func (qz *quantizer) candidate(qb []int, maxq, tail int, scale, pre bool) params {
	bands := qz.layout.bands
	m := 2
	if scale {
		m = 4
	}
	pt := func(b *band) int {
		if pre {
			return b.pretab
		}
		return 0
	}
	lim := math.MaxInt32
	for i := range bands {
		b := &bands[i]
		if b.sf >= 0 {
			lim = min(lim, qb[i]+210+m*(b.sfmax+pt(b)))
		}
	}
	gg := min(min(maxq+210, lim), tail)
	gg = min(max(gg, 0), 255)
	p := params{gg: gg, scalefacScale: scale, preflag: pre}
	for i := range bands {
		b := &bands[i]
		if b.sf >= 0 {
			p.sf[b.sf] = min(max(ceilDiv(gg-210-qb[i], m)-pt(b), 0), b.sfmax)
		}
	}
	return p
}

func (qz *quantizer) feasible(p *params, maxBits uint32) bool {
	b, ok := qz.bits(p)
	return ok && b <= maxBits
}

// searchGG finds the smallest gg in [lo, hi] with bits ≤ maxBits, given that hi is feasible.
func (qz *quantizer) searchGG(p *params, lo, hi int, maxBits uint32) params {
	t := *p
	t.gg = lo
	if qz.feasible(&t, maxBits) {
		return t
	}
	for hi-lo > 1 {
		t.gg = (lo + hi) / 2
		if qz.feasible(&t, maxBits) {
			hi = t.gg
		} else {
			lo = t.gg
		}
	}
	t.gg = hi
	return t
}

// fit raises the global gain (sf fixed) until the granule fits maxBits.
func (qz *quantizer) fit(p *params, maxBits uint32) params {
	if qz.feasible(p, maxBits) {
		return *p
	}
	t := *p
	t.gg = 255
	if !qz.feasible(&t, maxBits) {
		// Scalefactors too costly: fall back to flat quantization.
		t = params{gg: 255}
		return qz.searchGG(&t, 0, 255, maxBits)
	}
	return qz.searchGG(p, p.gg, 255, maxBits)
}

// overNoise returns the over-noise of a quantization (Σ over bands of max(0, 10·log10(noise /
// xmin)) dB) and the index of the worst band that can still be amplified (-1 if none).
func (qz *quantizer) overNoise(p *params) (float64, int) {
	sum := 0.0
	worst, worstDB := -1, 0.0
	bands := qz.layout.bands
	for i := range bands {
		b := &bands[i]
		q := min(max(p.q(b), qTableMin), qHi)
		noise, ok := qz.bandNoise(b, q)
		if !ok {
			continue
		}
		ratio := noise / maxF(qz.xmin[i], 1e-30)
		if ratio <= 1.0 {
			continue
		}
		db := float64(10.0 * fLog10(ratio))
		sum += db
		if b.sf >= 0 {
			if p.sf[b.sf] < b.sfmax && (worst < 0 || db > worstDB) {
				worst, worstDB = b.sf, db
			}
		}
	}
	return sum, worst
}

// outerLoop (as in ISO/LAME): after the budget fit, amplify the band furthest above its
// allowed noise by one scalefactor step, refit the global gain to the budget, and keep the
// variant with the least total over-noise. p must already fit maxBits.
func (qz *quantizer) outerLoop(p *params, maxBits uint32) params {
	iters := int(satU64(GetTuning().OuterIter))
	best := *p
	bestOver, worst := qz.overNoise(p)
	cur := *p
	for it := 0; it < iters; it++ {
		if worst < 0 {
			break
		}
		if bestOver <= 0.0 {
			break
		}
		cur.sf[worst]++
		t := cur
		t.gg = 255
		if !qz.feasible(&t, maxBits) {
			break
		}
		cur = qz.searchGG(&cur, cur.gg, 255, maxBits)
		over, w := qz.overNoise(&cur)
		worst = w
		if over < bestOver {
			bestOver = over
			best = cur
		}
	}
	return best
}

// fill lowers the global gain (sf fixed) to use up to target bits.
func (qz *quantizer) fill(p *params, target uint32) params {
	if !qz.feasible(p, target) {
		return qz.fit(p, target)
	}
	return qz.searchGG(p, max(p.gg-60, 0), p.gg, target)
}

// finish does the final quantization and Huffman analysis, into c.
func (qz *quantizer) finish(p *params, c *coded) *coded {
	if !qz.quantize(p) {
		panic("finish() called with overflowing parameters")
	}
	*c = coded{blockType: qz.blockType, params: *p, ix: qz.ix, neg: qz.neg}
	c.huff = huffAnalyze(&qz.ix, qz.blockType, qz.sfbLong, qz.shortRegion0())
	if qz.layout.lsf {
		cc, b, preflag := lsfScalefactorCompress(&p.sf, qz.layout.short)
		if preflag {
			// Same step sizes, signalled through pretab.
			for i := 11; i < 21; i++ {
				c.params.sf[i] -= pretab[i]
			}
			c.params.preflag = true
		}
		c.scalefacCompress, c.part2Bits = cc, b
	} else {
		c.scalefacCompress, c.part2Bits = scalefactorCompress(&p.sf, qz.layout.short, [4]bool{})
	}
	return c
}
