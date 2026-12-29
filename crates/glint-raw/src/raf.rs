use crate::source::Source;
use crate::{tiff, Found};
use std::io::{Read, Seek};

pub const MAGIC: &[u8] = b"FUJIFILMCCD-RAW";

const FULL_SIZE: u16 = 0x0100;
const CROPPED_SIZE: u16 = 0x0111;

pub fn walk<R: Read + Seek>(src: &mut Source<R>, found: &mut Found) {
    if let (Some(offset), Some(len)) = (src.be32(84), src.be32(88)) {
        if let Some(exif) = found.add(src, offset.into(), len.into()) {
            tiff::walk(src, exif, found);
        }
    }
    if found.model.is_none() {
        found.model = src.bytes(28, 32).and_then(tiff::text);
    }
    found.sensor_size = sensor_size(src).or(found.sensor_size);
}

fn sensor_size<R: Read + Seek>(src: &mut Source<R>) -> Option<(u32, u32)> {
    let mut pos = u64::from(src.be32(92)?);
    if pos == 0 {
        return None;
    }
    let count = src.be32(pos)?;
    pos += 4;
    let mut full = None;
    for _ in 0..count.min(256) {
        let (Some(tag), Some(len)) = (src.be16(pos), src.be16(pos + 2)) else { break };
        if len == 4 && matches!(tag, FULL_SIZE | CROPPED_SIZE) {
            let (h, w) = (u32::from(src.be16(pos + 4)?), u32::from(src.be16(pos + 6)?));
            if w > 0 && h > 0 {
                if tag == CROPPED_SIZE {
                    return Some((w, h));
                }
                full = Some((w, h));
            }
        }
        pos += 4 + u64::from(len);
    }
    full
}
