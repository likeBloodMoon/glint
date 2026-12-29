//! Finds the EXIF block in an image and copies only its tags out, so big files are never read whole.

use std::io::{self, BufReader, Read, Seek};

const MAX_VALUE: u64 = 64 * 1024;
const MAX_TOTAL: usize = 4 * 1024 * 1024;
const MAX_JPEG_SEGMENTS: usize = 4096;

const EXIF_IFD: u16 = 0x8769;
const GPS_IFD: u16 = 0x8825;
const INTEROP_IFD: u16 = 0xa005;
const TYPE_LONG: u16 = 4;

/// Returns a compact TIFF stream holding the tags of the first two IFDs, or `None` without EXIF.
pub fn extract_tiff<R: Read + Seek>(reader: R, len: u64) -> io::Result<Option<Vec<u8>>> {
    let mut src = Source { reader: BufReader::with_capacity(1024, reader), pos: 0, len, error: None };
    let out = locate(&mut src).and_then(|(start, end)| Compactor::run(&mut src, start, end));
    match (out, src.error) {
        (None, Some(e)) => Err(e),
        (out, _) => Ok(out),
    }
}

struct Source<R> {
    reader: BufReader<R>,
    pos: u64,
    len: u64,
    error: Option<io::Error>,
}

impl<R: Read + Seek> Source<R> {
    fn read_into(&mut self, at: u64, buf: &mut [u8]) -> Option<()> {
        let end = at.checked_add(buf.len() as u64)?;
        if self.error.is_some() || end > self.len {
            return None;
        }
        let delta = i64::try_from(at).ok()? - i64::try_from(self.pos).ok()?;
        match self.reader.seek_relative(delta).and_then(|()| self.reader.read_exact(buf)) {
            Ok(()) => {
                self.pos = end;
                Some(())
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    fn array<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
        let mut buf = [0; N];
        self.read_into(at, &mut buf)?;
        Some(buf)
    }
}

fn locate<R: Read + Seek>(src: &mut Source<R>) -> Option<(u64, u64)> {
    let head: [u8; 8] = src.array(0)?;
    let (start, end) = if head.starts_with(b"\xff\xd8") {
        locate_jpeg(src)?
    } else if head == *b"\x89PNG\r\n\x1a\n" {
        locate_png(src)?
    } else if head.starts_with(b"RIFF") && src.array(8)? == *b"WEBP" {
        locate_webp(src)?
    } else {
        (0, src.len)
    };
    // Some writers keep the JPEG-style identifier in PNG and WebP chunks too.
    let start = if src.array(start)? == *b"Exif\0\0" { start + 6 } else { start };
    Some((start, end.min(src.len)))
}

fn locate_jpeg<R: Read + Seek>(src: &mut Source<R>) -> Option<(u64, u64)> {
    let mut pos = 2;
    for _ in 0..MAX_JPEG_SEGMENTS {
        let [ff, code, hi, lo] = src.array(pos)?;
        if ff != 0xff {
            return None;
        }
        match code {
            0xff => pos += 1,
            0x01 | 0xd0..=0xd7 => pos += 2,
            0xd8..=0xda => return None,
            _ => {
                let end = pos + 2 + u64::from(u16::from_be_bytes([hi, lo])).max(2);
                if code == 0xe1 && end >= pos + 10 && src.array(pos + 4)? == *b"Exif\0\0" {
                    return Some((pos + 4, end));
                }
                pos = end;
            }
        }
    }
    None
}

fn locate_png<R: Read + Seek>(src: &mut Source<R>) -> Option<(u64, u64)> {
    let mut pos = 8;
    loop {
        let [a, b, c, d, kind @ ..]: [u8; 8] = src.array(pos)?;
        let data = pos + 8;
        let end = data + u64::from(u32::from_be_bytes([a, b, c, d]));
        match &kind {
            b"eXIf" => return Some((data, end)),
            b"IEND" => return None,
            _ => pos = end + 4,
        }
    }
}

fn locate_webp<R: Read + Seek>(src: &mut Source<R>) -> Option<(u64, u64)> {
    let mut pos = 12;
    loop {
        let [kind @ .., a, b, c, d]: [u8; 8] = src.array(pos)?;
        let data = pos + 8;
        let size = u64::from(u32::from_le_bytes([a, b, c, d]));
        if &kind == b"EXIF" {
            return Some((data, data + size));
        }
        pos = data + size + (size & 1);
    }
}

/// Rewrites IFDs into a small buffer, relocating value offsets and dropping oversized values.
struct Compactor<'a, R> {
    src: &'a mut Source<R>,
    start: u64,
    end: u64,
    little_endian: bool,
    out: Vec<u8>,
}

impl<'a, R: Read + Seek> Compactor<'a, R> {
    fn run(src: &'a mut Source<R>, start: u64, end: u64) -> Option<Vec<u8>> {
        let mut head: [u8; 8] = src.array(start)?;
        let little_endian = match &head[..4] {
            b"II\x2a\0" => true,
            b"MM\0\x2a" => false,
            _ => return None,
        };
        let mut c = Self { src, start, end, little_endian, out: Vec::with_capacity(4096) };
        let first = c.u32(&head, 4);
        c.put32(&mut head, 4, 8);
        c.out.extend_from_slice(&head);
        let (next, link) = c.copy_ifd(first, 0)?;
        if next != 0 && next != first {
            c.align();
            let at = c.out.len() as u32;
            if c.copy_ifd(next, 0).is_some() {
                c.patch32(link, at);
            }
        }
        Some(c.out)
    }

