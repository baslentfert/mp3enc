package mp3

// Perceptual tuning parameters. Defaults are the values in DESIGN.md; for automated tuning
// they can be overridden at run time with MP3_TUNE="name=value,name=value" (as in Rust).

import (
	"fmt"
	"math"
	"os"
	"strconv"
	"strings"
	"sync"
)

type Tuning struct {
	// ATH offset in dB (full-scale = 1.0 spectrum).
	Ath float64
	// ATH offset at high rates: Ath up to AthK0 kbps per channel, AthHi from AthK1,
	// linear in between. CBR only.
	AthHi, AthK0, AthK1 float64
	// Tonal masking offset: max(Tmn, TmnBark + z) dB.
	Tmn, TmnBark float64
	// Noise masking offset in dB.
	Nmt float64
	// Tonality = clamp((−sfm − TonLo) / TonRange, 0, 1).
	TonLo, TonRange float64
	// Neighbourhood extension (lines) for the flatness measure.
	TonExt int
	// Pre-echo control: max threshold rise per long granule / per short window.
	LongEcho, ShortEcho float64
	// Short blocks never demand more than this SNR (dB) per band.
	ShortSnr float64
	// Floor the previous granule's threshold at the ATH for pre-echo limiting (0 = off).
	EchoAth float64
	// Extra step allowance for the band without scalefactor.
	TailSlack   int
	AttackRatio float64
	// MS is chosen when PE_MS < MsBias · PE_LR.
	MsBias float64
	// CBR quality offset in dB.
	CbrQ float64
	// Share of the reservoir granule 0 may take.
	ResvFrac float64
	// Multiplier on the default lowpass frequency.
	LpScale float64
	// Allowed-noise tilt in dB per bark relative to bark 10.
	Tilt float64
	// VBR quality offset added to the per-level table (relative to −15.5).
	VbrBase float64
	// Encode at 32 kHz when the lowpass is at or below this (Hz); 0 disables.
	ResampleLp float64
	// Outer-loop iterations after a budget fit (0 = off).
	OuterIter float64
	// CBR encodes as MPEG-2 LSF up to this many kbps per channel (0 disables).
	LsfKbps float64
	// VBR encodes as MPEG-2 LSF from this V level up (10 disables).
	LsfVbr float64
	// Extra VBR Q_DB when coding at an LSF rate.
	LsfQ float64
}

// DefaultTuning returns the tuned defaults.
func DefaultTuning() Tuning {
	return Tuning{
		Ath: -106.0, AthHi: -160.0, AthK0: 48.0, AthK1: 64.0,
		Tmn: 30.8, TmnBark: 12.5, Nmt: 13.125,
		TonLo: 5.4, TonRange: 27.6, TonExt: 27,
		LongEcho: 2.25, ShortEcho: 3.9, ShortSnr: 27.6, EchoAth: 1.0,
		TailSlack: 8, AttackRatio: 2.0, MsBias: 1.25, CbrQ: -6.972,
		ResvFrac: 0.6, LpScale: 1.024, Tilt: 0.95, VbrBase: -15.5,
		ResampleLp: 17500.0, OuterIter: 8.0, LsfKbps: 40.0, LsfVbr: 6.0, LsfQ: 0.0,
	}
}

// AthAt is the ATH offset in dB for a stream of kbpsPerCh kbps per coded channel.
func (t *Tuning) AthAt(kbpsPerCh float64) float64 {
	d := t.AthK1 - t.AthK0
	if d < 1e-9 {
		d = 1e-9
	}
	x := clampF((kbpsPerCh-t.AthK0)/d, 0, 1)
	return t.Ath + float64(x*(t.AthHi-t.Ath))
}

func tuningFromEnv() Tuning {
	t := DefaultTuning()
	spec, ok := os.LookupEnv("MP3_TUNE")
	if !ok {
		return t
	}
	for _, item := range strings.Split(spec, ",") {
		if item == "" {
			continue
		}
		k, v, found := strings.Cut(item, "=")
		if !found {
			panic(fmt.Sprintf("MP3_TUNE: bad item %s", item))
		}
		x, err := strconv.ParseFloat(strings.TrimSpace(v), 64)
		if err != nil {
			panic(fmt.Sprintf("MP3_TUNE: bad value %s", item))
		}
		switch strings.TrimSpace(k) {
		case "ath":
			t.Ath = x
		case "ath_hi":
			t.AthHi = x
		case "ath_k0":
			t.AthK0 = x
		case "ath_k1":
			t.AthK1 = x
		case "tmn":
			t.Tmn = x
		case "tmn_bark":
			t.TmnBark = x
		case "nmt":
			t.Nmt = x
		case "ton_lo":
			t.TonLo = x
		case "ton_range":
			t.TonRange = x
		case "ton_ext":
			t.TonExt = int(satU64(maxF(math.Round(x), 0)))
		case "long_echo":
			t.LongEcho = x
		case "short_echo":
			t.ShortEcho = x
		case "short_snr":
			t.ShortSnr = x
		case "echo_ath":
			t.EchoAth = x
		case "tail_slack":
			t.TailSlack = int(satI32(math.Round(x)))
		case "attack_ratio":
			t.AttackRatio = x
		case "ms_bias":
			t.MsBias = x
		case "cbr_q":
			t.CbrQ = x
		case "resv_frac":
			t.ResvFrac = x
		case "lp_scale":
			t.LpScale = x
		case "tilt":
			t.Tilt = x
		case "vbr_base":
			t.VbrBase = x
		case "resample_lp":
			t.ResampleLp = x
		case "outer_iter":
			t.OuterIter = x
		case "lsf_kbps":
			t.LsfKbps = x
		case "lsf_vbr":
			t.LsfVbr = x
		case "lsf_q":
			t.LsfQ = x
		default:
			panic(fmt.Sprintf("MP3_TUNE: unknown parameter %s", strings.TrimSpace(k)))
		}
	}
	return t
}

var (
	tuningOnce sync.Once
	tuningVal  Tuning
)

// GetTuning returns the process-wide tuning (defaults, overridden by MP3_TUNE).
func GetTuning() *Tuning {
	tuningOnce.Do(func() { tuningVal = tuningFromEnv() })
	return &tuningVal
}

// --- small numeric helpers with Rust semantics ---

func clampF(x, lo, hi float64) float64 {
	if x < lo {
		x = lo
	}
	if x > hi {
		x = hi
	}
	return x
}

// minF / maxF behave like Rust's f64::min / f64::max: a NaN operand is ignored (unlike
// math.Min / math.Max, which propagate it).
func minF(a, b float64) float64 {
	if b < a || a != a {
		return b
	}
	return a
}

func maxF(a, b float64) float64 {
	if b > a || a != a {
		return b
	}
	return a
}

// satI32 converts like Rust's `as i32` (saturating, NaN → 0).
func satI32(x float64) int32 {
	switch {
	case x != x:
		return 0
	case x >= 2147483647:
		return math.MaxInt32
	case x <= -2147483648:
		return math.MinInt32
	}
	return int32(x)
}

// satU64 converts like Rust's `as u64` / `as usize` (saturating, NaN → 0).
func satU64(x float64) uint64 {
	switch {
	case x != x || x <= 0:
		return 0
	case x >= 18446744073709551615:
		return math.MaxUint64
	}
	return uint64(x)
}

// satU8 converts like Rust's `as u8`.
func satU8(x float64) uint8 {
	switch {
	case x != x || x <= 0:
		return 0
	case x >= 255:
		return 255
	}
	return uint8(x)
}
