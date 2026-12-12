package mp3

import (
	"bytes"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"testing"
)

// --- bitstream ---

func TestBitWriter(t *testing.T) {
	var w bitWriter
	w.put(1, 1)
	w.put(0, 2)
	w.put(0b10101, 5)
	w.put(0xABCD, 16)
	w.put(0xFFFF_FFFF, 32)
	w.put(0b11, 3)
	if w.bitLen() != 59 {
		t.Fatalf("bitLen %d", w.bitLen())
	}
	if got, want := w.bytes(), []byte{0x95, 0xAB, 0xCD, 0xFF, 0xFF, 0xFF, 0xFF, 0x60}; !bytes.Equal(got, want) {
		t.Fatalf("got % x want % x", got, want)
	}
}

func TestHeaderBits(t *testing.T) {
	// 128 kbps, 44.1 kHz, joint stereo, MS.
	if h := header(9, 0, false, ModeJoint, 2); h != [4]byte{0xFF, 0xFB, 0x90, 0x64} {
		t.Errorf("mpeg1 header % x", h)
	}
	// LSF: 32 kbps (index 4), 22.05 kHz (table 3 -> field 0), padding, joint stereo, MS.
	if h := header(4, 3, true, ModeJoint, 2); h != [4]byte{0xFF, 0xF3, 0x42, 0x64} {
		t.Errorf("lsf header % x", h)
	}
	// 64 kbps at 24 kHz (field 1), mono; 8 kbps at 16 kHz (field 2).
	if h := header(8, 4, false, ModeMono, 0); h[1] != 0xF3 || h[2] != 0x84 {
		t.Errorf("24k header % x", h)
	}
	if h := header(1, 5, false, ModeMono, 0); h[2] != 0x18 {
		t.Errorf("16k header % x", h)
	}
}

func TestFrameSizes(t *testing.T) {
	for _, c := range []struct {
		nch  int
		lsf  bool
		want int
	}{{1, true, 9}, {2, true, 17}, {1, false, 17}, {2, false, 32}} {
		if got := sideInfoBytes(c.nch, c.lsf); got != c.want {
			t.Errorf("sideInfoBytes(%d, %v) = %d", c.nch, c.lsf, got)
		}
	}
	for _, c := range []struct {
		kbps, fs uint32
		pad, lsf bool
		want     int
	}{{32, 22050, false, true, 104}, {160, 24000, false, true, 480}, {8, 16000, false, true, 36}, {128, 44100, true, false, 418}} {
		if got := frameBytes(c.kbps, c.fs, c.pad, c.lsf); got != c.want {
			t.Errorf("frameBytes%v = %d", c, got)
		}
	}
}

// --- scalefactors ---

// Every LSF scalefac_compress value decodes into slens within the table limits, and
// re-encoding scalefactors that use exactly those slens yields the same (or a cheaper) code.
func TestLSFScalefacCompressRoundTrip(t *testing.T) {
	for _, short := range []bool{false, true} {
		for c := 0; c < 512; c++ {
			slen, nr, preflag := lsfSlen(c, short)
			sum := nr[0] + nr[1] + nr[2] + nr[3]
			if want := map[bool]int{false: 21, true: 36}[short]; sum != want {
				t.Fatalf("c=%d nr sum %d", c, sum)
			}
			if preflag != (c >= 500) {
				t.Fatalf("c=%d preflag", c)
			}
			if preflag && short {
				continue
			}
			// Scalefactors at the maximum of each partition (canonical form: pretab added back).
			var sf [39]int
			slot := 0
			for i := 0; i < 4; i++ {
				for k := 0; k < nr[i]; k++ {
					sf[slot] = 1<<slen[i] - 1
					if preflag {
						sf[slot] += pretab[min(slot, 20)]
					}
					slot++
				}
			}
			var want uint32
			for i := 0; i < 4; i++ {
				want += uint32(nr[i]) * slen[i]
			}
			c2, bits, pf2 := lsfScalefactorCompress(&sf, short)
			if bits > want {
				t.Fatalf("c=%d short=%v: %d > %d", c, short, bits, want)
			}
			slen2, nr2, pf3 := lsfSlen(c2, short)
			if pf2 != pf3 {
				t.Fatalf("c=%d preflag mismatch", c)
			}
			var got uint32
			for i := 0; i < 4; i++ {
				got += uint32(nr2[i]) * slen2[i]
			}
			if got != bits {
				t.Fatalf("c=%d bits %d vs %d", c, got, bits)
			}
			// The chosen code holds every scalefactor.
			slot = 0
			for i := 0; i < 4; i++ {
				for k := 0; k < nr2[i]; k++ {
					v := sf[slot]
					if pf2 {
						v -= pretab[slot]
					}
					if v < 0 || v >= 1<<slen2[i] {
						t.Fatalf("c=%d -> %d slot %d", c, c2, slot)
					}
					slot++
				}
			}
			if want == bits && c < 400 && !(c2 == c || c2 >= 400) {
				// Table 0 codes are unique for their slens.
				t.Fatalf("c=%d -> %d", c, c2)
			}
		}
	}
}

