package mp3

// Frame loop: analysis, psy, stereo decision, rate control and stream assembly.

import (
	"fmt"
	"math"
	"os"
	"slices"
	"strconv"
	"strings"
)

// TotalLag is the encoder + decoder delay in samples, measured with a click (DESIGN §9).
const TotalLag = 1057

// 1/√2 (Rust's FRAC_1_SQRT_2).
const frac1Sqrt2 = 0.70710678118654752440084436210484903928483593768847

// Decoder delay that ffmpeg adds to the LAME start padding.
const decoderDelay = 529

// RateMode selects CBR (kbps) or VBR (quality 0..9).
type RateMode struct {
	VBR   bool
	Value uint32
}

func CBR(kbps uint32) RateMode { return RateMode{Value: kbps} }
func VBR(q uint32) RateMode    { return RateMode{VBR: true, Value: q} }

type ChannelMode int

const (
	Joint ChannelMode = iota
	Stereo
	Mono
)

// Config holds the encoder settings.
type Config struct {
	Rate        RateMode
	ChannelMode ChannelMode
	// Lowpass in Hz; nil = default.
	Lowpass  *float64
	WriteTag bool
	// Force the coded sample rate (input is resampled down to it); nil = automatic.
	OutRate *uint32
}

// DefaultConfig is -V 2, joint stereo, with tag.
func DefaultConfig() Config {
	return Config{Rate: VBR(2), ChannelMode: Joint, WriteTag: true}
}

// Encoded is the encoder result.
type Encoded struct {
	Bytes []byte
	// Audio frames (excluding the tag frame).
	Frames  int
	Lowpass float64
	// Coded sample rate.
	SampleRate uint32
}

// VBR ATH offset relative to Tuning.Ath per level.
var vbrAthDelta = [10]float64{-20.0, -12.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0}

// VBR quality offset Q_DB per V level (V5..V9 are encoded at 32 kHz / LSF).
var vbrQDB = [10]float64{-11.76, -10.27, -7.32, -8.33, -5.66, -3.23, 2.0, 3.4, 5.2, 9.8}

// Q_DB when the level is coded as MPEG-2 LSF (DESIGN §12).
var vbrQDBLSF = [10]float64{-15.5, -12.2, -8.9, -5.6, -2.3, -0.5, -3.35, -2.27, -0.54, -0.79}

func defaultLowpass(rate RateMode, nch int) float64 {
	if rate.VBR {
		return [10]float64{19500.0, 19000.0, 18500.0, 18000.0, 17500.0, 16500.0, 15600.0, 14800.0, 12500.0, 11000.0}[min(rate.Value, 9)]
	}
	perCh := rate.Value
	if nch == 2 {
		perCh = rate.Value / 2
	}
	switch {
	case perCh <= 48:
		return 15000.0
	case perCh <= 56:
		return 15600.0
	case perCh <= 64:
		return 17000.0
	case perCh <= 80:
		return 17500.0
	case perCh <= 96:
		return 18600.0
	case perCh <= 112:
		return 19400.0
	case perCh <= 159:
		return 19700.0
	}
	return 20500.0
}

// lsfChoice returns the MPEG-2 LSF sample rate and lowpass (Hz) for low rates (DESIGN §12);
// ok = false means MPEG-1.
func lsfChoice(rate RateMode, codedCh int) (uint32, float64, bool) {
	tn := GetTuning()
	if rate.VBR {
		if float64(rate.Value) < tn.LsfVbr {
			return 0, 0, false
		}
		if rate.Value >= 9 {
			return 16000, 7000.0, true
		}
		return 24000, 11000.0, true
	}
	perCh := rate.Value
	if codedCh == 2 {
		perCh = rate.Value / 2
	}
	if float64(perCh) > tn.LsfKbps {
		return 0, 0, false
	}
	switch {
	case perCh <= 8:
		return 16000, 4000.0, true
	case perCh <= 16:
		return 16000, 5500.0, true
	case perCh <= 24:
		return 16000, 7000.0, true
	case perCh <= 32:
		return 22050, 9000.0, true
	}
	return 24000, 11000.0, true
}

func containsNZ(t *[15]uint32, kbps uint32) bool {
	return kbps != 0 && slices.Contains(t[:], kbps)
}

