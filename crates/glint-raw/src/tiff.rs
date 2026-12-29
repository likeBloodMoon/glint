use crate::source::Source;
use crate::{area, Found};
use glint_core::Orientation;
use std::collections::VecDeque;
use std::io::{Read, Seek};

const MAX_IFDS: usize = 64;
const MAX_ENTRIES: u16 = 1000;
const MAX_SUB_IFDS: u32 = 32;

const PHOTOMETRIC_YCBCR: u32 = 6;
const PHOTOMETRIC_CFA: u32 = 32803;
const PHOTOMETRIC_LINEAR_RAW: u32 = 34892;

/// Byte order plus the absolute position that offsets are relative to.
#[derive(Clone, Copy)]
struct Ctx {
    base: u64,
    le: bool,
    panasonic: bool,
}

impl Ctx {
    fn u16(self, b: [u8; 2]) -> u16 {
        if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
    }

    fn u32(self, b: [u8; 4]) -> u32 {
        if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    First,
    Chained,
    Sub,
    Exif,
    Nikon,
    Pentax,
    Olympus,
    OlympusCamera,
}

#[derive(Clone, Copy)]
struct Entry {
    tag: u16,
    ty: u16,
    count: u32,
    value: [u8; 4],
    /// Absolute position of the value bytes.
    at: u64,
}

struct Ifd {
    ctx: Ctx,
    entries: Vec<Entry>,
    next: u32,
}

impl Ifd {
    fn read<R: Read + Seek>(src: &mut Source<R>, ctx: Ctx, pos: u64) -> Option<Self> {
        let count = ctx.u16(src.array(pos)?);
        if count == 0 || count > MAX_ENTRIES {
            return None;
        }
        let size = u64::from(count) * 12;
        let entries = src
            .bytes(pos + 2, size)?
            .chunks_exact(12)
            .enumerate()
            .map(|(i, e)| {
                let value = [e[8], e[9], e[10], e[11]];
                let (ty, count) = (ctx.u16([e[2], e[3]]), ctx.u32([e[4], e[5], e[6], e[7]]));
                let inline = u64::from(count) * type_size(ty) <= 4;
                let at = if inline { pos + 2 + i as u64 * 12 + 8 } else { ctx.base + u64::from(ctx.u32(value)) };
                Entry { tag: ctx.u16([e[0], e[1]]), ty, count, value, at }
            })
            .collect();
        let next = src.array(pos + 2 + size).map_or(0, |b| ctx.u32(b));
        Some(Self { ctx, entries, next })
    }

    fn get(&self, tag: u16) -> Option<Entry> {
        self.entries.iter().copied().find(|e| e.tag == tag)
    }

    /// The first (inline) integer of a tag.
    fn int(&self, tag: u16) -> Option<u32> {
        let e = self.get(tag)?;
        match e.ty {
            1 => Some(e.value[0].into()),
            3 => Some(self.ctx.u16([e.value[0], e.value[1]]).into()),
            4 | 13 => Some(self.ctx.u32(e.value)),
            _ => None,
        }
    }

    /// The value of a tag that holds exactly one integer.
    fn single(&self, tag: u16) -> Option<u32> {
        self.get(tag).filter(|e| e.count == 1)?;
        self.int(tag)
    }

    fn size(&self, width: u16, height: u16) -> Option<(u32, u32)> {
        let size = (self.int(width)?, self.int(height)?);
        (size.0 > 0 && size.1 > 0).then_some(size)
    }

    fn string<R: Read + Seek>(&self, src: &mut Source<R>, tag: u16) -> Option<String> {
        let e = self.get(tag).filter(|e| e.ty == 2)?;
        text(src.bytes(e.at, u64::from(e.count.min(256)))?)
    }