func TestLSFLimitsMatchMPEG1(t *testing.T) {
	// Table 0 holds every scalefactor within the MPEG-1 limits (sfb 0..10 <= 15, 11..20 <= 7).
	var sf [39]int
	for b := 0; b < 21; b++ {
		sf[b] = 7
		if b < 11 {
			sf[b] = 15
		}
	}
	if c, b, p := lsfScalefactorCompress(&sf, false); c != 399 || b != 6*4+5*4+5*3+5*3 || p {
		t.Errorf("long: %d %d %v", c, b, p)
	}
	sf = [39]int{}
	for slot := 0; slot < 36; slot++ {
		sf[slot] = 7
		if slot < 18 {
			sf[slot] = 15
		}
	}
	if c, _, _ := lsfScalefactorCompress(&sf, true); c != 399 {
		t.Errorf("short: %d", c)
	}
	// Pretab pattern alone: preflag via table 2 costs nothing.
	sf = [39]int{}
	copy(sf[11:21], pretab[11:21])
	if c, b, p := lsfScalefactorCompress(&sf, false); c != 500 || b != 0 || !p {
		t.Errorf("pretab: %d %d %v", c, b, p)
	}
}

func TestMPEG1ScalefacCompress(t *testing.T) {
	// slen1/slen2 must hold the group maxima and be the cheapest such pair.
	var sf [39]int
	sf[3], sf[15] = 9, 2 // need slen1 = 4, slen2 = 2
	c, bits := scalefactorCompress(&sf, false, [4]bool{})
	if slen1[c] != 4 || slen2[c] != 2 || bits != 11*4+10*2 {
		t.Errorf("c=%d bits=%d", c, bits)
	}
	// scfsi drops groups from the count.
	c, bits = scalefactorCompress(&sf, false, [4]bool{true, false, false, true})
	if bits != 5*slen1[c]+5*slen2[c] || slen1[c] != 0 || slen2[c] != 2 {
		t.Errorf("scfsi: c=%d bits=%d", c, bits)
	}
}

func TestCeilDiv(t *testing.T) {
	for a := -20; a <= 20; a++ {
		for _, m := range []int{2, 4} {
			if got, want := ceilDiv(a, m), int(math.Ceil(float64(a)/float64(m))); got != want {
				t.Errorf("ceilDiv(%d, %d) = %d, want %d", a, m, got, want)
			}
		}
	}
}

// --- Huffman ---

// xorshift64* as in the Rust test.
type rng uint64

func (r *rng) next() uint64 {
	x := uint64(*r)
	x ^= x >> 12
	x ^= x << 25
	x ^= x >> 27
	*r = rng(x)
	return x * 0x2545F4914F6CDD1D
}

func (r *rng) below(n uint64) uint32 { return uint32(r.next() % n) }

type bitReader struct {
	data []byte
	pos  int
}

func (r *bitReader) bit() uint32 {
	b := (r.data[r.pos/8] >> (7 - r.pos%8)) & 1
	r.pos++
	return uint32(b)
}

func (r *bitReader) bits(n uint32) uint32 {
	var acc uint32
	for i := uint32(0); i < n; i++ {
		acc = acc<<1 | r.bit()
	}
	return acc
}

// code is a brute-force prefix-code decode.
func (r *bitReader) code(t *testing.T, tab int) int {
	h := &huffTables[tab]
	var v uint32
	var ln uint8
	for {
		v = v<<1 | r.bit()
		ln++
		for i := range h.codes {
			if h.lens[i] == ln && h.codes[i] == v {
				return i
			}
		}
		if ln >= 32 {
			t.Fatal("no codeword")
		}
	}
}

func (r *bitReader) value(v, linbits uint32) (uint32, bool) {
	if linbits > 0 && v == 15 {
		v += r.bits(linbits)
	}
	neg := v != 0 && r.bit() == 1
	return v, neg
}

