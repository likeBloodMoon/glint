//! Ratings embedded in a JPEG's APP1 segments.

use crate::{xml, Mark};
use std::io::{BufReader, Read, Seek};

const READ_CAP: usize = 512 * 1024;
const BUFFER: usize = 16 * 1024;
const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const EXIF_HEADER: &[u8] = b"Exif\0\0";
const TAG_RATING: u16 = 0x4746;
const TAG_RATING_PERCENT: u16 = 0x4749;

/// The XMP rating, else the EXIF one. Looks no further than the first 512 KiB and skips other segments.
pub fn rating<R: Read + Seek>(source: R) -> Option<Mark> {
    let mut reader = BufReader::with_capacity(BUFFER, source);
    let mut exif = None;
    let xmp = segments(&mut reader, &mut exif);
    xmp.or(exif)
}

fn segments<R: Read + Seek>(reader: &mut BufReader<R>, exif: &mut Option<Mark>) -> Option<Mark> {
    let mut start = [0; 2];
    reader.read_exact(&mut start).ok()?;
    if start != [0xFF, 0xD8] {
        return None;
    }
    let mut pos = 2;
    let mut segment = Vec::new();
    loop {
        let mut byte = [0; 1];
        reader.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            return None;
        }
        while byte[0] == 0xFF {
            pos += 1;
            if pos + BUFFER > READ_CAP {
                return None;
            }
            reader.read_exact(&mut byte).ok()?;
        }
        pos += 1;
        let marker = byte[0];
        match marker {
            0x01 | 0xD0..=0xD7 => continue,
            0x00 | 0xD9 | 0xDA => return None,
            _ => {}
        }
        let mut len = [0; 2];
        reader.read_exact(&mut len).ok()?;
        let len = usize::from(u16::from_be_bytes(len));
        let body = len.checked_sub(2)?;
        pos += len;
        if pos + BUFFER > READ_CAP {
            return None;
        }
        if marker != 0xE1 {
            reader.seek_relative(body as i64).ok()?;
            continue;
        }
        segment.resize(body, 0);
        reader.read_exact(&mut segment).ok()?;
        if let Some(packet) = segment.strip_prefix(XMP_HEADER) {
            if let Some(mark) = xml::rating(packet) {
                return Some(mark);
            }
        } else if let Some(tiff) = segment.strip_prefix(EXIF_HEADER) {
            if exif.is_none() {
                *exif = exif_rating(tiff);
            }
        }
    }
}

fn exif_rating(tiff: &[u8]) -> Option<Mark> {
    let big = match tiff.get(..4)? {
        b"II*\0" => false,
        b"MM\0*" => true,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let mut percent = None;
    for i in 0..usize::from(u16_at(ifd)?) {
        let Some(entry) = ifd.checked_add(2 + i * 12) else { break };
        let Some(tag) = u16_at(entry) else { break };
        if tag != TAG_RATING && tag != TAG_RATING_PERCENT {
            continue;
        }
        let value = match u16_at(entry + 2) {
            Some(1) => tiff.get(entry + 8).map(|&b| u32::from(b)),
            Some(3) => u16_at(entry + 8).map(u32::from),
            Some(4) => u32_at(entry + 8),
            _ => None,
        };
        match value {
            Some(v) if tag == TAG_RATING => return Some(Mark::from_number(v.into())),
            Some(v) => percent = Some(v),
            None => {}
        }
    }
    let rating = match percent? {
        0 => 0,
        1..=12 => 1,
        13..=37 => 2,
        38..=62 => 3,
        63..=87 => 4,
        _ => 5,
    };
    Some(Mark { rating, rejected: false })
}