// chooseRate picks the coded sample rate and lowpass for an input rate (DESIGN §0, §12).
func chooseRate(fsIn uint32, cfg *Config, codedCh int) (uint32, float64, error) {
	tn := GetTuning()
	lpDefault := float64(defaultLowpass(cfg.Rate, codedCh) * tn.LpScale)
	lp := lpDefault
	if cfg.Lowpass != nil {
		lp = *cfg.Lowpass
	}
	if cfg.OutRate != nil {
		r := *cfg.OutRate
		if _, ok := sampleRateIndex(r); !ok || r > fsIn {
			return 0, 0, fmt.Errorf("cannot encode %d Hz input at %d Hz", fsIn, r)
		}
		return r, lp, nil
	}
	if _, ok := sampleRateIndex(fsIn); !ok {
		return fsIn, lp, nil // rejected by encodeAt with a clear message
	}
	// Low rates: MPEG-2 LSF (16 kHz input and up; LSF input is kept at its own rate).
	if r, lsfLp, ok := lsfChoice(cfg.Rate, codedCh); ok {
		l := lsfLp
		if cfg.Lowpass != nil {
			l = *cfg.Lowpass
		}
		if fsIn > r {
			return r, l, nil
		}
		if fsIn <= 24000 {
			return fsIn, l, nil
		}
	}
	// CBR rates that only exist in MPEG-2 LSF (8, 16, 24, 144 kbps) or only in MPEG-1.
	if !cfg.Rate.VBR {
		kbps := cfg.Rate.Value
		inMPEG1 := containsNZ(bitrates(false), kbps)
		inLSF := containsNZ(bitrates(true), kbps)
		if !inMPEG1 && inLSF && fsIn > 24000 {
			r := uint32(16000)
			if kbps >= 144 {
				r = 24000
			}
			return r, minF(lp, float64(0.98*float64(r))/2.0), nil
		}
		if !inLSF && inMPEG1 && fsIn < 32000 {
			return 0, 0, fmt.Errorf("%d kbps needs a sample rate of 32 kHz or more", kbps)
		}
	}
	if fsIn > 32000 && lp <= tn.ResampleLp {
		return 32000, lp, nil
	}
	return fsIn, lp, nil
}

type channelState struct {
	fb     analysis
	prevSb subbands
	psy    psyState
}

// cbrFrames computes CBR frame sizes with the padding accumulator.
type cbrFrames struct {
	kbps, fs, rem uint32
	lsf           bool
}

func (c *cbrFrames) next() bool {
	k := uint32(144000)
	if c.lsf {
		k = 72000
	}
	c.rem += (k * c.kbps) % c.fs
	if c.rem >= c.fs {
		c.rem -= c.fs
		return true
	}
	return false
}

// SampleLimit is the largest sample magnitude in int16 units (64× full scale, +36 dBFS).
// Louder or non-finite input (±inf in a float WAV) would overflow the quantizer; NaN becomes 0.
const SampleLimit float32 = 2_097_152.0

// Encode encodes audio. Low rates resample 44.1/48 kHz to 32 kHz (or an MPEG-2 LSF rate)
// first (finer frequency resolution, less overhead per second). It is a wrapper around
// StreamEncoder: the whole signal in one piece, then the tag frame over the placeholder.
func Encode(audio *Audio, cfg Config) (*Encoded, error) {
	e, err := NewStreamEncoder(audio.SampleRate, len(audio.Channels), cfg)
	if err != nil {
		return nil, err
	}
	chans := audio.Channels
	if len(chans) == 2 && len(chans[0]) != len(chans[1]) {
		// Channels should have the same length; a mono downmix uses the shorter one, stereo
		// the length of the first (the second is cut or padded with silence).
		n := len(chans[0])
		if e.nch == 1 {
			n = min(n, len(chans[1]))
		}
		chans = [][]float32{chans[0][:n], make([]float32, n)}
		copy(chans[1], audio.Channels[1])
	}
	out := e.Encode(chans)
	out = append(out, e.Finish()...)
	if tag := e.TagFrame(); tag != nil {
		copy(out, tag)
	}
	return &Encoded{Bytes: out, Frames: e.nFrames, Lowpass: e.lowpass, SampleRate: e.fs}, nil
}

var dbgFrame = func() int {
	v, err := strconv.ParseUint(os.Getenv("MP3_DBG_FRAME"), 10, 64)
	if err != nil {
		return -1
	}
	return int(v)
}()

func dbFmt(v []float64) string {
	parts := make([]string, len(v))
	for i, x := range v {
		parts[i] = fmt.Sprintf("%.1f", 10.0*math.Log10(x+1e-30))
	}
	return strings.Join(parts, " ")
}

// applyScfsi sets scfsi for granule 1 of every channel (MPEG-1 only; after quantization,
// saved bits stay unused).
func applyScfsi(c [][]*coded) {
	for ch := range c[1] {
		c[1][ch].applyScfsi(c[0][ch])
	}
}

// satI64 converts like Rust's `as i64`.
func satI64(x float64) int64 {
	switch {
	case x != x:
		return 0
	case x >= 9.223372036854775807e18:
		return math.MaxInt64
	case x <= -9.223372036854775808e18:
		return math.MinInt64
	}
	return int64(x)
}