func huffDecode(t *testing.T, data []byte, info *huffInfo) ([576]uint32, [576]bool) {
	r := &bitReader{data: data}
	var ix [576]uint32
	var neg [576]bool
	for i := 0; i < 2*info.bigValues; i += 2 {
		tab := info.tableSelect[2]
		if i < info.region1Start {
			tab = info.tableSelect[0]
		} else if i < info.region2Start {
			tab = info.tableSelect[1]
		}
		if tab == 0 {
			continue
		}
		h := &huffTables[tab]
		idx := r.code(t, tab)
		ix[i], neg[i] = r.value(uint32(idx/h.xlen), h.linbits)
		ix[i+1], neg[i+1] = r.value(uint32(idx%h.xlen), h.linbits)
	}
	for i := 2 * info.bigValues; i < info.count1End; i += 4 {
		idx := r.code(t, 32+info.count1Table)
		for k := 0; k < 4; k++ {
			v := uint32(idx>>(3-k)) & 1
			ix[i+k] = v
			neg[i+k] = v != 0 && r.bit() == 1
		}
	}
	if uint32(r.pos) != info.bits {
		t.Fatalf("decoded %d bits, analysis said %d", r.pos, info.bits)
	}
	return ix, neg
}

// Huffman bit count == bits actually written, and the written data decodes back.
func TestHuffmanCountMatchesWrittenBits(t *testing.T) {
	r := rng(0x1234_5678_9abc_def1)
	for iter := 0; iter < 400; iter++ {
		blockType := uint8(iter % 4)
		var ix [576]uint32
		var neg [576]bool
		nz := int(r.below(577))
		big := []uint64{1, 2, 4, 16, 40, 300, 8192}[r.below(7)]
		for i := 0; i < nz; i++ {
			// Decaying magnitude with frequency, occasional large values.
			lim := uint64(2)
			if i < nz/2 {
				lim = big
			}
			ix[i] = r.below(lim)
			neg[i] = r.below(2) == 1
		}
		sr := iter % 9
		info := huffAnalyze(&ix, blockType, &sfbLongTab[sr], 3*sfbShortTab[sr][3])
		var w bitWriter
		huffWrite(&w, &ix, &neg, &info)
		if uint32(w.bitLen()) != info.bits {
			t.Fatalf("iter %d: wrote %d bits, counted %d", iter, w.bitLen(), info.bits)
		}
		dix, dneg := huffDecode(t, w.bytes(), &info)
		if dix != ix {
			t.Fatalf("iter %d: values differ", iter)
		}
		for i := range ix {
			if ix[i] != 0 && dneg[i] != neg[i] {
				t.Fatalf("iter %d: sign %d differs", iter, i)
			}
		}
	}
}

// --- reservoir, block switching, CRC ---

func TestReservoirFillsPreviousSlots(t *testing.T) {
	w := newStreamWriter(nil, resvMax)
	w.pushFrame([]byte{0xAA}, []byte{1, 2}, 4)
	if w.available() != 2 {
		t.Fatalf("available %d", w.available())
	}
	w.pushFrame([]byte{0xBB}, []byte{3, 4, 5, 6, 7}, 4)
	if want := []byte{0xAA, 1, 2, 3, 4, 0xBB, 5, 6, 7, 0}; !bytes.Equal(w.out, want) {
		t.Fatalf("out % x", w.out)
	}
	if w.available() != 1 {
		t.Fatalf("available %d", w.available())
	}
}

func TestReservoirCap(t *testing.T) {
	w := newStreamWriter(nil, 3)
	w.pushFrame([]byte{0xAA}, nil, 6)
	if w.available() != 3 {
		t.Fatalf("available %d", w.available())
	}
	w.pushFrame([]byte{0xBB}, []byte{1, 2, 3, 4}, 2)
	// The three newest free bytes of frame 0 (positions 4..6) are used, 1..3 stay zero.
	if want := []byte{0xAA, 0, 0, 0, 1, 2, 3, 0xBB, 4, 0}; !bytes.Equal(w.out, want) {
		t.Fatalf("out % x", w.out)
	}
}

func TestBlockTransitions(t *testing.T) {
	if got := blockTypes([]bool{false, false, true, false, false, false}, 5); !slices.Equal(got, []uint8{0, 1, 2, 3, 0}) {
		t.Errorf("got %v", got)
	}
	if got := blockTypes([]bool{false, true, false, true, false, false}, 5); !slices.Equal(got, []uint8{1, 2, 2, 2, 3}) {
		t.Errorf("got %v", got)
	}
}

