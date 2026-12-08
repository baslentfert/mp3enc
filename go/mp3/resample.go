package mp3

// Sample-rate conversion for low bitrates (DESIGN §0): polyphase windowed sinc (Kaiser) with a
// centred kernel: no net delay, so gapless timing is preserved.

import "math"

// Taps on each side of the centre (input samples).
const (
	resHalf    = 32
	kaiserBeta = 8.0
)

func gcd(a, b uint32) uint32 {
	for b != 0 {
		a, b = b, a%b
	}
	return a
}

// besselI0 is the modified Bessel function of the first kind, order 0 (series).
func besselI0(x float64) float64 {
	sum, term, k := 1.0, 1.0, 1.0
	for term > float64(1e-12*sum) {
		term = float64(term * powi(x/float64(2.0*k), 2))
		sum += term
		k += 1.0
	}
	return sum
}

// resample resamples one channel from `from` Hz to `to` Hz (to < from), lowpass at cutoff Hz.
func resample(x []float64, from, to uint32, cutoff float64) []float64 {
	g := gcd(from, to)
	up, down := int(to/g), int(from/g)
	fc := cutoff / float64(from) // normalized to the input rate
	norm := besselI0(kaiserBeta)
	// Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
	kernels := make([][]float64, up)
	for p := 0; p < up; p++ {
		frac := float64(p) / float64(up)
		taps := make([]float64, 2*resHalf)
		for j := range taps {
			d := (float64(j) - (float64(resHalf) - 1.0)) - frac // distance to the output instant
			var sinc float64
			if math.Abs(d) < 1e-12 {
				sinc = 2.0 * fc
			} else {
				sinc = fSin(float64(float64(float64(2.0*math.Pi)*fc)*d)) / float64(math.Pi*d)
			}
			r := d / float64(resHalf)
			w := 0.0
			if math.Abs(r) < 1.0 {
				w = besselI0(float64(kaiserBeta*math.Sqrt(1.0-float64(r*r)))) / norm
			}
			taps[j] = float64(sinc * w)
		}
		// Unity DC gain per phase.
		s := 0.0
		for _, t := range taps {
			s += t
		}
		for j := range taps {
			taps[j] /= s
		}
		kernels[p] = taps
	}
	nOut := (len(x)*up + down - 1) / down
	out := make([]float64, nOut)
	for m := 0; m < nOut; m++ {
		pos := m * down // in units of 1/up input samples
		i0, p := pos/up, pos%up
		k := kernels[p]
		acc := 0.0
		for j, h := range k {
			idx := i0 + j - (resHalf - 1)
			if idx >= 0 && idx < len(x) {
				acc += float64(x[idx] * h)
			}
		}
		out[m] = acc
	}
	return out
}