    /// Appends the IFD at `offset`; returns the next IFD's offset and where that link sits in `out`.
    fn copy_ifd(&mut self, offset: u32, parent: u16) -> Option<(u32, usize)> {
        let at = self.start + u64::from(offset);
        let head = self.read(at, 2)?;
        let declared = self.u16(&head, 0);
        let available = self.end.saturating_sub(at + 2) / 12;
        let count = u64::from(declared).min(available) as u16;
        let mut table = self.read(at + 2, u64::from(count) * 12)?;
        let link_at = at + 2 + u64::from(count) * 12;
        let next = match self.read(link_at, 4) {
            Some(b) if count == declared => self.u32(&b, 0),
            _ => 0,
        };

        let base = self.out.len();
        let link = base + 2 + table.len();
        self.out.resize(link + 4, 0);
        for entry in table.chunks_exact_mut(12) {
            self.copy_entry(entry, parent);
        }
        let mut count_bytes = [0; 2];
        self.put16(&mut count_bytes, 0, count);
        self.out[base..base + 2].copy_from_slice(&count_bytes);
        self.out[base + 2..link].copy_from_slice(&table);
        Some((next, link))
    }

    fn copy_entry(&mut self, entry: &mut [u8], parent: u16) {
        let tag = self.u16(entry, 0);
        let value = self.u32(entry, 8);
        self.align();
        let target = self.out.len() as u32;

        let is_pointer =
            matches!((parent, tag), (0, EXIF_IFD | GPS_IFD) | (EXIF_IFD, INTEROP_IFD));
        if is_pointer {
            let copied = self.out.len() < MAX_TOTAL && self.copy_ifd(value, tag).is_some();
            self.put16(entry, 2, TYPE_LONG);
            self.put32(entry, 4, u32::from(copied));
            self.put32(entry, 8, target);
            return;
        }

        let size = type_size(self.u16(entry, 2)) * u64::from(self.u32(entry, 4));
        if size <= 4 {
            return;
        }
        let data = if size <= MAX_VALUE && self.out.len() < MAX_TOTAL {
            self.read(self.start + u64::from(value), size)
        } else {
            None
        };
        match data {
            Some(data) => {
                self.out.extend_from_slice(&data);
                self.put32(entry, 8, target);
            }
            None => self.put32(entry, 4, 0),
        }
    }

    fn read(&mut self, at: u64, len: u64) -> Option<Vec<u8>> {
        if at.checked_add(len)? > self.end {
            return None;
        }
        let mut buf = vec![0; usize::try_from(len).ok()?];
        self.src.read_into(at, &mut buf)?;
        Some(buf)
    }

    fn align(&mut self) {
        if self.out.len() % 2 == 1 {
            self.out.push(0);
        }
    }

    fn u16(&self, b: &[u8], at: usize) -> u16 {
        let raw = [b[at], b[at + 1]];
        if self.little_endian { u16::from_le_bytes(raw) } else { u16::from_be_bytes(raw) }
    }

    fn u32(&self, b: &[u8], at: usize) -> u32 {
        let raw = [b[at], b[at + 1], b[at + 2], b[at + 3]];
        if self.little_endian { u32::from_le_bytes(raw) } else { u32::from_be_bytes(raw) }
    }

    fn put16(&self, b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&if self.little_endian { v.to_le_bytes() } else { v.to_be_bytes() });
    }

    fn put32(&self, b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&if self.little_endian { v.to_le_bytes() } else { v.to_be_bytes() });
    }

    fn patch32(&mut self, at: usize, v: u32) {
        let raw = if self.little_endian { v.to_le_bytes() } else { v.to_be_bytes() };
        self.out[at..at + 4].copy_from_slice(&raw);
    }
}

fn type_size(kind: u16) -> u64 {
    match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 0,
    }
}