func TestCRC16ARC(t *testing.T) {
	if c := crc16ARC([]byte("123456789")); c != 0xBB3D {
		t.Fatalf("crc %#x", c)
	}
}

// --- resampler ---

func TestResamplerKeepsPassbandToneInPlace(t *testing.T) {
	const from, to, f = 44100, 32000, 1000.0
	x := make([]float64, 44100)
	for i := range x {
		x[i] = math.Sin(2 * math.Pi * f * float64(i) / from)
	}
	y := resample(x, from, to, 15000.0)
	if len(y) != 32000 {
		t.Fatalf("len %d", len(y))
	}
	for m := 1000; m < 31000; m++ {
		want := math.Sin(2 * math.Pi * f * float64(m) / to)
		if math.Abs(y[m]-want) >= 1e-3 {
			t.Fatalf("m=%d got %v want %v", m, y[m], want)
		}
	}
}

// --- WAV ---

func wavBytes(tag, ch, bits uint16, payload []byte) []byte {
	le16 := func(v uint16) []byte { return []byte{byte(v), byte(v >> 8)} }
	le32 := func(v uint32) []byte { return []byte{byte(v), byte(v >> 8), byte(v >> 16), byte(v >> 24)} }
	v := []byte("RIFF\x00\x00\x00\x00WAVEfmt ")
	v = append(v, le32(16)...)
	v = append(v, le16(tag)...)
	v = append(v, le16(ch)...)
	v = append(v, le32(44100)...)
	v = append(v, le32(44100*uint32(ch)*uint32(bits)/8)...)
	v = append(v, le16(ch*bits/8)...)
	v = append(v, le16(bits)...)
	v = append(v, []byte("data")...)
	v = append(v, le32(uint32(len(payload)))...)
	return append(v, payload...)
}

func TestWavPCM16And24AndFloat(t *testing.T) {
	a, err := ParseWav(wavBytes(1, 1, 16, []byte{0x00, 0x80, 0xff, 0x7f}))
	if err != nil || !slices.Equal(a.Channels[0], []float32{-32768, 32767}) {
		t.Fatalf("pcm16: %v %v", a, err)
	}
	a, err = ParseWav(wavBytes(1, 1, 24, []byte{0x00, 0x00, 0x80}))
	if err != nil || !slices.Equal(a.Channels[0], []float32{-32768}) {
		t.Fatalf("pcm24: %v %v", a, err)
	}
	a, err = ParseWav(wavBytes(3, 2, 32, []byte{0, 0, 0, 0x3f, 0, 0, 0x80, 0xbf}))
	if err != nil || !slices.Equal(a.Channels[0], []float32{16384}) || !slices.Equal(a.Channels[1], []float32{-32768}) {
		t.Fatalf("float32: %v %v", a, err)
	}
	if _, err := ParseWav(wavBytes(1, 3, 16, nil)); err == nil || err.Error() != "3 channels not supported (1 or 2 only)" {
		t.Fatalf("3 channels: %v", err)
	}
}

func FuzzParseWav(f *testing.F) {
	f.Add(wavBytes(1, 2, 16, []byte{1, 2, 3, 4}))
	f.Add(wavBytes(3, 1, 64, make([]byte, 16)))
	f.Add(wavBytes(1, 1, 8, []byte{0, 255}))
	f.Fuzz(func(t *testing.T, data []byte) {
		a, err := ParseWav(data)
		if err == nil {
			for _, c := range a.Channels {
				if len(c) != a.Len() {
					t.Fatal("channel lengths differ")
				}
			}
		}
	})
}

// --- whole streams ---

// walk walks the frames of a stream: (ID bit, sample-rate field, frame count).
func walk(t *testing.T, b []byte) (byte, byte, int) {
	i, n := 0, 0
	var id, srf byte
	for i < len(b) {
		if b[i] != 0xFF || b[i+1]&0xE0 != 0xE0 {
			t.Fatalf("sync at %d", i)
		}
		version := (b[i+1] >> 3) & 3 // 3 MPEG-1, 2 MPEG-2, 0 MPEG-2.5
		id = version & 1
		lsf := id == 0
		bi, sf, pad := b[i+2]>>4, (b[i+2]>>2)&3, (b[i+2]>>1)&1
		srf = sf
		table := map[byte]int{3: 0, 2: 1, 0: 2}
		tab, ok := table[version]
		if !ok {
			t.Fatalf("reserved version at %d", i)
		}
		fs := [3][3]uint32{{44100, 48000, 32000}, {22050, 24000, 16000}, {11025, 12000, 8000}}[tab][sf]
		i += frameBytes(bitrates(lsf)[bi], fs, pad == 1, lsf)
		n++
	}
	if i != len(b) {
		t.Fatalf("stream ends at %d, not %d", i, len(b))
	}
	return id, srf, n
}

