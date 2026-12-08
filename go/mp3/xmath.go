package mp3

// Correctly rounded (in all but astronomically rare cases) elementary functions.
//
// Go's math package is accurate to about 1 ulp, but the Rust reference implementation uses the
// platform libm (Apple's, or musl's in WebAssembly), whose results are the correctly rounded
// ones. A last-bit difference in a table or threshold occasionally flips a quantizer decision,
// so to produce bit-identical streams these functions are evaluated in double-double
// arithmetic (~100 bits) and rounded once.

import "math"

// dd is an unevaluated sum hi + lo with |lo| ≤ ulp(hi)/2.
type dd struct{ hi, lo float64 }

func twoSum(a, b float64) dd {
	s := a + b
	bb := s - a
	return dd{s, (a - (s - bb)) + (b - bb)}
}

func quickTwoSum(a, b float64) dd {
	s := a + b
	return dd{s, b - (s - a)}
}

func twoProd(a, b float64) dd {
	p := float64(a * b)
	return dd{p, math.FMA(a, b, -p)}
}

func ddAdd(a, b dd) dd {
	s := twoSum(a.hi, b.hi)
	t := twoSum(a.lo, b.lo)
	s.lo += t.hi
	s = quickTwoSum(s.hi, s.lo)
	s.lo += t.lo
	return quickTwoSum(s.hi, s.lo)
}

func ddNeg(a dd) dd { return dd{-a.hi, -a.lo} }

func ddMul(a, b dd) dd {
	p := twoProd(a.hi, b.hi)
	p.lo += float64(a.hi*b.lo) + float64(a.lo*b.hi)
	return quickTwoSum(p.hi, p.lo)
}

func ddMulF(a dd, b float64) dd {
	p := twoProd(a.hi, b)
	p.lo += float64(a.lo * b)
	return quickTwoSum(p.hi, p.lo)
}

func ddDiv(a, b dd) dd {
	q1 := a.hi / b.hi
	r := ddAdd(a, ddNeg(ddMulF(b, q1)))
	q2 := r.hi / b.hi
	r = ddAdd(r, ddNeg(ddMulF(b, q2)))
	q3 := r.hi / b.hi
	q := quickTwoSum(q1, q2)
	return ddAdd(q, dd{q3, 0})
}

var (
	ddLn2    = dd{0x1.62e42fefa39efp-1, 0x1.abc9e3b39803fp-56}
	ln2c     = 0x1.7b57a079a1934p-111
	ddLn10   = dd{0x1.26bb1bbb55516p+1, -0x1.f48ad494ea3e9p-53}
	ddInvL10 = dd{0x1.bcb7b1526e50ep-2, 0x1.95355baaafad3p-57}
	ddInvL2  = dd{0x1.71547652b82fep+0, 0x1.777d0ffda0d24p-56}
	pio2a    = 0x1.921fb54442d18p+0
	pio2b    = 0x1.1a62633145c07p-54
	pio2c    = -0x1.f1976b7ed8fbcp-110
	// invFact[n] = 1/n! as double-double.
	invFact [32]dd
)

func init() {
	f := 1.0
	for n := 0; n < len(invFact); n++ {
		if n > 0 {
			f = float64(f * float64(n)) // exact up to 22!, close enough beyond (terms are tiny)
		}
		invFact[n] = ddDiv(dd{1, 0}, dd{f, 0})
	}
}

// expDD returns e^a for a double-double argument.
func expDD(a dd) (dd, int) {
	k := math.Round(a.hi / ddLn2.hi)
	// r = a − k·ln2, with k·ln2 to ~160 bits.
	p := twoProd(k, ddLn2.hi)
	q := twoProd(k, ddLn2.lo)
	r := ddAdd(a, ddNeg(p))
	r = ddAdd(r, ddNeg(q))
	r = ddAdd(r, dd{float64(-k * ln2c), 0})
	// e^r = (e^(r/1024))^1024, kept as expm1 to preserve precision.
	s := dd{math.Ldexp(r.hi, -10), math.Ldexp(r.lo, -10)}
	pm := invFact[10]
	for n := 9; n >= 1; n-- {
		pm = ddAdd(ddMul(pm, s), invFact[n])
	}
	pm = ddMul(pm, s)
	for i := 0; i < 10; i++ {
		// (1+p)² − 1 = 2p + p²
		pm = ddAdd(dd{float64(2 * pm.hi), float64(2 * pm.lo)}, ddMul(pm, pm))
	}
	return ddAdd(dd{1, 0}, pm), int(k)
}

func ldexpDD(a dd, k int) float64 {
	v := a.hi + a.lo
	return math.Ldexp(v, k)
}

func xexp(x float64) float64 {
	switch {
	case math.IsNaN(x):
		return x
	case x > 709.8:
		return math.Inf(1)
	case x < -745.2:
		return 0
	}
	e, k := expDD(dd{x, 0})
	return ldexpDD(e, k)
}

