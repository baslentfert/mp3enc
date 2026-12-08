//! WAV reader: PCM 8/16/24/32-bit int, 32/64-bit float, WAVE_FORMAT_EXTENSIBLE.
//! Samples are returned as f32 scaled to ±32768 (int16 units).

pub struct Audio {
    pub sample_rate: u32,
    /// One vector per channel, all the same length.
    pub channels: Vec<Vec<f32>>,
}

impl Audio {
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, |c| c.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SampleFormat {
    Int,
    Float,
}

struct Fmt {
    format: SampleFormat,
    channels: usize,
    sample_rate: u32,
    bits: usize,
    block_align: usize,
}

fn u16le(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}

fn u32le(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

pub fn read_file(path: &str) -> Result<Audio, String> {
    let data = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    parse(&data)
}

fn parse_fmt(c: &[u8]) -> Result<Fmt, String> {
    if c.len() < 16 {
        return Err("fmt chunk too short".into());
    }
    let mut tag = u16le(c, 0);
    if tag == 0xFFFE {
        if c.len() < 26 {
            return Err("WAVE_FORMAT_EXTENSIBLE fmt chunk too short".into());
        }
        tag = u16le(c, 24); // first two bytes of the SubFormat GUID
    }
    let format = match tag {
        1 => SampleFormat::Int,
        3 => SampleFormat::Float,
        t => return Err(format!("unsupported WAV format tag {t:#x}")),
    };
    let fmt = Fmt {
        format,
        channels: u16le(c, 2) as usize,
        sample_rate: u32le(c, 4),
        block_align: u16le(c, 12) as usize,
        bits: u16le(c, 14) as usize,
    };
    if fmt.channels == 0 || fmt.channels > 2 {
        return Err(format!("{} channels not supported (1 or 2 only)", fmt.channels));
    }
    let ok = match format {
        SampleFormat::Int => matches!(fmt.bits, 8 | 16 | 24 | 32),
        SampleFormat::Float => matches!(fmt.bits, 32 | 64),
    };
    if !ok {
        return Err(format!("unsupported sample size {} bits", fmt.bits));
    }
    if fmt.block_align < fmt.channels * fmt.bits / 8 {
        return Err("invalid block align".into());
    }
    Ok(fmt)
}

pub fn parse(data: &[u8]) -> Result<Audio, String> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut pos = 12;
    let mut fmt = None;
    let mut body: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32le(data, pos + 4) as usize;
        let start = pos + 8;
        let end = start.saturating_add(size).min(data.len());
        match id {
            b"fmt " => fmt = Some(parse_fmt(&data[start..end])?),
            b"data" => body = Some(&data[start..end]),
            _ => {}
        }
        pos = start.saturating_add(size).saturating_add(size & 1);
    }
    let fmt = fmt.ok_or("missing fmt chunk")?;
    let body = body.ok_or("missing data chunk")?;

    let bytes = fmt.block_align / fmt.channels; // container size per sample
    let frames = body.len() / fmt.block_align;
    let mut channels = vec![Vec::with_capacity(frames); fmt.channels];
    for f in 0..frames {
        for (ch, out) in channels.iter_mut().enumerate() {
            let p = f * fmt.block_align + ch * bytes;
            let s = &body[p..p + bytes];
            let v = match (fmt.format, fmt.bits) {
                (SampleFormat::Float, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]) * 32768.0,
                (SampleFormat::Float, _) => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&s[..8]);
                    (f64::from_le_bytes(b) * 32768.0) as f32
                }
                (SampleFormat::Int, 8) => (s[0] as f32 - 128.0) * 256.0,
                _ => {
                    // Signed little-endian integer, left-justified in its container.
                    let mut acc: i64 = 0;
                    for (i, &b) in s.iter().enumerate() {
                        acc |= (b as i64) << (8 * i);
                    }
                    let shift = 64 - 8 * bytes;
                    let v = (acc << shift) >> shift;
                    v as f32 / (1u64 << (8 * bytes - 16)) as f32
                }
            };
            out.push(v);
        }
    }
    Ok(Audio { sample_rate: fmt.sample_rate, channels })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(tag: u16, ch: u16, bits: u16, payload: &[u8]) -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        v.extend(16u32.to_le_bytes());
        v.extend(tag.to_le_bytes());
        v.extend(ch.to_le_bytes());
        v.extend(44100u32.to_le_bytes());
        v.extend((44100 * ch as u32 * bits as u32 / 8).to_le_bytes());
        v.extend((ch * bits / 8).to_le_bytes());
        v.extend(bits.to_le_bytes());
        v.extend(b"data");
        v.extend((payload.len() as u32).to_le_bytes());
        v.extend(payload);
        v
    }

    #[test]
    fn pcm16_and_24() {
        let a = parse(&wav(1, 1, 16, &[0x00, 0x80, 0xff, 0x7f])).unwrap();
        assert_eq!(a.channels[0], vec![-32768.0, 32767.0]);
        let a = parse(&wav(1, 1, 24, &[0x00, 0x00, 0x80])).unwrap();
        assert_eq!(a.channels[0], vec![-32768.0]);
        let a = parse(&wav(3, 2, 32, &[0, 0, 0, 0x3f, 0, 0, 0x80, 0xbf])).unwrap();
        assert_eq!(a.channels[0], vec![16384.0]);
        assert_eq!(a.channels[1], vec![-32768.0]);
    }
}