func tone(fs uint32, secs float64) *Audio {
	n := int(float64(fs) * secs)
	ch := func(f float64) []float32 {
		out := make([]float32, n)
		for i := range out {
			out[i] = float32(8000.0 * fSin(2.0*math.Pi*f*float64(i)/float64(fs)))
		}
		return out
	}
	return &Audio{SampleRate: fs, Channels: [][]float32{ch(440), ch(1250)}}
}

// Non-finite and absurdly loud samples encode exactly like their sanitized values.
func TestClampsNonFiniteSamples(t *testing.T) {
	inf := float32(math.Inf(1))
	nan := float32(math.NaN())
	bad := []struct {
		at        int
		raw, want float32
	}{{1000, inf, SampleLimit}, {5000, -inf, -SampleLimit}, {9000, nan, 0}, {13000, 1e30, SampleLimit}, {17000, -3e6, -SampleLimit}}
	for _, rate := range []RateMode{VBR(2), CBR(64), CBR(320)} {
		dirty, clean := tone(44100, 0.5), tone(44100, 0.5)
		for _, b := range bad {
			dirty.Channels[b.at%2][b.at] = b.raw
			clean.Channels[b.at%2][b.at] = b.want
		}
		cfg := Config{Rate: rate, WriteTag: true}
		got, err := Encode(dirty, cfg)
		if err != nil {
			t.Fatal(err)
		}
		want, err := Encode(clean, cfg)
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(got.Bytes, want.Bytes) {
			t.Errorf("%v: clamped input encodes differently", rate)
		}
		if !math.IsInf(float64(dirty.Channels[0][1000]), 1) {
			t.Errorf("input was modified")
		}
	}
}

func TestStreamMPEG1(t *testing.T) {
	for _, fs := range []uint32{32000, 44100, 48000} {
		for _, rate := range []RateMode{CBR(128), CBR(320), VBR(0), VBR(4)} {
			cfg := Config{Rate: rate, WriteTag: true, OutRate: &fs}
			e, err := Encode(tone(fs, 1.0), cfg)
			if err != nil {
				t.Fatal(err)
			}
			id, srf, frames := walk(t, e.Bytes)
			if id != 1 || int(srf) != map[uint32]int{44100: 0, 48000: 1, 32000: 2}[fs] {
				t.Errorf("fs %d: id %d srf %d", fs, id, srf)
			}
			if frames != e.Frames+1 || e.Frames != (int(fs)+TotalLag+1151)/1152 {
				t.Errorf("fs %d: %d frames, %d audio", fs, frames, e.Frames)
			}
		}
	}
}

func TestLSFStreams(t *testing.T) {
	for _, c := range []struct {
		fs    uint32
		field byte
	}{{22050, 0}, {24000, 1}, {16000, 2}} {
		for _, rate := range []RateMode{CBR(32), CBR(160), CBR(8), VBR(4)} {
			e, err := Encode(tone(c.fs, 1.0), Config{Rate: rate, WriteTag: true, OutRate: &c.fs})
			if err != nil {
				t.Fatal(err)
			}
			if e.SampleRate != c.fs {
				t.Errorf("rate %d", e.SampleRate)
			}
			id, srf, frames := walk(t, e.Bytes)
			if id != 0 || srf != c.field {
				t.Errorf("fs %d: id %d srf %d", c.fs, id, srf)
			}
			if frames != e.Frames+1 || e.Frames != (int(c.fs)+TotalLag+575)/576 {
				t.Errorf("fs %d: %d frames, %d audio", c.fs, frames, e.Frames)
			}
			want := "Xing"
			if !rate.VBR {
				want = "Info"
			}
			if got := string(e.Bytes[4+17 : 4+21]); got != want {
				t.Errorf("tag %q", got)
			}
		}
	}
}

