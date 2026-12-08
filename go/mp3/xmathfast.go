package mp3

// Fast paths for the correctly rounded functions of xmath.go: a table-driven double-double
// evaluation with ~2^-64 relative error, accepted when a rounding test proves the double
// result unambiguous; otherwise (a fraction of a percent of calls) the slow ~2^-100 path.

import "math"

// roundTestC: hi is the correctly rounded result if hi == hi + lo·roundTestC, provided the
// relative error of hi+lo is below 2^-61 (CRlibm-style rounding test, δ = 2^-7 ≥ ε·2^54).
const roundTestC = 1.0 + 1.0/128

// accept performs the rounding test on a normalized double-double.
func accept(y dd) bool {
	return y.hi == y.hi+float64(y.lo*roundTestC)
}

// exp table: 2^(j/64) as double-double, j = 0..63.
var exp2Tab [64]dd

// Cody–Waite split of ln2/64: high part with 32 significant bits (k·hi exact for |k| < 2^21).
var (
	ln2o64Hi = math.Float64frombits(math.Float64bits(0x1.62e42fefa39efp-1/64) &^ (1<<21 - 1))
	ln2o64Lo = ddAdd(ddMulF(ddLn2, 1.0/64), dd{-ln2o64Hi, 0}) // remainder as double-double
)

// log table: for mantissa m in [1, 2) with top 7 fraction bits j, c_j ≈ 1/(1 + (j+½)/128)
// with 8 significant bits (so m·c_j − 1 is exact with FMA) and −ln c_j as double-double.
var (
	logC      [128]float64
	logNegLnC [128]dd
)

func init() {
	for j := 0; j < 64; j++ {
		// 2^(j/64) = e^(j·ln2/64) via the slow path.
		e, k := expDD(ddMulF(ddLn2, float64(j)/64))
		exp2Tab[j] = quickTwoSum(math.Ldexp(e.hi, k), math.Ldexp(e.lo, k))
	}
	for j := 0; j < 128; j++ {
		c := 1 / (1 + (float64(j)+0.5)/128)
		frac, ex := math.Frexp(c)
		c = math.Ldexp(math.Round(math.Ldexp(frac, 8)), ex-8)
		logC[j] = c
		logNegLnC[j] = ddNeg(logDD(c))
	}
}

// fastExpDD evaluates e^a (a double-double) as hi·2^k with relative error < 2^-64.
// ok = false outside the range handled here.
func fastExpDD(a dd) (dd, int, bool) {
	if !(a.hi > -700 && a.hi < 700) {
		return dd{}, 0, false
	}
	kf := math.Round(a.hi * (64 / 0x1.62e42fefa39efp-1))
	k := int(kf)
	// r = a − k·ln2/64
	rh := a.hi - float64(kf*ln2o64Hi) // exact (Sterbenz, k·hi exact)
	r := twoSum(rh, a.lo)
	r = ddAdd(r, ddNeg(ddMulF(ln2o64Lo, kf)))
	// e^r − 1 = r + r²/2 + r³/6 + … ; |r| ≤ 0.0055: r + r²/2 in double-double, the rest in double.
	x := r.hi
	tail := float64(x*x) * x * (1.0/6 + x*(1.0/24+x*(1.0/120+x*(1.0/720+x*(1.0/5040+x*(1.0/40320))))))
	r2 := ddMul(r, r)
	p := ddAdd(r, dd{r2.hi * 0.5, r2.lo * 0.5})
	p = ddAdd(p, dd{tail, 0})
	// 2^(j/64)·(1 + p)
	j := k & 63
	t := exp2Tab[j]
	prod := ddMul(t, p)
	y := ddAdd(t, prod)
	return y, (k - j) / 64, true
}

// fastLogDD evaluates ln x (x > 0 finite, normal) with relative error < 2^-66.
func fastLogDD(x float64) dd {
	if x >= 1-1.0/128 && x <= 1+1.0/128 {
		r := x - 1 // exact
		return log1pSmall(r)
	}
	bits := math.Float64bits(x)
	e := int(bits>>52&0x7FF) - 1023
	m := math.Float64frombits(bits&(1<<52-1) | 1023<<52) // [1, 2)
	j := int(bits >> 45 & 127)
	r := math.FMA(m, logC[j], -1) // exact
	l := log1pSmall(r)
	l = ddAdd(l, logNegLnC[j])
	if e != 0 {
		ef := float64(e)
		el := twoProd(ef, ddLn2.hi)
		el.lo += float64(ef * ddLn2.lo)
		l = ddAdd(quickTwoSum(el.hi, el.lo), l)
	}
	return l
}

// log1pSmall returns ln(1+r) for |r| ≤ 2^-6.9 (r exact) as a double-double.
func log1pSmall(r float64) dd {
	// r − r²/2 in double-double, r³/3 − r⁴/4 + … in double.
	tail := float64(r*r) * r * (1.0/3 + r*(-1.0/4+r*(1.0/5+r*(-1.0/6+r*(1.0/7+r*(-1.0/8+r*(1.0/9+r*(-1.0/10+r*(1.0/11)))))))))
	r2 := twoProd(r, r)
	s := twoSum(r, -0.5*r2.hi)
	s.lo += float64(-0.5*r2.lo) + tail
	return quickTwoSum(s.hi, s.lo)
}

func fastNormal(x float64) bool {
	return x >= 0x1p-1000 && x <= 0x1p1000
}

// fLog is ln x, correctly rounded.
func fLog(x float64) float64 {
	if fastNormal(x) {
		if y := fastLogDD(x); accept(y) {
			return y.hi
		}
	}
	return xlog(x)
}

// fLog10 is log10 x, correctly rounded.
func fLog10(x float64) float64 {
	if fastNormal(x) {
		if y := ddMul(fastLogDD(x), ddInvL10); accept(y) {
			return y.hi
		}
	}
	return xlog10(x)
}

// fLog2 is log2 x, correctly rounded.
func fLog2(x float64) float64 {
	if fastNormal(x) {
		if frac, e := math.Frexp(x); frac == 0.5 {
			return float64(e - 1)
		}
		if y := ddMul(fastLogDD(x), ddInvL2); accept(y) {
			return y.hi
		}
	}
	return xlog2(x)
}

// fExp is e^x, correctly rounded.
func fExp(x float64) float64 {
	if y, k, ok := fastExpDD(dd{x, 0}); ok && k > -1000 && k < 1000 {
		y = dd{math.Ldexp(y.hi, k), math.Ldexp(y.lo, k)}
		if accept(y) {
			return y.hi
		}
	}
	return xexp(x)
}

// fPow is x^y, correctly rounded (fast path for x = 10, the run-time case).
func fPow(x, y float64) float64 {
	if x == 10 && y != 0 && !math.IsNaN(y) && math.Abs(y) < 300 {
		t := twoProd(y, ddLn10.hi)
		t.lo += float64(y * ddLn10.lo)
		t = quickTwoSum(t.hi, t.lo)
		if e, k, ok := fastExpDD(t); ok && k > -1000 && k < 1000 {
			e = dd{math.Ldexp(e.hi, k), math.Ldexp(e.lo, k)}
			if accept(e) {
				return e.hi
			}
		}
	}
	return xpow(x, y)
}

func fSin(x float64) float64 { return xsin(x) }
func fCos(x float64) float64 { return xcos(x) }
