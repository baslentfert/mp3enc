package mp3

// Bit-reservoir stream writer (DESIGN §8): the whole stream is kept in memory and each
// frame's main data first fills the free bytes left in earlier frames' main-data slots.

import "fmt"

const (
	// Maximum main_data_begin (9 bits, MPEG-1).
	resvMax = 511
	// Maximum main_data_begin in MPEG-2 LSF (8 bits).
	resvMaxLSF = 255
)

type streamWriter struct {
	out []byte
	// Free main-data byte positions in out, oldest first (free[head:]).
	free []int
	head int
	// Start offset of every audio frame in out.
	frameOffsets []int
	// Reservoir cap (largest main_data_begin).
	max int
}

// newStreamWriter starts a stream with prefix bytes reserved (for the Xing/Info frame).
func newStreamWriter(prefix, max int) *streamWriter {
	return &streamWriter{out: make([]byte, prefix), max: max}
}

// available is the reservoir bytes available to the next frame (= its main_data_begin).
func (w *streamWriter) available() int { return len(w.free) - w.head }

// pushFrame appends a frame: head = header + side info, then a main-data slot of slot bytes.
func (w *streamWriter) pushFrame(head, main []byte, slot int) {
	if len(main) > w.available()+slot {
		panic(fmt.Sprintf("main data %d exceeds reservoir %d + slot %d", len(main), w.available(), slot))
	}
	w.frameOffsets = append(w.frameOffsets, len(w.out))
	w.out = append(w.out, head...)
	slotStart := len(w.out)
	w.out = append(w.out, make([]byte, slot)...)

	inResv := min(len(main), w.available())
	for _, b := range main[:inResv] {
		w.out[w.free[w.head]] = b
		w.head++
	}
	rest := main[inResv:]
	copy(w.out[slotStart:], rest)
	for p := slotStart + len(rest); p < slotStart+slot; p++ {
		w.free = append(w.free, p)
	}
	if n := w.available(); n > w.max {
		w.head += n - w.max // dropped bytes stay zero (ancillary data)
	}
	if w.head > 4096 {
		w.free = append(w.free[:0], w.free[w.head:]...)
		w.head = 0
	}
}