// MPEG-2.5 streams at 11.025 / 12 / 8 kHz: version bits 00, frames of 576 samples.
func TestMPEG25Streams(t *testing.T) {
	for _, c := range []struct {
		fs    uint32
		field byte
	}{{11025, 0}, {12000, 1}, {8000, 2}} {
		for _, rate := range []RateMode{CBR(8), CBR(16), CBR(64), VBR(4)} {
			stereo := tone(c.fs, 1.0)
			mono := &Audio{SampleRate: c.fs, Channels: [][]float32{tone(c.fs, 1.0).Channels[0]}}
			for _, audio := range []*Audio{stereo, mono} {
				cfg := DefaultConfig()
				cfg.Rate = rate
				e, err := Encode(audio, cfg)
				if err != nil {
					t.Fatal(err)
				}
				if e.SampleRate != c.fs {
					t.Errorf("rate %d", e.SampleRate)
				}
				if v := (e.Bytes[1] >> 3) & 3; v != 0 {
					t.Errorf("fs %d %v: version bits %d", c.fs, rate, v)
				}
				_, srf, frames := walk(t, e.Bytes)
				if srf != c.field {
					t.Errorf("fs %d: srf %d", c.fs, srf)
				}
				if want := (int(c.fs)+1057+575)/576 + 1; frames != want { // + tag frame
					t.Errorf("fs %d %v %d ch: %d frames, want %d", c.fs, rate, len(audio.Channels), frames, want)
				}
			}
		}
	}
	// Downsampling to an MPEG-2.5 rate on request.
	cfg := DefaultConfig()
	cfg.Rate, cfg.OutRate = CBR(16), u32(8000)
	e, err := Encode(tone(44100, 0.5), cfg)
	if err != nil {
		t.Fatal(err)
	}
	if _, srf, _ := walk(t, e.Bytes); e.SampleRate != 8000 || srf != 2 {
		t.Errorf("resample to 8000: rate %d srf %d", e.SampleRate, srf)
	}
}

func TestForcedLSFResampling(t *testing.T) {
	a := tone(44100, 0.5)
	enc := func(cfg Config) *Encoded {
		cfg.WriteTag = true
		e, err := Encode(a, cfg)
		if err != nil {
			t.Fatal(err)
		}
		return e
	}
	if e := enc(Config{Rate: CBR(40), OutRate: u32(24000)}); e.SampleRate != 24000 {
		t.Errorf("forced 24k: %d", e.SampleRate)
	} else if id, _, _ := walk(t, e.Bytes); id != 0 {
		t.Errorf("forced 24k not LSF")
	}
	// 320 kbps does not exist in LSF; 8 kbps only in LSF (picked automatically).
	if _, err := Encode(a, Config{Rate: CBR(320), OutRate: u32(22050), WriteTag: true}); err == nil {
		t.Error("320 kbps at 22.05 kHz accepted")
	}
	if id, _, _ := walk(t, enc(Config{Rate: CBR(8)}).Bytes); id != 0 {
		t.Error("8 kbps not LSF")
	}
	// Defaults (DESIGN §12): 32 kbps stereo → 16 kHz, V7 → 24 kHz, 22.05 kHz input at 64 kbps stays.
	if e := enc(Config{Rate: CBR(32)}); e.SampleRate != 16000 || e.Lowpass != 5500 {
		t.Errorf("32 kbps: %d %v", e.SampleRate, e.Lowpass)
	}
	if e := enc(Config{Rate: VBR(7)}); e.SampleRate != 24000 || e.Lowpass != 11000 {
		t.Errorf("V7: %d %v", e.SampleRate, e.Lowpass)
	}
	if e, err := Encode(tone(22050, 0.5), Config{Rate: CBR(64), WriteTag: true}); err != nil || e.SampleRate != 22050 || e.Lowpass != 9000 {
		t.Errorf("22.05k 64 kbps: %v %v", e, err)
	}
	// MPEG-1: 128 kbps at 32 kHz, 192 kbps at the input rate.
	if e := enc(Config{Rate: CBR(128)}); e.SampleRate != 32000 {
		t.Errorf("128 kbps: %d", e.SampleRate)
	} else if id, _, _ := walk(t, e.Bytes); id != 1 {
		t.Error("128 kbps not MPEG-1")
	}
	if e := enc(Config{Rate: CBR(192)}); e.SampleRate != 44100 {
		t.Errorf("192 kbps: %d", e.SampleRate)
	}
}

func u32(v uint32) *uint32 { return &v }

// --- math ---

