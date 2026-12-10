/* C ABI for embedding the encoder (mirrors rust/src/ffi.rs).
 *
 * The host allocates sample buffers with mp3_alloc_f32, fills them with PCM in int16 units
 * (±32768), calls mp3_encode, and reads the MP3 bytes via mp3_result_ptr / mp3_result_len
 * (or the error text via the same functions after a non-zero return). */
#ifndef MP3ENC_H
#define MP3ENC_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

float* mp3_alloc_f32(size_t n);
/* `p` must come from mp3_alloc_f32(n) with the same n, and not be freed twice. */
void mp3_free_f32(float* p, size_t n);
/* Encodes n samples per channel. `right` may be NULL for mono input.
 * vbr = 1: `value` is the VBR quality 0..9; otherwise `value` is the CBR bitrate in kbps.
 * mode: 0 joint stereo, 1 stereo, 2 mono. Returns 0 on success, 1 on error. */
int32_t mp3_encode(const float* left, const float* right, size_t n, uint32_t sample_rate, uint32_t vbr,
                   uint32_t value, uint32_t mode);
const uint8_t* mp3_result_ptr(void);
size_t mp3_result_len(void);

/* Streaming encoder: feed PCM in pieces of any length, write out the bytes each call returns,
 * and after mp3_stream_finish write the tag frame (if any) over the start of the output.
 * The concatenated output equals mp3_encode on the whole signal.
 *
 * Every call except create stores its bytes (or the error text after a non-zero return) in a
 * buffer owned by the stream: read it with mp3_stream_result_ptr / mp3_stream_result_len. It
 * stays valid until the next call on the same stream or mp3_stream_free; copy it out first.
 * One stream must not be used from two threads at once; different streams are independent. */
typedef struct mp3_stream mp3_stream;

/* channels: 1 or 2; vbr, value and mode as for mp3_encode. Returns NULL on error, with the
 * error text in mp3_result_ptr / mp3_result_len. Free the stream with mp3_stream_free. */
mp3_stream* mp3_stream_create(uint32_t sample_rate, uint32_t channels, uint32_t vbr, uint32_t value, uint32_t mode);
/* Adds n samples per channel (n may be 0); `right` must be NULL for mono input and non-NULL
 * for stereo input. Result: the MP3 bytes that are final so far (possibly none).
 * Returns 0 on success, 1 on error (also after mp3_stream_finish). */
int32_t mp3_stream_encode(mp3_stream* s, const float* left, const float* right, size_t n);
/* Encodes the rest. Result: the last MP3 bytes. Returns 0 on success, 1 on error (called twice). */
int32_t mp3_stream_finish(mp3_stream* s);
/* After mp3_stream_finish. Result: the Xing/LAME tag frame to write over the first bytes of the
 * stream (the same size as the first frame), empty when there is none. Returns 0 on success,
 * 1 on error (before mp3_stream_finish). */
int32_t mp3_stream_tag_frame(mp3_stream* s);
const uint8_t* mp3_stream_result_ptr(const mp3_stream* s);
size_t mp3_stream_result_len(const mp3_stream* s);
/* Frees the stream and its result buffer; NULL is ignored. */
void mp3_stream_free(mp3_stream* s);

#ifdef __cplusplus
}
#endif

#endif
