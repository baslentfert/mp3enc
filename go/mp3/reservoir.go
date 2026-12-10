package mp3

// Bit-reservoir stream writer (DESIGN §8): each frame's main data first fills the free bytes
// left in earlier frames' main-data slots. Bytes stay in out until take hands them out; all
// offsets are absolute (counted from the start of the stream).

import "fmt"

const (
	// Maximum main_data_begin (9 bits, MPEG-1).
	resvMax = 511
	// Maximum main_data_begin in MPEG-2 LSF (8 bits).
	resvMaxLSF = 255
)

type streamWriter struct {
	// Bytes not yet taken, starting at stream offset base.
	out  []byte
	base int
	// Free main-data byte positions (absolute), oldest first (free[head:]).
	free []int
	head int
	// Start offset of every audio frame.
	frameOffsets []int
	// Reservoir cap (largest main_data_begin).
	max int
}

// newStreamWriter starts a stream with prefix (the placeholder for the Xing/Info frame).
func newStreamWriter(prefix []byte, max int) *streamWriter {
	return &streamWriter{out: append([]byte(nil), prefix...), max: max}
}

// available is the reservoir bytes available to the next frame (= its main_data_begin).
func (w *streamWriter) available() int { return len(w.free) - w.head }

// pushFrame appends a frame: head = header + side info, then a main-data slot of slot bytes.
func (w *streamWriter) pushFrame(head, main []byte, slot int) {
	if len(main) > w.available()+slot {
		panic(fmt.Sprintf("main data %d exceeds reservoir %d + slot %d", len(main), w.available(), slot))
	}
	w.frameOffsets = append(w.frameOffsets, w.base+len(w.out))
	w.out = append(w.out, head...)
	slotStart := w.base + len(w.out)
	w.out = append(w.out, make([]byte, slot)...)

	inResv := min(len(main), w.available())
	for _, b := range main[:inResv] {
		w.out[w.free[w.head]-w.base] = b
		w.head++
	}
	rest := main[inResv:]
	copy(w.out[slotStart-w.base:], rest)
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

// take removes and returns the bytes that are final: everything before the oldest reservoir
// byte a later frame may still fill (all: everything, at the end of the stream).
func (w *streamWriter) take(all bool) []byte {
	end := len(w.out)
	if !all && w.available() > 0 {
		end = w.free[w.head] - w.base
	}
	if end == 0 {
		return nil
	}
	done := make([]byte, end)
	copy(done, w.out)
	w.out = w.out[:copy(w.out, w.out[end:])]
	w.base += end
	return done
}
