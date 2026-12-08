package mp3

// WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE.
// Samples are returned as float32 scaled to ±32768 (int16 units).

import (
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"os"
	"strings"
	"syscall"
)

// Audio holds one slice per channel, all the same length.
type Audio struct {
	SampleRate uint32
	Channels   [][]float32
}

// Len is the number of samples per channel.
func (a *Audio) Len() int {
	if len(a.Channels) == 0 {
		return 0
	}
	return len(a.Channels[0])
}

type wavFmt struct {
	float      bool
	channels   int
	sampleRate uint32
	bits       int
	blockAlign int
}

// ReadWav reads and parses a WAV file.
func ReadWav(path string) (*Audio, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("cannot read %s: %s", path, IOErrorString(err))
	}
	return ParseWav(data)
}

// IOErrorString formats an OS error like Rust's io::Error ("No such file or directory (os error 2)").
func IOErrorString(err error) string {
	var errno syscall.Errno
	if errors.As(err, &errno) {
		s := errno.Error()
		if s != "" {
			s = strings.ToUpper(s[:1]) + s[1:]
		}
		return fmt.Sprintf("%s (os error %d)", s, int(errno))
	}
	return err.Error()
}

func parseFmt(c []byte) (wavFmt, error) {
	if len(c) < 16 {
		return wavFmt{}, errors.New("fmt chunk too short")
	}
	tag := binary.LittleEndian.Uint16(c[0:])
	if tag == 0xFFFE {
		if len(c) < 26 {
			return wavFmt{}, errors.New("WAVE_FORMAT_EXTENSIBLE fmt chunk too short")
		}
		tag = binary.LittleEndian.Uint16(c[24:]) // first two bytes of the SubFormat GUID
	}
	var f wavFmt
	switch tag {
	case 1:
	case 3:
		f.float = true
	default:
		return wavFmt{}, fmt.Errorf("unsupported WAV format tag %#x", tag)
	}
	f.channels = int(binary.LittleEndian.Uint16(c[2:]))
	f.sampleRate = binary.LittleEndian.Uint32(c[4:])
	f.blockAlign = int(binary.LittleEndian.Uint16(c[12:]))
	f.bits = int(binary.LittleEndian.Uint16(c[14:]))
	if f.channels == 0 || f.channels > 2 {
		return wavFmt{}, fmt.Errorf("%d channels not supported (1 or 2 only)", f.channels)
	}
	ok := false
	if f.float {
		ok = f.bits == 32 || f.bits == 64
	} else {
		ok = f.bits == 8 || f.bits == 16 || f.bits == 24 || f.bits == 32
	}
	if !ok {
		return wavFmt{}, fmt.Errorf("unsupported sample size %d bits", f.bits)
	}
	if f.blockAlign < f.channels*f.bits/8 {
		return wavFmt{}, errors.New("invalid block align")
	}
	return f, nil
}

// ParseWav parses a RIFF/WAVE file held in memory.
func ParseWav(data []byte) (*Audio, error) {
	if len(data) < 12 || string(data[0:4]) != "RIFF" || string(data[8:12]) != "WAVE" {
		return nil, errors.New("not a RIFF/WAVE file")
	}
	pos := 12
	var f *wavFmt
	var body []byte
	haveBody := false
	for pos+8 <= len(data) {
		id := string(data[pos : pos+4])
		size := int(binary.LittleEndian.Uint32(data[pos+4:]))
		start := pos + 8
		end := min(start+size, len(data))
		switch id {
		case "fmt ":
			v, err := parseFmt(data[start:end])
			if err != nil {
				return nil, err
			}
			f = &v
		case "data":
			body = data[start:end]
			haveBody = true
		}
		pos = start + size + (size & 1)
	}
	if f == nil {
		return nil, errors.New("missing fmt chunk")
	}
	if !haveBody {
		return nil, errors.New("missing data chunk")
	}

	bytes := f.blockAlign / f.channels // container size per sample
	frames := len(body) / f.blockAlign
	chans := make([][]float32, f.channels)
	for ch := range chans {
		chans[ch] = make([]float32, frames)
	}
	for fr := 0; fr < frames; fr++ {
		for ch := 0; ch < f.channels; ch++ {
			p := fr*f.blockAlign + ch*bytes
			s := body[p : p+bytes]
			var v float32
			switch {
			case f.float && f.bits == 32:
				v = math.Float32frombits(binary.LittleEndian.Uint32(s)) * 32768.0
			case f.float:
				v = float32(math.Float64frombits(binary.LittleEndian.Uint64(s)) * 32768.0)
			case f.bits == 8:
				v = (float32(s[0]) - 128.0) * 256.0
			default:
				// Signed little-endian integer, left-justified in its container.
				var acc int64
				for i, b := range s {
					acc |= int64(b) << ((8 * i) & 63)
				}
				shift := uint(64-8*bytes) & 63
				iv := (acc << shift) >> shift
				v = float32(iv) / float32(uint64(1)<<(uint(8*bytes-16)&63))
			}
			chans[ch][fr] = v
		}
	}
	return &Audio{SampleRate: f.sampleRate, Channels: chans}, nil
}
