//! MPEG-1 Layer III (MP3) encoder, following `DESIGN.md`.

pub mod bands;
pub mod bitstream;
pub mod blockswitch;
pub mod encoder;
pub mod ffi;
pub mod filterbank;
pub mod huffman;
pub mod mdct;
pub mod psy;
pub mod quantize;
pub mod reservoir;
pub mod resample;
pub mod stream;
pub mod tables;
pub mod tuning;
pub mod wav;
pub mod xing;
