use crate::source::Source;
use std::io::{Read, Seek};

const MAX_SEGMENTS: usize = 64;
const MAX_LEN: u64 = 256 * 1024 * 1024;

pub struct JpegInfo {
    pub size: (u32, u32),
    /// Offset of the SOF marker inside the stream.
    pub sof: u64,
    /// Absolute offset of the TIFF header in the Exif segment.
    pub exif: Option<u64>,
}

/// Walks the markers up to the first SOF. `None` unless the stream is a JPEG ordinary decoders can show:
/// lossless (SOF3) and 12-bit streams are sensor data.
pub fn probe<R: Read + Seek>(src: &mut Source<R>, offset: u64, len: u64) -> Option<JpegInfo> {
    if len > MAX_LEN || !src.contains(offset, len) || len < 4 || src.array(offset)? != [0xFF, 0xD8] {
        return None;
    }
    let end = offset + len;
    let mut pos = offset + 2;
    let mut exif = None;
    for _ in 0..MAX_SEGMENTS {
        let [ff, mut marker] = src.array(pos)?;
        if ff != 0xFF {
            return None;
        }
        while marker == 0xFF {
            pos += 1;
            if pos + 2 > end {
                return None;
            }
            marker = src.array::<2>(pos)?[1];
        }
        let body = pos + 4;
        let seg_len = u64::from(src.be16(pos + 2)?);
        if seg_len < 2 || pos + 2 + seg_len > end {
            return None;
        }
        match marker {
            0xC0..=0xC2 => {
                let [precision, h0, h1, w0, w1, components] = src.array(body)?;
                let size = (u32::from(u16::from_be_bytes([w0, w1])), u32::from(u16::from_be_bytes([h0, h1])));
                let ok = precision == 8 && matches!(components, 1 | 3) && size.0 > 0 && size.1 > 0;
                return ok.then_some(JpegInfo { size, sof: pos - offset, exif });
            }
            0xC4 | 0xDB | 0xDD | 0xE0..=0xEF | 0xFE => {}
            _ => return None,
        }
        if marker == 0xE1 && exif.is_none() && seg_len > 8 && src.array(body) == Some(*b"Exif\0\0") {
            exif = Some(body + 6);
        }
        pos += 2 + seg_len;
    }
    None
}

/// Drops padding after the end marker, or adds the marker if the camera left it out.
pub fn finish(data: &mut Vec<u8>, sof: usize) {
    if data.ends_with(&[0xFF, 0xD9]) {
        return;
    }
    let tail = data.get(sof..).unwrap_or_default();
    match tail.windows(2).rposition(|w| w == [0xFF, 0xD9]) {
        Some(i) => data.truncate(sof + i + 2),
        None => data.extend_from_slice(&[0xFF, 0xD9]),
    }
}
