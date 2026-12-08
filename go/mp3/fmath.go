package mp3

import "math"

var posInf = math.Inf(1)

// powi is Rust's f64::powi (compiler-rt __powidf2: binary exponentiation).
func powi(a float64, n int) float64 {
	neg := n < 0
	if neg {
		n = -n
	}
	r := 1.0
	for {
		if n&1 != 0 {
			r = float64(r * a)
		}
		n /= 2
		if n == 0 {
			break
		}
		a = float64(a * a)
	}
	if neg {
		return 1 / r
	}
	return r
}