// The generated libm tables equal the correctly rounded functions of xmath.go except where
// the platform libm itself is not correctly rounded (Apple's cos is off by one ulp for ~6% of
// the MDCT arguments; after the division by 9 that can become two ulps). This is why the
// tables are generated with libm instead of being computed in Go.
func TestTablesMatchFunctions(t *testing.T) {
	ulps := func(a, b float64) int64 {
		d := int64(math.Float64bits(a)) - int64(math.Float64bits(b))
		if d < 0 {
			d = -d
		}
		return d
	}
	diff, n := 0, 0
	check := func(name string, got, want float64) {
		n++
		if u := ulps(got, want); u > 2 {
			t.Fatalf("%s: %v vs table %v", name, got, want)
		} else if u > 0 {
			diff++
		}
	}
	for k := 0; k < 32; k++ {
		for i := 0; i < 64; i++ {
			check("fbCos", xcos(float64(float64(2*k+1)*(float64(i)-16.0))*math.Pi/64.0), fbCos[k][i])
		}
	}
	for k := 0; k < 18; k++ {
		for i := 0; i < 36; i++ {
			pi := math.Pi
			check("mdctCosLong", xcos(float64(float64(pi/72.0)*float64(2*i+19))*float64(2*k+1))/9.0, mdctCosLong[k][i])
		}
	}
	for i := 0; i <= maxIX; i++ {
		check("pow43", xpow(float64(i), 4.0/3.0), pow43Tab[i])
	}
	for sr, fs := range []uint32{44100, 48000, 32000, 22050, 24000, 16000, 11025, 12000, 8000} {
		l := longLayout(sr, fs)
		for i := 0; i < 576; i++ {
			check("athDb", athDB(float64(float64(i)+0.5)*l.lineHz), athDbLong[sr][i])
		}
		for p := 0; p < 22; p++ {
			check("bark", bark(float64(float64(l.bands[p].lo+l.bands[p].hi)/2.0)*l.lineHz), barkLong[sr][p])
		}
	}
	t.Logf("%d of %d table values differ by 1-2 ulps (libm not correctly rounded there)", diff, n)
}

func TestFastMathMatchesSlowPath(t *testing.T) {
	r := rng(99)
	u := func() float64 { return float64(r.next()>>11) / (1 << 53) }
	for i := 0; i < 200000; i++ {
		x := math.Exp((u() - 0.5) * 80)
		y := (u() - 0.5) * 60
		if fLog(x) != xlog(x) || fLog10(x) != xlog10(x) || fLog2(x) != xlog2(x) {
			t.Fatalf("log x=%v", x)
		}
		if fExp(y) != xexp(y) || fPow(10, y) != xpow(10, y) {
			t.Fatalf("exp y=%v", y)
		}
		z := 1 + (u()-0.5)*0.03
		if fLog(z) != xlog(z) || fLog10(z) != xlog10(z) {
			t.Fatalf("log near 1 z=%v", z)
		}
	}
	// Known values.
	for _, c := range []struct{ got, want float64 }{
		{fLog10(1000), 3}, {fLog2(0.125), -3}, {fPow(10, 2), 100}, {fExp(0), 1}, {fLog(1), 0},
		{xpow(2, 0.25*4), 2}, {powi(3, 4), 81}, {powi(2, -2), 0.25},
	} {
		if c.got != c.want {
			t.Errorf("got %v want %v", c.got, c.want)
		}
	}
}

// --- streaming ---

