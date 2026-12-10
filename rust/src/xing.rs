//! Xing/Info frame with LAME extension (gapless delay/padding, CRCs), DESIGN §9.

use std::sync::OnceLock;

fn crc_table() -> &'static [u16; 256] {
    static T: OnceLock<[u16; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u16; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut c = i as u16;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xA001 } else { c >> 1 };
            }
            *v = c;
        }
        t
    })
}

/// CRC-16/ARC (reflected poly 0xA001, init 0).
pub fn crc16_arc(data: &[u8]) -> u16 {
    crc16_arc_update(0, data)
}

/// Continues a CRC-16/ARC over more data: `crc16_arc(a ++ b) == crc16_arc_update(crc16_arc(a), b)`.
pub fn crc16_arc_update(crc: u16, data: &[u8]) -> u16 {
    let t = crc_table();
    data.iter().fold(crc, |crc, &b| (crc >> 8) ^ t[((crc ^ b as u16) & 0xFF) as usize])
}

pub struct TagInfo {
    pub vbr: bool,
    /// Audio frames (excluding the tag frame).
    pub frames: u32,
    /// Whole stream size in bytes.
    pub bytes: u32,
    pub toc: [u8; 100],
    pub quality: u32,
    pub lowpass_hz: f64,
    /// CBR kbps, or minimum bitrate for VBR.
    pub bitrate: u32,
    pub enc_delay: u32,
    pub padding: u32,
    pub sample_rate: u32,
    pub music_crc: u16,
}

/// Size of tag data written after the side info: "Xing" … quality (120) + LAME ext (36).
pub const TAG_BYTES: usize = 120 + 36;

/// TOC from audio frame offsets (from file start) and total size.
pub fn toc(frame_offsets: &[usize], total: usize) -> [u8; 100] {
    let mut t = [0u8; 100];
    let n = frame_offsets.len();
    if n == 0 {
        return t;
    }
    for (i, v) in t.iter_mut().enumerate() {
        let off = frame_offsets[(i * n / 100).min(n - 1)];
        // u64: 256 · offset overflows a 32-bit usize (WebAssembly) above 16 MB.
        *v = (256 * off as u64 / total as u64).min(255) as u8;
    }
    t
}

/// Fill the tag into `frame` (which already holds the 4-byte header and zero side info).
pub fn write_tag(frame: &mut [u8], side_bytes: usize, info: &TagInfo) {
    let mut p = 4 + side_bytes;
    let mut put = |bytes: &[u8]| {
        frame[p..p + bytes.len()].copy_from_slice(bytes);
        p += bytes.len();
    };
    put(if info.vbr { b"Xing" } else { b"Info" });
    put(&0x0Fu32.to_be_bytes());
    put(&info.frames.to_be_bytes());
    put(&info.bytes.to_be_bytes());
    put(&info.toc);
    put(&info.quality.to_be_bytes());
    // LAME extension.
    put(b"LAMERust ");
    put(&[if info.vbr { 4 } else { 1 }]);
    put(&[(info.lowpass_hz / 100.0).round().min(255.0) as u8]);
    put(&[0; 8]); // replay gain
    put(&[0]); // flags / ATH
    put(&[info.bitrate.min(255) as u8]);
    let d = ((info.enc_delay & 0xFFF) << 12) | (info.padding & 0xFFF);
    put(&d.to_be_bytes()[1..]);
    let sr_bits = match info.sample_rate {
        0..=32000 => 0,
        44100 => 1,
        _ => 2,
    };
    put(&[sr_bits << 6]);
    put(&[0]); // mp3 gain
    put(&[0, 0]); // preset / surround
    put(&info.bytes.to_be_bytes());
    put(&info.music_crc.to_be_bytes());
    let crc_pos = 4 + side_bytes + TAG_BYTES - 2;
    let crc = crc16_arc(&frame[..crc_pos]);
    frame[crc_pos..crc_pos + 2].copy_from_slice(&crc.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_arc_check() {
        assert_eq!(crc16_arc(b"123456789"), 0xBB3D);
        assert_eq!(crc16_arc_update(crc16_arc(b"1234"), b"56789"), 0xBB3D);
    }
}
