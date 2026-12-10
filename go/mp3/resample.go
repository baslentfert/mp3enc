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

// resampler is the streaming form: process returns every output sample whose kernel lies
// inside the input seen so far, finish the rest (input beyond the end counts as zero). The
// output equals resample on the whole signal.
type resampler struct {
	up, down int
	kernels  [][]float64
	// Input still needed, starting at absolute index inBase; inCount samples received in all.
	input   []float64
	inBase  int
	inCount int
	// Next output sample.
	next int
}

// newResampler converts from `from` Hz to `to` Hz (to < from), lowpass at cutoff Hz.
func newResampler(from, to uint32, cutoff float64) *resampler {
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
	return &resampler{up: up, down: down, kernels: kernels}
}

// process adds input and returns the output samples that are complete.
func (r *resampler) process(x []float64) []float64 {
	r.input = append(r.input, x...)
	r.inCount += len(x)
	// Output m is complete once its last tap ⌊m·down/up⌋ + HALF is inside the input:
	// m·down/up ≤ k ⇔ m < ⌈(k+1)·up/down⌉.
	k := r.inCount - 1 - resHalf
	end := 0
	if k >= 0 {
		end = ((k+1)*r.up + r.down - 1) / r.down
	}
	return r.produce(end)
}

// finish returns the remaining output.
func (r *resampler) finish() []float64 {
	return r.produce((r.inCount*r.up + r.down - 1) / r.down)
}

func (r *resampler) produce(end int) []float64 {
	if end <= r.next {
		return nil
	}
	out := make([]float64, end-r.next)
	for m := r.next; m < end; m++ {
		pos := m * r.down // in units of 1/up input samples
		i0, p := pos/r.up, pos%r.up
		k := r.kernels[p]
		acc := 0.0
		for j, h := range k {
			idx := i0 + j - (resHalf - 1)
			if idx >= 0 && idx < r.inCount {
				acc += float64(r.input[idx-r.inBase] * h)
			}
		}
		out[m-r.next] = acc
	}
	r.next = end
	// Drop input no later output reaches.
	if keep := r.next*r.down/r.up - (resHalf - 1); keep-r.inBase > 16384 {
		n := keep - r.inBase
		r.input = r.input[:copy(r.input, r.input[n:])]
		r.inBase = keep
	}
	return out
}

// resample resamples one whole channel from `from` Hz to `to` Hz (to < from), lowpass at cutoff Hz.
func resample(x []float64, from, to uint32, cutoff float64) []float64 {
	r := newResampler(from, to, cutoff)
	return append(r.process(x), r.finish()...)
}