// Feeding the stream encoder in pieces of any size (0 and 1 included) gives the same bytes as
// one call: resampling, LSF, mono downmix, attacks across piece boundaries, no tag.
func TestStreamingMatchesWhole(t *testing.T) {
	rng := rand.New(rand.NewPCG(1, 2))
	const fs, n = 44100, 44100 * 3 / 2
	// Tones with clicks every 0.3 s (short blocks) and a silent stretch.
	sig := make([][]float32, 2)
	for c, f := range []float64{440, 1250} {
		sig[c] = make([]float32, n)
		for i := range sig[c] {
			if i > fs/2 && i < fs {
				continue
			}
			click := 0.0
			if i%(fs*3/10) < 40 {
				click = 20000
			}
			sig[c][i] = float32(6000*math.Sin(2*math.Pi*f*float64(i)/fs) + click)
		}
	}
	type tc struct {
		cfg  Config
		mono bool
	}
	var cases []tc
	for _, c := range []struct {
		rate RateMode
		mode ChannelMode
		tag  bool
	}{{VBR(2), Joint, true}, {CBR(128), Joint, true}, {CBR(32), Joint, true}, {VBR(7), Mono, true}, {CBR(320), Stereo, false}} {
		cases = append(cases, tc{Config{Rate: c.rate, ChannelMode: c.mode, WriteTag: c.tag}, false})
	}
	cases = append(cases, tc{DefaultConfig(), true}) // mono input
	sizes := []int{0, 1, 575, 577, 1152, 4000, 30000}
	for _, c := range cases {
		channels := sig
		if c.mono {
			channels = sig[:1]
		}
		whole, err := Encode(&Audio{SampleRate: fs, Channels: channels}, c.cfg)
		if err != nil {
			t.Fatal(err)
		}
		s, err := NewStreamEncoder(fs, len(channels), c.cfg)
		if err != nil {
			t.Fatal(err)
		}
		var out []byte
		for pos := 0; pos < n; {
			ln := min(n-pos, sizes[rng.IntN(len(sizes))])
			piece := make([][]float32, len(channels))
			for i, ch := range channels {
				piece[i] = ch[pos : pos+ln]
			}
			out = append(out, s.Encode(piece)...)
			pos += ln
		}
		out = append(out, s.Finish()...)
		tag := s.TagFrame()
		if tag != nil {
			copy(out, tag)
		}
		name := fmt.Sprintf("%+v mono=%v", c.cfg.Rate, c.mono)
		if !bytes.Equal(out, whole.Bytes) {
			t.Errorf("%s: streamed %d bytes differ from whole %d", name, len(out), len(whole.Bytes))
		}
		st := s.Stats()
		if st.Frames != whole.Frames || st.Bytes != len(whole.Bytes) || st.SampleRate != whole.SampleRate {
			t.Errorf("%s: stats %+v", name, st)
		}
		if (tag == nil) == c.cfg.WriteTag {
			t.Errorf("%s: tag frame %v", name, tag != nil)
		}
		walk(t, out)
	}
}

// Bytes come out while encoding, not only at the end.
func TestStreamingEmitsEarly(t *testing.T) {
	s, err := NewStreamEncoder(22050, 1, Config{Rate: CBR(64), WriteTag: true})
	if err != nil {
		t.Fatal(err)
	}
	if s.TagFrame() != nil {
		t.Error("tag frame before Finish")
	}
	second := make([]float32, 22050)
	for i := range second {
		second[i] = float32(8000 * math.Sin(float64(i)*0.1))
	}
	early := 0
	for range 5 {
		early += len(s.Encode([][]float32{second}))
	}
	rest := len(s.Finish())
	if early <= 4*8000*4/5 { // ≈ 64 kbps × 5 s, minus what is still held
		t.Errorf("only %d bytes before Finish", early)
	}
	if early+rest != s.Stats().Bytes {
		t.Errorf("%d + %d != %d", early, rest, s.Stats().Bytes)
	}
}

// The stream encoder rejects what Encode rejects, with the same errors.
func TestStreamEncoderErrors(t *testing.T) {
	for _, c := range []struct {
		fs  uint32
		ch  int
		cfg Config
	}{{11000, 1, DefaultConfig()}, {44100, 3, DefaultConfig()}, {44100, 0, DefaultConfig()},
		{44100, 2, Config{Rate: CBR(100)}}, {44100, 2, Config{Rate: VBR(10)}}, {22050, 2, Config{Rate: CBR(320)}}} {
		_, err := NewStreamEncoder(c.fs, c.ch, c.cfg)
		_, werr := Encode(&Audio{SampleRate: c.fs, Channels: make([][]float32, c.ch)}, c.cfg)
		if err == nil || werr == nil || err.Error() != werr.Error() {
			t.Errorf("%+v: %v / %v", c, err, werr)
		}
	}
}

// The streaming resampler gives the same samples as the whole-signal one, in any pieces.
func TestStreamingResampler(t *testing.T) {
	x := make([]float64, 50000)
	for i := range x {
		x[i] = math.Sin(float64(i)*0.01) * 1000
	}
	want := resample(x, 48000, 32000, 15000)
	r := newResampler(48000, 32000, 15000)
	var got []float64
	for pos, k := 0, 0; pos < len(x); k++ {
		ln := min(len(x)-pos, []int{0, 1, 63, 64, 65, 1000, 20000}[k%7])
		got = append(got, r.process(x[pos:pos+ln])...)
		pos += ln
	}
	got = append(got, r.finish()...)
	if !slices.Equal(got, want) {
		t.Fatalf("streamed %d samples differ from %d", len(got), len(want))
	}
}
