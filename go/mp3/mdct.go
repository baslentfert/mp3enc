package mp3

// MDCT (long / start / short / stop windows), alias reduction and MDCT-domain lowpass.

import "math"

var aliasC = [8]float64{-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037}

type mdct struct {
	// Long windows indexed by block type (index 2 unused).
	win      [4][36]float64
	cs, ca   [8]float64
	lpLong   [576]float64
	lpShort  [192]float64
	sfbShort [14]int
}

// lowpassGain is the cosine-tapered lowpass gain for a line at frequency f.
func lowpassGain(f, cutoff float64) float64 {
	t0 := float64(0.94 * cutoff)
	switch {
	case f >= cutoff:
		return 0.0
	case f >= t0:
		return float64(0.5 * (1.0 + fCos(float64(math.Pi*(f-t0))/(cutoff-t0))))
	}
	return 1.0
}

func newMdct(fs uint32, cutoff float64, sfbShort [14]int) *mdct {
	m := &mdct{sfbShort: sfbShort}
	long := func(n int) float64 { return winSinLong[n] }
	short := func(n int) float64 { return winSinShort[n] }
	for n := 0; n < 36; n++ {
		m.win[0][n] = long(n)
		switch {
		case n <= 17:
			m.win[1][n] = long(n)
		case n <= 23:
			m.win[1][n] = 1.0
		case n <= 29:
			m.win[1][n] = short(n - 18)
		default:
			m.win[1][n] = 0.0
		}
		switch {
		case n <= 5:
			m.win[3][n] = 0.0
		case n <= 11:
			m.win[3][n] = short(n - 6)
		case n <= 17:
			m.win[3][n] = 1.0
		default:
			m.win[3][n] = long(n)
		}
	}
	for i := 0; i < 8; i++ {
		d := math.Sqrt(1.0 + float64(aliasC[i]*aliasC[i]))
		m.cs[i] = 1.0 / d
		m.ca[i] = aliasC[i] / d
	}
	half := float64(fs) / 2.0
	for i := range m.lpLong {
		m.lpLong[i] = lowpassGain(float64((float64(i)+0.5)*half)/576.0, cutoff)
	}
	for j := range m.lpShort {
		m.lpShort[j] = lowpassGain(float64((float64(j)+0.5)*half)/192.0, cutoff)
	}
	return m
}

// transform transforms one granule of one channel. prev/cur are the subband samples of
// granules g−1 and g. Output xr is in bitstream order (short blocks reordered).
func (m *mdct) transform(prev, cur *subbands, blockType uint8, xr *[576]float64) {
	var z [36]float64
	if blockType == 2 {
		var xs [3][192]float64
		for sb := 0; sb < 32; sb++ {
			for n := 0; n < 18; n++ {
				z[n] = prev[n][sb]
				z[n+18] = cur[n][sb]
			}
			for w := 0; w < 3; w++ {
				var y [12]float64
				for n := 0; n < 12; n++ {
					y[n] = float64(z[6+6*w+n] * winSinShort[n])
				}
				for k := 0; k < 6; k++ {
					c := &mdctCosShort[k]
					s := 0.0
					for n := 0; n < 12; n++ {
						s += float64(c[n] * y[n])
					}
					xs[w][6*sb+k] = float64(s * m.lpShort[6*sb+k])
				}
			}
		}
		// Reorder into bitstream order: band s, window w, frequency.
		for s := 0; s < 13; s++ {
			b0, b1 := m.sfbShort[s], m.sfbShort[s+1]
			width := b1 - b0
			for w := 0; w < 3; w++ {
				dst := 3*b0 + w*width
				copy(xr[dst:dst+width], xs[w][b0:b1])
			}
		}
		return
	}
	win := &m.win[blockType]
	for sb := 0; sb < 32; sb++ {
		for n := 0; n < 18; n++ {
			z[n] = float64(prev[n][sb] * win[n])
			z[n+18] = float64(cur[n][sb] * win[n+18])
		}
		// Three lines at a time: independent sums, each in the reference order.
		for k := 0; k < 18; k += 3 {
			c0, c1, c2 := &mdctCosLong[k], &mdctCosLong[k+1], &mdctCosLong[k+2]
			s0, s1, s2 := 0.0, 0.0, 0.0
			for n := 0; n < 36; n++ {
				zn := z[n]
				s0 += float64(c0[n] * zn)
				s1 += float64(c1[n] * zn)
				s2 += float64(c2[n] * zn)
			}
			o := xr[18*sb+k : 18*sb+k+3]
			o[0], o[1], o[2] = s0, s1, s2
		}
	}
	// Alias reduction butterflies between adjacent subbands.
	for sb := 1; sb < 32; sb++ {
		for i := 0; i < 8; i++ {
			iu, id := 18*sb-1-i, 18*sb+i
			u, d := xr[iu], xr[id]
			xr[iu] = float64(u*m.cs[i]) + float64(d*m.ca[i])
			xr[id] = float64(d*m.cs[i]) - float64(u*m.ca[i])
		}
	}
	for i := range xr {
		xr[i] = float64(xr[i] * m.lpLong[i])
	}
}
