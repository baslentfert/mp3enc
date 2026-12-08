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

#ifdef __cplusplus
}
#endif

#endif