// logDD returns ln(x) for x > 0 (finite) as a double-double.
func logDD(x float64) dd {
	y0 := math.Log(x)
	if x == 1 {
		return dd{0, 0}
	}
	// ln x = y0 + ln(x·e^−y0) = y0 + ln(1+t), t tiny.
	e, k := expDD(dd{-y0, 0})
	t := ddMulF(e, x)
	t = dd{math.Ldexp(t.hi, k), math.Ldexp(t.lo, k)}
	t = ddAdd(t, dd{-1, 0})
	// ln(1+t) ≈ t − t²/2 + t³/3
	t2 := ddMul(t, t)
	corr := ddAdd(t, ddNeg(dd{t2.hi / 2, t2.lo / 2}))
	corr = ddAdd(corr, dd{float64(t2.hi*t.hi) / 3, 0})
	return ddAdd(dd{y0, 0}, corr)
}

func xlog(x float64) float64 {
	if !(x > 0) || math.IsInf(x, 1) {
		return math.Log(x)
	}
	l := logDD(x)
	return l.hi + l.lo
}

func xlog10(x float64) float64 {
	if !(x > 0) || math.IsInf(x, 1) {
		return math.Log10(x)
	}
	l := ddMul(logDD(x), ddInvL10)
	return l.hi + l.lo
}

func xlog2(x float64) float64 {
	if !(x > 0) || math.IsInf(x, 1) {
		return math.Log2(x)
	}
	frac, exp := math.Frexp(x)
	if frac == 0.5 {
		return float64(exp - 1)
	}
	l := ddMul(logDD(x), ddInvL2)
	return l.hi + l.lo
}

// xpow returns x^y for x ≥ 0 (the only case the encoder needs; others fall back to math.Pow).
func xpow(x, y float64) float64 {
	switch {
	case y == 0 || x == 1:
		return 1
	case x < 0 || math.IsNaN(x) || math.IsNaN(y) || math.IsInf(x, 0) || math.IsInf(y, 0) || x == 0:
		return math.Pow(x, y)
	}
	var l dd
	if x == 10 {
		l = ddLn10
	} else {
		l = logDD(x)
	}
	a := ddMulF(l, y)
	switch {
	case a.hi > 709.8:
		return math.Inf(1)
	case a.hi < -745.2:
		return 0
	}
	e, k := expDD(a)
	return ldexpDD(e, k)
}

// sinCosDD returns sin and cos of the reduced argument r, |r| ≤ π/4.
func sinCosDD(r dd) (dd, dd) {
	r2 := ddMul(r, r)
	// sin r = r·(1 − r²/3! + r⁴/5! − …), cos r = 1 − r²/2! + r⁴/4! − …
	s := invFact[27]
	for n := 25; n >= 1; n -= 2 {
		s = ddMul(s, r2)
		s = ddNeg(s)
		s = ddAdd(s, invFact[n])
	}
	s = ddMul(s, r)
	c := invFact[28]
	for n := 26; n >= 0; n -= 2 {
		c = ddMul(c, r2)
		c = ddNeg(c)
		c = ddAdd(c, invFact[n])
	}
	return s, c
}

// reduce returns r = x − k·π/2 and k mod 4.
func reduce(x float64) (dd, int, bool) {
	k := math.Round(x / pio2a)
	if math.Abs(k) > 1<<26 {
		return dd{}, 0, false
	}
	r := ddAdd(dd{x, 0}, ddNeg(twoProd(k, pio2a)))
	r = ddAdd(r, ddNeg(twoProd(k, pio2b)))
	r = ddAdd(r, dd{float64(-k * pio2c), 0})
	return r, int(int64(k) & 3), true
}

func sinCosX(x float64) (dd, dd, bool) {
	r, q, ok := reduce(x)
	if !ok {
		return dd{}, dd{}, false
	}
	s, c := sinCosDD(r)
	switch q {
	case 1:
		s, c = c, ddNeg(s)
	case 2:
		s, c = ddNeg(s), ddNeg(c)
	case 3:
		s, c = ddNeg(c), s
	}
	return s, c, true
}

func xsin(x float64) float64 {
	if x == 0 || math.IsNaN(x) || math.IsInf(x, 0) {
		return math.Sin(x)
	}
	s, _, ok := sinCosX(x)
	if !ok {
		return math.Sin(x)
	}
	return s.hi + s.lo
}

func xcos(x float64) float64 {
	if math.IsNaN(x) || math.IsInf(x, 0) {
		return math.Cos(x)
	}
	_, c, ok := sinCosX(x)
	if !ok {
		return math.Cos(x)
	}
	return c.hi + c.lo
}

func xatan(x float64) float64 {
	if x == 0 || math.IsNaN(x) || math.IsInf(x, 0) {
		return math.Atan(x)
	}
	y0 := math.Atan(x)
	s, c, _ := sinCosX(y0)
	// Newton on f(y) = sin y − x·cos y.
	f := ddAdd(s, ddNeg(ddMulF(c, x)))
	fp := ddAdd(c, ddMulF(s, x))
	y := ddAdd(dd{y0, 0}, ddNeg(ddDiv(f, fp)))
	return y.hi + y.lo
}
