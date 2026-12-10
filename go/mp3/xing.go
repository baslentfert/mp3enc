package mp3

// Xing/Info frame with LAME extension (gapless delay/padding, CRCs), DESIGN §9.

import (
	"encoding/binary"
	"math"
)

var crcTable = func() *[256]uint16 {
	var t [256]uint16
	for i := range t {
		c := uint16(i)
		for k := 0; k < 8; k++ {
			if c&1 != 0 {
				c = (c >> 1) ^ 0xA001
			} else {
				c >>= 1
			}
		}
		t[i] = c
	}
	return &t
}()

// crc16ARC is CRC-16/ARC (reflected poly 0xA001, init 0).
func crc16ARC(data []byte) uint16 { return crc16Update(0, data) }

// crc16Update continues a CRC-16/ARC over more data.
func crc16Update(crc uint16, data []byte) uint16 {
	for _, b := range data {
		crc = (crc >> 8) ^ crcTable[(crc^uint16(b))&0xFF]
	}
	return crc
}

type tagInfo struct {
	vbr bool
	// Audio frames (excluding the tag frame).
	frames uint32
	// Whole stream size in bytes.
	bytes     uint32
	toc       [100]byte
	quality   uint32
	lowpassHz float64
	// CBR kbps, or minimum bitrate for VBR.
	bitrate    uint32
	encDelay   uint32
	padding    uint32
	sampleRate uint32
	musicCRC   uint16
}

// Size of tag data written after the side info: "Xing" … quality (120) + LAME ext (36).
const tagBytes = 120 + 36

// encoderTag is the 9-byte encoder string of the LAME extension (ffmpeg only reads the
// gapless delays when it starts with "LAME").
var encoderTag = []byte("LAMEGo   ")

// makeTOC builds the TOC from audio frame offsets (from file start) and the total size.
func makeTOC(frameOffsets []int, total int) [100]byte {
	var t [100]byte
	n := len(frameOffsets)
	if n == 0 {
		return t
	}
	for i := range t {
		off := frameOffsets[min(i*n/100, n-1)]
		t[i] = byte(min(256*off/total, 255))
	}
	return t
}

// writeTag fills the tag into frame (which already holds the 4-byte header and zero side info).
func writeTag(frame []byte, sideBytes int, info *tagInfo) {
	p := 4 + sideBytes
	put := func(b []byte) {
		copy(frame[p:], b)
		p += len(b)
	}
	u32 := func(v uint32) []byte { return binary.BigEndian.AppendUint32(nil, v) }
	if info.vbr {
		put([]byte("Xing"))
	} else {
		put([]byte("Info"))
	}
	put(u32(0x0F))
	put(u32(info.frames))
	put(u32(info.bytes))
	put(info.toc[:])
	put(u32(info.quality))
	// LAME extension.
	put(encoderTag)
	if info.vbr {
		put([]byte{4})
	} else {
		put([]byte{1})
	}
	put([]byte{satU8(minF(math.Round(info.lowpassHz/100.0), 255.0))})
	put(make([]byte, 8)) // replay gain
	put([]byte{0})       // flags / ATH
	put([]byte{byte(min(info.bitrate, 255))})
	d := ((info.encDelay & 0xFFF) << 12) | (info.padding & 0xFFF)
	put(u32(d)[1:])
	var sr byte
	switch {
	case info.sampleRate <= 32000:
		sr = 0
	case info.sampleRate == 44100:
		sr = 1
	default:
		sr = 2
	}
	put([]byte{sr << 6})
	put([]byte{0})    // mp3 gain
	put([]byte{0, 0}) // preset / surround
	put(u32(info.bytes))
	put(binary.BigEndian.AppendUint16(nil, info.musicCRC))
	crcPos := 4 + sideBytes + tagBytes - 2
	crc := crc16ARC(frame[:crcPos])
	binary.BigEndian.PutUint16(frame[crcPos:], crc)
}
