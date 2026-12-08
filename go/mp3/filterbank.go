package mp3

// Polyphase analysis filterbank (ISO 11172-3 §C.1.3).

// Analysis window C[i].
var fbWindow = func() *[512]float64 {
	var c [512]float64
	for i, w := range enwindowInt {
		c[i] = float64(w) / float64(uint32(1)<<21)
	}
	return &c
}()

// subbands of one granule: 18 time slots × 32 subbands.
type subbands [18][32]float64

// analysis is the per-channel state (512-sample FIFO, newest sample at index 0).
type analysis struct {
	x [512]float64
}

// granule filters 576 new PCM samples (full scale = 1.0) into 18×32 subband samples.
// Odd slots of odd subbands are negated (frequency inversion, undone by the decoder).
func (a *analysis) granule(pcm []float64, out *subbands) {
	c := fbWindow
	for slot := 0; slot < 18; slot++ {
		copy(a.x[32:512], a.x[0:480])
		for i := 0; i < 32; i++ {
			a.x[31-i] = pcm[32*slot+i]
		}
		var y [64]float64
		for i := 0; i < 64; i++ {
			s := 0.0
			for j := 0; j < 8; j++ {
				s += float64(c[i+64*j] * a.x[i+64*j])
			}
			y[i] = s
		}
		row := &out[slot]
		// Four subbands at a time: independent sums (each in the reference order) hide the
		// floating-point add latency.
		for k := 0; k < 32; k += 4 {
			m0, m1, m2, m3 := &fbCos[k], &fbCos[k+1], &fbCos[k+2], &fbCos[k+3]
			s0, s1, s2, s3 := 0.0, 0.0, 0.0, 0.0
			for i := 0; i < 64; i++ {
				yi := y[i]
				s0 += float64(m0[i] * yi)
				s1 += float64(m1[i] * yi)
				s2 += float64(m2[i] * yi)
				s3 += float64(m3[i] * yi)
			}
			if slot%2 == 1 {
				s1, s3 = -s1, -s3
			}
			row[k], row[k+1], row[k+2], row[k+3] = s0, s1, s2, s3
		}
	}
}