    fn pointers<R: Read + Seek>(&self, src: &mut Source<R>, tag: u16) -> Vec<u64> {
        let Some(e) = self.get(tag).filter(|e| matches!(e.ty, 4 | 13)) else { return Vec::new() };
        let len = u64::from(e.count.min(MAX_SUB_IFDS)) * 4;
        let Some(bytes) = src.bytes(e.at, len) else { return Vec::new() };
        bytes
            .chunks_exact(4)
            .map(|b| self.ctx.base + u64::from(self.ctx.u32([b[0], b[1], b[2], b[3]])))
            .collect()
    }
}

fn type_size(ty: u16) -> u64 {
    match ty {
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

/// A NUL-terminated, space-padded camera string.
pub fn text(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.split(|&b| b == 0).next()?;
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Reads a TIFF header at `base`: byte order and the absolute position of IFD0.
fn header<R: Read + Seek>(src: &mut Source<R>, base: u64) -> Option<(Ctx, u64)> {
    let h: [u8; 8] = src.array(base)?;
    let le = match &h[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let mut ctx = Ctx { base, le, panasonic: false };
    match ctx.u16([h[2], h[3]]) {
        // Plain TIFF, then Olympus "RO" and "RS".
        42 | 0x4F52 | 0x5352 => {}
        0x55 => ctx.panasonic = true,
        _ => return None,
    }
    Some((ctx, base + u64::from(ctx.u32([h[4], h[5], h[6], h[7]]))))
}

/// Walks the TIFF structure at `base`, adding previews and metadata to `found`. Returns IFD0's image size.
pub fn walk<R: Read + Seek>(src: &mut Source<R>, base: u64, found: &mut Found) -> Option<(u32, u32)> {
    let (ctx, ifd0) = header(src, base)?;
    let mut queue = VecDeque::from([(ctx, ifd0, Kind::First)]);
    let mut visited: Vec<u64> = Vec::new();
    let mut embedded_exif = None;
    let (mut raw, mut stated, mut first) = (None, None, None);

    while let Some((ctx, pos, kind)) = queue.pop_front() {
        if visited.len() >= MAX_IFDS {
            break;
        }
        if visited.contains(&pos) {
            continue;
        }
        visited.push(pos);
        let Some(ifd) = Ifd::read(src, ctx, pos) else { continue };

        match kind {
            Kind::First | Kind::Chained | Kind::Sub => {
                if kind == Kind::First {
                    first = ifd.size(0x0100, 0x0101);
                    read_identity(src, &ifd, found);
                    if ctx.panasonic {
                        raw = panasonic_size(&ifd);
                        for tag in [0x002E, 0x0127] {
                            if let Some(e) = ifd.get(tag) {
                                embedded_exif = found.add(src, e.at, e.count.into()).or(embedded_exif);
                            }
                        }
                    }
                }
                add_previews(src, &ifd, found);
                if is_sensor_image(&ifd) {
                    raw = larger(raw, ifd.size(0x0100, 0x0101));
                } else if kind == Kind::First && !matches!(ifd.int(0x0103), Some(6 | 7)) && !is_reduced(&ifd) {
                    stated = larger(stated, first);
                }
                for sub in ifd.pointers(src, 0x014A) {
                    queue.push_back((ctx, sub, Kind::Sub));
                }
                for exif in ifd.pointers(src, 0x8769) {
                    queue.push_back((ctx, exif, Kind::Exif));
                }
                // Pentax DNGs keep their maker note in DNGPrivateData.
                if let Some(next) = ifd.get(0xC634).and_then(|e| maker_note(src, ctx, e)) {
                    queue.push_back(next);
                }
                if kind != Kind::Sub && ifd.next != 0 {
                    queue.push_back((ctx, ctx.base + u64::from(ifd.next), Kind::Chained));
                }
            }
            Kind::Exif => {
                stated = larger(stated, ifd.size(0xA002, 0xA003));
                if let Some(next) = ifd.get(0x927C).and_then(|e| maker_note(src, ctx, e)) {
                    queue.push_back(next);
                }
            }
            Kind::Nikon => {
                for preview in ifd.pointers(src, 0x0011) {
                    queue.push_back((ctx, preview, Kind::Sub));
                }
            }
            Kind::Pentax => add_pair(src, &ifd, 0x0004, 0x0003, found),
            Kind::Olympus => {
                add_pair(src, &ifd, 0x0088, 0x0089, found);
                if let Some(e) = ifd.get(0x0100) {
                    found.add(src, e.at, e.count.into());
                }
                if let Some(e) = ifd.get(0x2020) {
                    // Either an IFD pointer or a blob that starts with the IFD: the field is its offset both ways.
                    queue.push_back((ctx, ctx.base + u64::from(ctx.u32(e.value)), Kind::OlympusCamera));
                }
            }
            Kind::OlympusCamera => add_pair(src, &ifd, 0x0101, 0x0102, found),
        }
    }

    found.sensor_size = found.sensor_size.or(raw).or(stated);
    if let Some(exif) = embedded_exif {
        // Panasonic keeps its only thumbnail in the preview's own EXIF.
        walk(src, exif, found);
    }
    first
}

fn read_identity<R: Read + Seek>(src: &mut Source<R>, ifd: &Ifd, found: &mut Found) {
    if found.orientation.is_none() {
        found.orientation = ifd.int(0x0112).map(Orientation::from_exif);
    }
    if found.make.is_none() {
        found.make = ifd.string(src, 0x010F);
    }
    if found.model.is_none() {
        found.model = ifd.string(src, 0x0110);
    }
}

fn add_previews<R: Read + Seek>(src: &mut Source<R>, ifd: &Ifd, found: &mut Found) {
    add_pair(src, ifd, 0x0201, 0x0202, found);
    // Canon's CR2 preview has no NewSubFileType at all, so only an explicit "full image" disqualifies a strip.
    let photometric = ifd.int(0x0106);
    let viewable = !matches!(photometric, Some(PHOTOMETRIC_CFA | PHOTOMETRIC_LINEAR_RAW))
        && (ifd.int(0x00FE).is_none() || is_reduced(ifd) || photometric == Some(PHOTOMETRIC_YCBCR));
    if viewable && matches!(ifd.int(0x0103), Some(6 | 7)) {
        add_pair(src, ifd, 0x0111, 0x0117, found);
        add_pair(src, ifd, 0x0144, 0x0145, found);
    }
}

fn add_pair<R: Read + Seek>(src: &mut Source<R>, ifd: &Ifd, offset: u16, len: u16, found: &mut Found) {
    if let (Some(offset), Some(len)) = (ifd.single(offset), ifd.single(len)) {
        found.add(src, ifd.ctx.base + u64::from(offset), len.into());
    }
}

fn is_reduced(ifd: &Ifd) -> bool {
    ifd.int(0x00FE).is_some_and(|v| v & 1 == 1)
}

fn is_sensor_image(ifd: &Ifd) -> bool {
    match ifd.int(0x00FE) {
        Some(v) => v == 0,
        None => matches!(ifd.int(0x0106), Some(PHOTOMETRIC_CFA | PHOTOMETRIC_LINEAR_RAW)),
    }
}

fn larger(a: Option<(u32, u32)>, b: Option<(u32, u32)>) -> Option<(u32, u32)> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if area(b) > area(a) { b } else { a }),
        _ => a.or(b),
    }
}

/// Panasonic states the active area as top, left, bottom and right sensor borders.
fn panasonic_size(ifd: &Ifd) -> Option<(u32, u32)> {
    let height = ifd.int(0x0006)?.checked_sub(ifd.int(0x0004)?)?;
    let width = ifd.int(0x0007)?.checked_sub(ifd.int(0x0005)?)?;
    (width > 0 && height > 0).then_some((width, height))
}

fn maker_note<R: Read + Seek>(src: &mut Source<R>, outer: Ctx, note: Entry) -> Option<(Ctx, u64, Kind)> {
    let start = note.at;
    let h: [u8; 16] = src.array(start)?;
    let order = |a: u8, b: u8| match [a, b] {
        [b'I', b'I'] => true,
        [b'M', b'M'] => false,
        _ => outer.le,
    };
    let own = |le| Ctx { base: start, le, panasonic: false };
    if h.starts_with(b"Nikon\0\x02") {
        let (ctx, ifd) = header(src, start + 10)?;
        Some((ctx, ifd, Kind::Nikon))
    } else if h.starts_with(b"OLYMPUS\0") {
        Some((own(order(h[8], h[9])), start + 12, Kind::Olympus))
    } else if h.starts_with(b"OM SYSTEM\0") {
        Some((own(order(h[12], h[13])), start + 16, Kind::Olympus))
    } else if h.starts_with(b"OLYMP\0") {
        Some((outer, start + 8, Kind::Olympus))
    } else if h.starts_with(b"AOC\0") {
        Some((Ctx { le: order(h[4], h[5]), ..outer }, start + 6, Kind::Pentax))
    } else if h.starts_with(b"PENTAX \0") {
        Some((own(order(h[8], h[9])), start + 10, Kind::Pentax))
    } else {
        None
    }
}
