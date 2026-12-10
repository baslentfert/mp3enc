//! C ABI for embedding the encoder, e.g. as WebAssembly in a browser.
//!
//! The host allocates sample buffers with `mp3_alloc_f32`, fills them with PCM in int16 units
//! (±32768), calls `mp3_encode`, and reads the MP3 bytes via `mp3_result_ptr`/`mp3_result_len`
//! (or the error text via the same functions after a non-zero return).
//!
//! Streaming (memory independent of the input length): `mp3_stream_new`, then
//! `mp3_stream_encode` per piece, `mp3_stream_finish`, `mp3_stream_tag` (the Xing/LAME frame to
//! write over the first frame), `mp3_stream_free`. Each leaves its bytes in the same result buffer.

use crate::encoder::{encode, ChannelMode, Config, RateMode};
use crate::stream::StreamEncoder;
use crate::wav::Audio;
use std::sync::Mutex;

static RESULT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

#[no_mangle]
pub extern "C" fn mp3_alloc_f32(n: usize) -> *mut f32 {
    let mut v = vec![0.0f32; n];
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `p` must come from `mp3_alloc_f32(n)` with the same `n`, and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn mp3_free_f32(p: *mut f32, n: usize) {
    drop(Vec::from_raw_parts(p, n, n));
}

/// Encodes `n` samples per channel. `right` may be null for mono input.
/// `vbr` = 1: `value` is the VBR quality 0..9; otherwise `value` is the CBR bitrate in kbps.
/// `mode`: 0 joint stereo, 1 stereo, 2 mono. Returns 0 on success, 1 on error.
///
/// # Safety
/// `left` (and `right` when not null) must point to `n` valid samples.
#[no_mangle]
pub unsafe extern "C" fn mp3_encode(left: *const f32, right: *const f32, n: usize, sample_rate: u32, vbr: u32, value: u32, mode: u32) -> i32 {
    let mut channels = vec![std::slice::from_raw_parts(left, n).to_vec()];
    if !right.is_null() {
        channels.push(std::slice::from_raw_parts(right, n).to_vec());
    }
    let cfg = config(vbr, value, mode);
    let (code, bytes) = match encode(&Audio { sample_rate, channels }, &cfg) {
        Ok(e) => (0, e.bytes),
        Err(msg) => (1, msg.into_bytes()),
    };
    *RESULT.lock().unwrap() = bytes;
    code
}

#[no_mangle]
pub extern "C" fn mp3_result_ptr() -> *const u8 {
    RESULT.lock().unwrap().as_ptr()
}

#[no_mangle]
pub extern "C" fn mp3_result_len() -> usize {
    RESULT.lock().unwrap().len()
}

fn config(vbr: u32, value: u32, mode: u32) -> Config {
    Config {
        rate: if vbr == 1 { RateMode::Vbr(value) } else { RateMode::Cbr(value) },
        channel_mode: match mode {
            1 => ChannelMode::Stereo,
            2 => ChannelMode::Mono,
            _ => ChannelMode::Joint,
        },
        ..Config::default()
    }
}

fn set_result(bytes: Vec<u8>) {
    *RESULT.lock().unwrap() = bytes;
}

/// Creates a stream encoder for `channels` (1 or 2) input channels; arguments as `mp3_encode`.
/// Returns null on error (message in the result buffer). The result buffer then holds nothing.
#[no_mangle]
pub extern "C" fn mp3_stream_new(sample_rate: u32, channels: u32, vbr: u32, value: u32, mode: u32) -> *mut StreamEncoder {
    if channels != 1 && channels != 2 {
        set_result(b"1 or 2 channels".to_vec());
        return std::ptr::null_mut();
    }
    match StreamEncoder::new(sample_rate, channels as usize, &config(vbr, value, mode)) {
        Ok(enc) => {
            set_result(Vec::new());
            Box::into_raw(Box::new(enc))
        }
        Err(msg) => {
            set_result(msg.into_bytes());
            std::ptr::null_mut()
        }
    }
}

/// Adds `n` samples per channel (`right` null for mono input); the bytes that are final are
/// left in the result buffer. Returns 0, or 1 if the stream is already finished or `right` does
/// not match the channel count.
///
/// # Safety
/// `s` from `mp3_stream_new`, not freed; `left` (and `right` for stereo) point to `n` samples.
#[no_mangle]
pub unsafe extern "C" fn mp3_stream_encode(s: *mut StreamEncoder, left: *const f32, right: *const f32, n: usize) -> i32 {
    let enc = &mut *s;
    if enc.is_finished() {
        set_result(b"stream already finished".to_vec());
        return 1;
    }
    if right.is_null() != (enc.input_channels() == 1) {
        set_result(b"right must be null exactly for mono input".to_vec());
        return 1;
    }
    let l = std::slice::from_raw_parts(left, n);
    let bytes = if right.is_null() {
        enc.encode(&[l])
    } else {
        enc.encode(&[l, std::slice::from_raw_parts(right, n)])
    };
    set_result(bytes);
    0
}

/// Encodes the rest; the last bytes are left in the result buffer. Returns 0, or 1 if called twice.
///
/// # Safety
/// `s` from `mp3_stream_new`, not freed.
#[no_mangle]
pub unsafe extern "C" fn mp3_stream_finish(s: *mut StreamEncoder) -> i32 {
    let enc = &mut *s;
    if enc.is_finished() {
        set_result(b"stream already finished".to_vec());
        return 1;
    }
    set_result(enc.finish());
    0
}

/// Leaves the Xing/LAME tag frame in the result buffer (empty without a tag). Returns 0, or 1
/// before `mp3_stream_finish`.
///
/// # Safety
/// `s` from `mp3_stream_new`, not freed.
#[no_mangle]
pub unsafe extern "C" fn mp3_stream_tag(s: *mut StreamEncoder) -> i32 {
    let enc = &*s;
    if !enc.is_finished() {
        set_result(b"stream not finished".to_vec());
        return 1;
    }
    set_result(enc.tag_frame().unwrap_or_default());
    0
}

/// # Safety
/// `s` from `mp3_stream_new` (or null), not freed twice.
#[no_mangle]
pub unsafe extern "C" fn mp3_stream_free(s: *mut StreamEncoder) {
    if !s.is_null() {
        drop(Box::from_raw(s));
    }
}
