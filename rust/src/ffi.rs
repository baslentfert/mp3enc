//! C ABI for embedding the encoder, e.g. as WebAssembly in a browser.
//!
//! The host allocates sample buffers with `mp3_alloc_f32`, fills them with PCM in int16 units
//! (±32768), calls `mp3_encode`, and reads the MP3 bytes via `mp3_result_ptr`/`mp3_result_len`
//! (or the error text via the same functions after a non-zero return).

use crate::encoder::{encode, ChannelMode, Config, RateMode};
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
    let cfg = Config {
        rate: if vbr == 1 { RateMode::Vbr(value) } else { RateMode::Cbr(value) },
        channel_mode: match mode {
            1 => ChannelMode::Stereo,
            2 => ChannelMode::Mono,
            _ => ChannelMode::Joint,
        },
        ..Config::default()
    };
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
