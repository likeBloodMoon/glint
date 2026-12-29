use crate::source::Source;
use crate::{tiff, Found};
use std::io::{Read, Seek};

const CANON_UUID: [u8; 16] = *b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48";
const PREVIEW_UUID: [u8; 16] = *b"\xea\xf4\x2b\x5e\x1c\x98\x4b\x88\xb9\xfb\xb7\xdc\x40\x6e\x4d\x16";
const MAX_BOXES: usize = 256;

#[derive(Clone, Copy)]
struct Box {
    kind: [u8; 4],
    start: u64,
    /// First byte after the header.
    body: u64,
    end: u64,
}

fn boxes<R: Read + Seek>(src: &mut Source<R>, mut pos: u64, end: u64) -> Vec<Box> {
    let mut out = Vec::new();
    while out.len() < MAX_BOXES && pos < end {
        let Some(b) = read_box(src, pos, end) else { break };
        out.push(b);
        pos = b.end;
    }
    out
}

fn read_box<R: Read + Seek>(src: &mut Source<R>, start: u64, limit: u64) -> Option<Box> {
    let small = src.be32(start)?;
    let kind = src.array(start + 4)?;
    let (size, header) = match small {
        0 => (limit - start, 8),
        1 => (src.be64(start + 8)?, 16),
        n => (u64::from(n), 8),
    };
    let end = start.checked_add(size)?;
    (size >= header && end <= limit).then_some(Box { kind, start, body: start + header, end })
}

/// Canon CR3: THMB and CMT1 in `moov`, PRVW in its own `uuid`, the full-size JPEG as a track sample in `mdat`.
pub fn walk<R: Read + Seek>(src: &mut Source<R>, found: &mut Found) {
    let len = src.len();
    for b in boxes(src, 0, len) {
        match &b.kind {
            b"moov" => {
                for inner in boxes(src, b.body, b.end) {
                    match &inner.kind {
                        b"uuid" if src.array(inner.body) == Some(CANON_UUID) => canon(src, inner, found),
                        b"trak" => {
                            if let Some((offset, len)) = first_sample(src, inner) {
                                found.add(src, offset, len);
                            }
                        }
                        _ => {}
                    }
                }
            }
            b"uuid" if src.array(b.body) == Some(PREVIEW_UUID) => {
                for inner in boxes(src, b.body + 24, b.end) {
                    if &inner.kind == b"PRVW" {
                        embedded(src, inner, 20, found);
                    }
                }
            }
            _ => {}
        }
    }
}

fn canon<R: Read + Seek>(src: &mut Source<R>, uuid: Box, found: &mut Found) {
    for b in boxes(src, uuid.body + 16, uuid.end) {
        match &b.kind {
            b"CMT1" => {
                if let Some(size) = tiff::walk(src, b.body, found) {
                    found.sensor_size = Some(size);
                }
            }
            b"THMB" => embedded(src, b, 16, found),
            _ => {}
        }
    }
}

/// A JPEG behind a short header whose exact length varies between firmware versions.
fn embedded<R: Read + Seek>(src: &mut Source<R>, b: Box, len_at: u64, found: &mut Found) {
    let Some(len) = src.be32(b.start + len_at).map(u64::from) else { return };
    let first = b.start + len_at + 4;
    for offset in first..first + 9 {
        if src.array(offset) == Some([0xFF, 0xD8, 0xFF]) && offset < b.end {
            let room = b.end - offset;
            found.add(src, offset, if len == 0 { room } else { len.min(room) });
            return;
        }
    }
}

fn first_sample<R: Read + Seek>(src: &mut Source<R>, trak: Box) -> Option<(u64, u64)> {
    let mut stbl = trak;
    for kind in [b"mdia", b"minf", b"stbl"] {
        stbl = boxes(src, stbl.body, stbl.end).into_iter().find(|b| &b.kind == kind)?;
    }
    let (mut offset, mut len) = (None, None);
    for b in boxes(src, stbl.body, stbl.end) {
        match &b.kind {
            b"stsz" => {
                len = match src.be32(b.body + 4)? {
                    0 if src.be32(b.body + 8)? > 0 => src.be32(b.body + 12),
                    0 => None,
                    n => Some(n),
                }
            }
            b"stco" if src.be32(b.body + 4)? > 0 => offset = src.be32(b.body + 8).map(u64::from),
            b"co64" if src.be32(b.body + 4)? > 0 => offset = src.be64(b.body + 8),
            _ => {}
        }
    }
    Some((offset?, u64::from(len?)))
}
