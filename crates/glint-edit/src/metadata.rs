use image::codecs::png::PngDecoder;
use image::{ImageDecoder, Limits};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

/// Largest EXIF payload a JPEG APP1 segment can hold after its length field and `Exif\0\0`.
pub(crate) const MAX_JPEG_EXIF: usize = 65_533 - EXIF_PREFIX.len();
const MAX_EXIF: usize = 1 << 20;
const MAX_ICC: usize = 16 << 20;
const PNG_DECODER_MEMORY: u64 = 64 << 20;

pub(crate) const EXIF_PREFIX: &[u8] = b"Exif\0\0";
const ICC_PREFIX: &[u8] = b"ICC_PROFILE\0";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(crate) const SHORT: u16 = 3;
const LONG: u16 = 4;
const IFD: u16 = 13;

/// The metadata [`save_with_metadata`](crate::save_with_metadata) carries over, already cleaned up.
/// `exif` is the TIFF-structured block (from `II`/`MM`), without the `Exif\0\0` prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CarriedMetadata {
    pub exif: Option<Vec<u8>>,
    pub icc: Option<Vec<u8>>,
}

/// Read EXIF and ICC from a JPEG, PNG or WebP file, with the EXIF orientation reset and its thumbnail removed.
/// Missing, malformed or unreadable metadata is just absent, as is an ICC profile that is not for RGB pixels.
pub fn read_metadata_for_save(source: &Path) -> CarriedMetadata {
    let raw = File::open(source).ok().and_then(|f| read_raw(&mut BufReader::new(f))).unwrap_or_default();
    CarriedMetadata {
        exif: raw.exif.and_then(|e| clean_exif(e, None)),
        icc: raw.icc.filter(|p| is_rgb_profile(p)),
    }
}

fn read_raw(r: &mut (impl Read + Seek)) -> Option<CarriedMetadata> {
    let mut magic = Vec::new();
    r.by_ref().take(12).read_to_end(&mut magic).ok()?;
    if magic.starts_with(&[0xFF, 0xD8]) {
        r.seek(SeekFrom::Start(2)).ok()?;
        Some(read_jpeg(r))
    } else if magic.starts_with(PNG_SIGNATURE) {
        r.seek(SeekFrom::Start(8)).ok()?;
        Some(CarriedMetadata { exif: read_png_exif(r), icc: read_png_icc(r) })
    } else if magic.starts_with(b"RIFF") && magic.ends_with(b"WEBP") {
        Some(read_webp(r))
    } else {
        None
    }
}

/// The pixels are always written as RGB, so a CMYK or grey profile would describe them wrongly.
fn is_rgb_profile(icc: &[u8]) -> bool {
    icc.len() >= 128 && &icc[16..20] == b"RGB " && &icc[36..40] == b"acsp"
}

fn read_array<const N: usize>(r: &mut impl Read) -> Option<[u8; N]> {
    let mut buf = [0; N];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn read_block(r: &mut impl Read, len: usize) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    r.take(len as u64).read_to_end(&mut data).ok()?;
    (data.len() == len).then_some(data)
}

fn skip(r: &mut impl Seek, len: u64) -> Option<()> {
    r.seek_relative(i64::try_from(len).ok()?).ok()
}

fn strip_exif_prefix(mut exif: Vec<u8>) -> Vec<u8> {
    if exif.starts_with(EXIF_PREFIX) {
        exif.drain(..EXIF_PREFIX.len());
    }
    exif
}

fn read_jpeg(r: &mut (impl Read + Seek)) -> CarriedMetadata {
    let mut exif = None;
    let mut icc_parts = Vec::new();
    while let Some((marker, len)) = next_jpeg_segment(r) {
        let wanted = (marker == 0xE1 && exif.is_none()) || marker == 0xE2;
        if !wanted {
            if skip(r, len as u64).is_none() {
                break;
            }
            continue;
        }
        let Some(data) = read_block(r, len) else { break };
        if marker == 0xE1 && data.starts_with(EXIF_PREFIX) {
            exif = Some(strip_exif_prefix(data));
        } else if marker == 0xE2 && data.starts_with(ICC_PREFIX) && icc_parts.len() <= 255 {
            icc_parts.push(data);
        }
    }
    CarriedMetadata { exif, icc: join_icc(icc_parts) }
}

/// Marker and payload length of the next segment, `None` once the image data starts.
fn next_jpeg_segment(r: &mut impl Read) -> Option<(u8, usize)> {
    if read_array::<1>(r)? != [0xFF] {
        return None;
    }
    let mut marker = 0xFF;
    while marker == 0xFF {
        [marker] = read_array(r)?;
    }
    if matches!(marker, 0x00 | 0x01 | 0xD0..=0xDA) {
        return None;
    }
    let len = u16::from_be_bytes(read_array(r)?) as usize;
    Some((marker, len.checked_sub(2)?))
}

/// Segments are numbered from 1 and may come in any order; an incomplete set is useless.
fn join_icc(mut parts: Vec<Vec<u8>>) -> Option<Vec<u8>> {
    let header = ICC_PREFIX.len() + 2;
    parts.retain(|p| p.len() >= header);
    parts.sort_by_key(|p| p[header - 2]);
    let complete = parts.iter().zip(1..).all(|(p, n)| p[header - 2] as usize == n && p[header - 1] as usize == parts.len());
    let total: usize = parts.iter().map(|p| p.len() - header).sum();
    (complete && total > 0 && total <= MAX_ICC).then(|| parts.iter().flat_map(|p| &p[header..]).copied().collect())
}

fn read_png_exif(r: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    loop {
        let len = u32::from_be_bytes(read_array(r)?);
        match &read_array::<4>(r)? {
            b"eXIf" if len as usize <= MAX_EXIF => return read_block(r, len as usize).map(strip_exif_prefix),
            b"IEND" => return None,
            _ => skip(r, len as u64 + 4)?,
        }
    }
}

fn read_png_icc(r: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    r.rewind().ok()?;
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(PNG_DECODER_MEMORY);
    let mut decoder = PngDecoder::with_limits(BufReader::new(r), limits).ok()?;
    decoder.icc_profile().ok()?.filter(|p| p.len() <= MAX_ICC)
}

fn read_webp(r: &mut (impl Read + Seek)) -> CarriedMetadata {
    let mut found = CarriedMetadata::default();
    while let Some((id, len)) = read_array::<4>(r).zip(read_array(r).map(u32::from_le_bytes)) {
        let (slot, max) = match &id {
            b"EXIF" => (&mut found.exif, MAX_EXIF),
            b"ICCP" => (&mut found.icc, MAX_ICC),
            _ => {
                if skip(r, len as u64 + (len & 1) as u64).is_none() {
                    break;
                }
                continue;
            }
        };
        if slot.is_none() && len as usize <= max {
            *slot = read_block(r, len as usize);
            if slot.is_none() || skip(r, (len & 1) as u64).is_none() {
                break;
            }
        } else if skip(r, len as u64 + (len & 1) as u64).is_none() {
            break;
        }
    }
    found.exif = found.exif.map(strip_exif_prefix);
    found
}

/// Make an EXIF block fit upright, possibly cropped pixels: orientation 1, no thumbnail, and pixel dimensions
/// set to `size` where present. All other bytes stay put, so maker notes with absolute offsets keep working.
/// `None` if the structure is damaged.
pub(crate) fn clean_exif(data: Vec<u8>, size: Option<(u32, u32)>) -> Option<Vec<u8>> {
    clean_exif_for(data, size, false)
}

/// [`clean_exif`] that, with `srgb`, also corrects a colour space tag or an Adobe RGB interoperability index.
pub(crate) fn clean_exif_for(data: Vec<u8>, size: Option<(u32, u32)>, srgb: bool) -> Option<Vec<u8>> {
    let mut tiff = Tiff::new(data)?;
    let mut values = vec![0..8];

    let ifd0_at = tiff.u32(4)? as usize;
    let ifd0 = tiff.entries(ifd0_at, &mut values)?;
    let next_at = ifd0_at + 2 + ifd0.len() * 12;
    let ifd1_at = tiff.u32(next_at)? as usize;
    let mut tables = vec![ifd0_at..next_at + 4];

    let exif = tiff.sub_ifd(&ifd0, 0x8769, &mut tables, &mut values)?;
    tiff.sub_ifd(&ifd0, 0x8825, &mut tables, &mut values)?;
    let interop = tiff.sub_ifd(&exif, 0xA005, &mut tables, &mut values)?;
    let shared = |i: usize| tables.iter().enumerate().any(|(j, t)| i != j && overlaps(&tables[i], t));
    if (0..tables.len()).any(|i| shared(i) || values.iter().any(|v| overlaps(&tables[i], v))) {
        return None;
    }

    for e in ifd0.iter().filter(|e| e.tag == 0x0112) {
        tiff.set(e, 1);
    }
    if let Some((width, height)) = size {
        for e in &exif {
            match e.tag {
                0xA002 => tiff.set(e, width),
                0xA003 => tiff.set(e, height),
                _ => {}
            }
        }
    }
    if srgb {
        for e in exif.iter().filter(|e| e.tag == 0xA001) {
            tiff.set(e, 1);
        }
        for e in interop.iter().filter(|e| e.tag == 1) {
            if tiff.array(e.at + 8) == Some(*b"R03\0") {
                tiff.put(e.at + 8, b"R98\0");
            }
        }
    }
    if ifd1_at != 0 {
        tiff.put(next_at, &[0; 4]);
        tables.extend(values);
        tiff.erase_thumbnail(ifd1_at, &tables);
    }
    Some(tiff.data)
}

pub(crate) fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

pub(crate) struct Entry {
    pub at: usize,
    pub tag: u16,
    pub kind: u16,
    pub count: u32,
}

pub(crate) struct Tiff {
    pub data: Vec<u8>,
    little: bool,
}

impl Tiff {
    /// `None` without a valid byte order mark.
    pub fn new(data: Vec<u8>) -> Option<Self> {
        let little = match data.get(..4)? {
            b"II*\0" => true,
            b"MM\0*" => false,
            _ => return None,
        };
        Some(Self { data, little })
    }

    pub fn short_bytes(&self, v: u16) -> [u8; 2] {
        if self.little { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    pub fn long_bytes(&self, v: u32) -> [u8; 4] {
        if self.little { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    fn array<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        self.data.get(at..at.checked_add(N)?)?.try_into().ok()
    }

    pub fn u16(&self, at: usize) -> Option<u16> {
        self.array(at).map(|b| if self.little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    pub fn u32(&self, at: usize) -> Option<u32> {
        self.array(at).map(|b| if self.little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    pub fn put(&mut self, at: usize, bytes: &[u8]) {
        if let Some(slot) = self.data.get_mut(at..at + bytes.len()) {
            slot.copy_from_slice(bytes);
        }
    }

    /// Entries of the directory at `at`; the ranges of values stored outside it are added to `values`.
    /// `None` if the directory or any value reaches past the end.
    pub fn entries(&self, at: usize, values: &mut Vec<Range<usize>>) -> Option<Vec<Entry>> {
        let count = self.u16(at)? as usize;
        let first = at + 2;
        if first + count * 12 > self.data.len() {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        for at in (first..first + count * 12).step_by(12) {
            let e = Entry { at, tag: self.u16(at)?, kind: self.u16(at + 2)?, count: self.u32(at + 4)? };
            let unit: u64 = match e.kind {
                1 | 2 | 6 | 7 => 1,
                SHORT | 8 => 2,
                LONG | 9 | 11 | IFD => 4,
                5 | 10 | 12 => 8,
                _ => 0,
            };
            let len = unit * e.count as u64;
            if len > 4 {
                let start = self.u32(at + 8)? as u64;
                if start + len > self.data.len() as u64 {
                    return None;
                }
                values.push(start as usize..(start + len) as usize);
            }
            entries.push(e);
        }
        Some(entries)
    }

    /// Entries of the directory `tag` points to: empty if there is no such tag, `None` if it is damaged.
    fn sub_ifd(
        &self,
        parent: &[Entry],
        tag: u16,
        tables: &mut Vec<Range<usize>>,
        values: &mut Vec<Range<usize>>,
    ) -> Option<Vec<Entry>> {
        let mut pointers = parent.iter().filter(|e| e.tag == tag);
        let Some(pointer) = pointers.next() else { return Some(Vec::new()) };
        if pointers.next().is_some() || !matches!(pointer.kind, LONG | IFD) || pointer.count != 1 {
            return None;
        }
        let at = self.u32(pointer.at + 8)? as usize;
        let entries = self.entries(at, values)?;
        tables.push(at..at + 2 + entries.len() * 12);
        Some(entries)
    }

    /// Overwrite an entry with a single number, as SHORT if it was one and `value` fits, else as LONG.
    fn set(&mut self, e: &Entry, value: u32) {
        let short = u16::try_from(value).ok().filter(|_| e.kind == SHORT);
        self.put(e.at + 2, &self.short_bytes(if short.is_some() { SHORT } else { LONG }));
        self.put(e.at + 4, &self.long_bytes(1));
        self.put(e.at + 8, &[0; 4]);
        match short {
            Some(v) => self.put(e.at + 8, &self.short_bytes(v)),
            None => self.put(e.at + 8, &self.long_bytes(value)),
        }
    }

    /// Wipe the pixels of the unlinked thumbnail, so a crop does not keep hidden what it cut away.
    fn erase_thumbnail(&mut self, ifd1_at: usize, in_use: &[Range<usize>]) {
        let Some(entries) = self.entries(ifd1_at, &mut Vec::new()) else { return };
        let number = |tag| {
            let e = entries.iter().find(|e| e.tag == tag && e.count == 1)?;
            match e.kind {
                SHORT => self.u16(e.at + 8).map(usize::from),
                LONG => self.u32(e.at + 8).map(|v| v as usize),
                _ => None,
            }
        };
        let jpeg = number(0x0201).zip(number(0x0202));
        let Some((start, len)) = jpeg.or_else(|| number(0x0111).zip(number(0x0117))) else { return };
        let end = start.saturating_add(len).min(self.data.len());
        if start >= end || in_use.iter().any(|r| overlaps(r, &(start..end))) {
            return;
        }
        if end == self.data.len() {
            self.data.truncate(start);
        } else {
            self.data[start..end].fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::tests::{decode, gradient, TempDir};
    use crate::{encode, save, save_with_metadata, save_with_options, SaveFormat};
    use glint_core::ImageData;
    use image::codecs::jpeg::JpegDecoder;
    use image::codecs::tiff::TiffDecoder;
    use image::codecs::webp::WebPDecoder;
    use std::fs;
    use std::io::Cursor;

    const JPEG: SaveFormat = SaveFormat::Jpeg { quality: 90 };
    const IFD1_AT: usize = 208;
    const THUMB_AT: usize = 250;

    struct Block {
        little: bool,
        orientation: u16,
        dim_kind: u16,
        size: (u32, u32),
        thumbnail: bool,
    }

    impl Block {
        fn camera(little: bool) -> Self {
            Self { little, orientation: 6, dim_kind: LONG, size: (4000, 3000), thumbnail: true }
        }

        fn saved(little: bool, dim_kind: u16, size: (u32, u32)) -> Self {
            Self { little, orientation: 1, dim_kind, size, thumbnail: false }
        }

        /// IFD0 at 8, Exif at 72, GPS at 154, IFD1 at 208, thumbnail JPEG at 250.
        fn build(&self) -> Vec<u8> {
            let mut b = Vec::new();
            let short = |v: u16| if self.little { v.to_le_bytes() } else { v.to_be_bytes() };
            let long = |v: u32| if self.little { v.to_le_bytes() } else { v.to_be_bytes() };
            let entry = |b: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: u32| {
                b.extend(short(tag));
                b.extend(short(kind));
                b.extend(long(count));
                if kind == SHORT {
                    b.extend(short(value as u16));
                    b.extend([0, 0]);
                } else {
                    b.extend(long(value));
                }
            };
            b.extend(if self.little { b"II" } else { b"MM" });
            b.extend(short(42));
            b.extend(long(8));

            b.extend(short(4));
            entry(&mut b, 0x010F, 2, 10, 62);
            entry(&mut b, 0x0112, SHORT, 1, self.orientation as u32);
            entry(&mut b, 0x8769, LONG, 1, 72);
            entry(&mut b, 0x8825, LONG, 1, 154);
            b.extend(long(if self.thumbnail { IFD1_AT as u32 } else { 0 }));
            b.extend(b"Glint Cam\0");

            b.extend(short(4));
            entry(&mut b, 0x9003, 2, 20, 126);
            entry(&mut b, 0x927C, 7, 8, 146);
            entry(&mut b, 0xA002, self.dim_kind, 1, self.size.0);
            entry(&mut b, 0xA003, self.dim_kind, 1, self.size.1);
            b.extend(long(0));
            b.extend(b"2026:12:24 18:30:05\0");
            b.extend(b"\xFFmaker\0\x01");

            b.extend(short(2));
            b.extend(short(1));
            b.extend(short(2));
            b.extend(long(2));
            b.extend(b"N\0\0\0");
            entry(&mut b, 0x0002, 5, 3, 184);
            b.extend(long(0));
            for v in [47, 1, 36, 1, 3605, 100] {
                b.extend(long(v));
            }

            let thumb = encode(&ImageData::filled(8, 8, [255, 0, 0, 255]), JPEG).unwrap();
            assert_eq!(b.len(), IFD1_AT);
            b.extend(short(3));
            entry(&mut b, 0x0103, SHORT, 1, 6);
            entry(&mut b, 0x0201, LONG, 1, THUMB_AT as u32);
            entry(&mut b, 0x0202, LONG, 1, thumb.len() as u32);
            b.extend(long(0));
            assert_eq!(b.len(), THUMB_AT);
            if self.thumbnail {
                b.extend(thumb);
            }
            b
        }
    }

    fn icc_profile(len: usize) -> Vec<u8> {
        let mut icc: Vec<u8> = (0..len as u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        icc[..4].copy_from_slice(&(len as u32).to_be_bytes());
        icc[16..20].copy_from_slice(b"RGB ");
        icc[36..40].copy_from_slice(b"acsp");
        icc
    }

    /// ICC segments are written last to first, which readers must cope with.
    fn camera_jpeg(exif: Option<&[u8]>, icc: Option<&[u8]>) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        let mut segment = |marker: u8, parts: &[&[u8]]| {
            let len = 2 + parts.iter().map(|p| p.len()).sum::<usize>();
            out.extend([0xFF, marker]);
            out.extend(u16::try_from(len).unwrap().to_be_bytes());
            parts.iter().for_each(|p| out.extend(*p));
        };
        if let Some(exif) = exif {
            segment(0xE1, &[EXIF_PREFIX, exif]);
        }
        if let Some(icc) = icc {
            let chunks: Vec<_> = icc.chunks(65_519).collect();
            for (i, chunk) in chunks.iter().enumerate().rev() {
                segment(0xE2, &[ICC_PREFIX, &[i as u8 + 1, chunks.len() as u8], chunk]);
            }
        }
        out.extend(&encode(&ImageData::filled(40, 30, [10, 200, 30, 255]), JPEG).unwrap()[2..]);
        out
    }

    fn embedded(bytes: &[u8]) -> CarriedMetadata {
        fn both(mut d: impl ImageDecoder) -> CarriedMetadata {
            CarriedMetadata { exif: d.exif_metadata().unwrap(), icc: d.icc_profile().unwrap() }
        }
        let r = Cursor::new(bytes);
        match image::guess_format(bytes).unwrap() {
            image::ImageFormat::Jpeg => both(JpegDecoder::new(r).unwrap()),
            image::ImageFormat::Png => both(PngDecoder::new(r).unwrap()),
            image::ImageFormat::WebP => both(WebPDecoder::new(r).unwrap()),
            image::ImageFormat::Tiff => both(TiffDecoder::new(r).unwrap()),
            other => panic!("{other:?}"),
        }
    }

    fn assert_camera_fields(exif: &[u8], size: (u32, u32)) {
        use exif::{In, Tag, Value};
        let parsed = exif::Reader::new().read_raw(exif.to_vec()).unwrap();
        let text = |tag| match &parsed.get_field(tag, In::PRIMARY).unwrap().value {
            Value::Ascii(v) => String::from_utf8(v[0].clone()).unwrap(),
            other => panic!("{other:?}"),
        };
        let number = |tag| parsed.get_field(tag, In::PRIMARY).unwrap().value.get_uint(0).unwrap();
        assert_eq!(text(Tag::Make), "Glint Cam");
        assert_eq!(text(Tag::DateTimeOriginal), "2026:12:24 18:30:05");
        assert_eq!(text(Tag::GPSLatitudeRef), "N");
        let Value::Rational(lat) = &parsed.get_field(Tag::GPSLatitude, In::PRIMARY).unwrap().value else { panic!() };
        assert_eq!(lat.iter().map(|r| (r.num, r.denom)).collect::<Vec<_>>(), [(47, 1), (36, 1), (3605, 100)]);
        assert_eq!(number(Tag::Orientation), 1);
        assert_eq!((number(Tag::PixelXDimension), number(Tag::PixelYDimension)), size);
        assert!(parsed.fields().all(|f| f.ifd_num == In::PRIMARY));
    }

    #[test]
    fn camera_metadata_survives_every_save() {
        let icc = icc_profile(150_000);
        let img = gradient(|_| 255);
        for little in [true, false] {
            let dir = TempDir::new(if little { "meta-le" } else { "meta-be" });
            let source = dir.0.join("photo.jpg");
            fs::write(&source, camera_jpeg(Some(&Block::camera(little).build()), Some(&icc))).unwrap();
            let expected = Block::saved(little, LONG, img.size()).build();

            for (name, format) in [("a.jpg", JPEG), ("b.png", SaveFormat::Png), ("c.webp", SaveFormat::WebP), ("photo.jpg", JPEG)] {
                let target = dir.0.join(name);
                save_with_metadata(&img, &target, format, Some(&source)).unwrap();
                let bytes = fs::read(&target).unwrap();
                let found = embedded(&bytes);
                let exif = found.exif.unwrap();
                assert_camera_fields(&exif, img.size());
                assert_eq!(exif, expected, "{name}");
                assert!(found.icc.as_ref() == Some(&icc), "{name}");
                assert_eq!(decode(&bytes), decode(&encode(&img, format).unwrap()), "{name}");
                let again = read_metadata_for_save(&target);
                assert!(again == CarriedMetadata { exif: Some(exif), icc: found.icc }, "{name}");
            }
            assert_eq!(dir.names().len(), 4);
        }
    }

    #[test]
    fn jpeg_segments_come_right_after_jfif() {
        let dir = TempDir::new("order");
        let path = dir.0.join("p.jpg");
        fs::write(&path, camera_jpeg(Some(&Block::camera(true).build()), Some(&icc_profile(150_000)))).unwrap();
        save_with_metadata(&gradient(|_| 255), &path, JPEG, Some(&path)).unwrap();
        let bytes = fs::read(&path).unwrap();
        let mut r = Cursor::new(&bytes[2..]);
        let mut segments = Vec::new();
        while let Some((marker, len)) = next_jpeg_segment(&mut r) {
            segments.push((marker, len));
            skip(&mut r, len as u64).unwrap();
        }
        let markers: Vec<_> = segments.iter().map(|s| s.0).collect();
        assert_eq!(markers[..5], [0xE0, 0xE1, 0xE2, 0xE2, 0xE2]);
        assert_eq!(segments[2].1, 65_533);
    }

    #[test]
    fn tiff_carries_icc_only_and_bmp_qoi_nothing() {
        let dir = TempDir::new("others");
        let source = dir.0.join("photo.jpg");
        let icc = icc_profile(3000);
        fs::write(&source, camera_jpeg(Some(&Block::camera(true).build()), Some(&icc))).unwrap();
        let img = gradient(|_| 255);
        let tif = dir.0.join("a.tif");
        save_with_metadata(&img, &tif, SaveFormat::Tiff, Some(&source)).unwrap();
        let bytes = fs::read(&tif).unwrap();
        assert_eq!(embedded(&bytes).icc, Some(icc));
        assert_eq!(decode(&bytes), img);
        for (name, format) in [("a.bmp", SaveFormat::Bmp), ("a.qoi", SaveFormat::Qoi)] {
            save_with_metadata(&img, &dir.0.join(name), format, Some(&source)).unwrap();
            assert_eq!(fs::read(dir.0.join(name)).unwrap(), encode(&img, format).unwrap());
        }
    }

    /// Exif IFD holding ColorSpace (uncalibrated) and an interoperability IFD with index R03 (Adobe RGB).
    fn adobe_rgb_exif(little: bool) -> Vec<u8> {
        let mut t = Tiff { data: if little { b"II*\0".to_vec() } else { b"MM\0*".to_vec() }, little };
        let short = |t: &mut Tiff, v| t.data.extend(t.short_bytes(v));
        let long = |t: &mut Tiff, v| t.data.extend(t.long_bytes(v));
        let pointer = |t: &mut Tiff, tag, to| {
            short(t, tag);
            short(t, LONG);
            long(t, 1);
            long(t, to);
        };
        long(&mut t, 8);
        short(&mut t, 1);
        pointer(&mut t, 0x8769, 26);
        long(&mut t, 0);
        short(&mut t, 2);
        short(&mut t, 0xA001);
        short(&mut t, SHORT);
        long(&mut t, 1);
        short(&mut t, 0xFFFF);
        short(&mut t, 0);
        pointer(&mut t, 0xA005, 56);
        long(&mut t, 0);
        short(&mut t, 1);
        short(&mut t, 1);
        short(&mut t, 2);
        long(&mut t, 4);
        t.data.extend(b"R03\0");
        long(&mut t, 0);
        t.data
    }

    #[test]
    fn profile_is_dropped_only_on_request() {
        use exif::{In, Tag};
        let dir = TempDir::new("profile");
        let img = gradient(|_| 255);
        let icc = icc_profile(3000);
        for little in [true, false] {
            let exif = adobe_rgb_exif(little);
            let (jpeg, png) = (dir.0.join("s.jpg"), dir.0.join("s.png"));
            fs::write(&jpeg, camera_jpeg(Some(&exif), Some(&icc))).unwrap();
            let carried = CarriedMetadata { exif: Some(exif.clone()), icc: Some(icc.clone()) };
            fs::write(&png, crate::save::encode_with(&img, SaveFormat::Png, carried).unwrap()).unwrap();
            for source in [&jpeg, &png] {
                for format in [JPEG, SaveFormat::Png, SaveFormat::WebP] {
                    let out = dir.0.join("out");
                    save_with_options(&img, &out, format, Some(source), true).unwrap();
                    let kept = embedded(&fs::read(&out).unwrap());
                    assert_eq!((kept.exif.as_ref(), kept.icc.as_ref()), (Some(&exif), Some(&icc)));

                    save_with_options(&img, &out, format, Some(source), false).unwrap();
                    let bytes = fs::read(&out).unwrap();
                    let dropped = embedded(&bytes);
                    assert_eq!(dropped.icc, None);
                    assert_eq!(decode(&bytes), decode(&encode(&img, format).unwrap()));
                    let parsed = exif::Reader::new().read_raw(dropped.exif.unwrap()).unwrap();
                    let field = |tag| &parsed.get_field(tag, In::PRIMARY).unwrap().value;
                    assert_eq!(field(Tag::ColorSpace).get_uint(0), Some(1));
                    assert_eq!(field(Tag::InteroperabilityIndex).display_as(Tag::InteroperabilityIndex).to_string(), "\"R98\"");
                }
            }
        }
    }

    #[test]
    fn dropping_the_profile_keeps_camera_fields() {
        let dir = TempDir::new("profile-camera");
        let path = dir.0.join("p.jpg");
        fs::write(&path, camera_jpeg(Some(&Block::camera(true).build()), Some(&icc_profile(3000)))).unwrap();
        let img = gradient(|_| 255);
        save_with_options(&img, &path, JPEG, Some(&path), false).unwrap();
        let found = embedded(&fs::read(&path).unwrap());
        assert_eq!(found.icc, None);
        assert_camera_fields(&found.exif.unwrap(), img.size());
    }

    #[test]
    fn translucent_pixels_survive_with_metadata() {
        let dir = TempDir::new("alpha");
        let source = dir.0.join("photo.jpg");
        fs::write(&source, camera_jpeg(Some(&Block::camera(true).build()), Some(&icc_profile(3001)))).unwrap();
        let img = gradient(|x| (x * 15) as u8);
        for (name, format) in [("a.png", SaveFormat::Png), ("a.webp", SaveFormat::WebP)] {
            let path = dir.0.join(name);
            save_with_metadata(&img, &path, format, Some(&source)).unwrap();
            assert_eq!(decode(&fs::read(&path).unwrap()), img, "{name}");
        }
    }

    #[test]
    fn nothing_to_carry_is_a_plain_save() {
        let dir = TempDir::new("plain");
        let img = gradient(|x| (x * 15) as u8);
        let bare = dir.0.join("bare.jpg");
        fs::write(&bare, camera_jpeg(None, None)).unwrap();
        let mut lying = Block::camera(true).build();
        lying[8 + 2 + 8..][..4].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        let broken = dir.0.join("broken.jpg");
        fs::write(&broken, camera_jpeg(Some(&lying), None)).unwrap();
        let cut = dir.0.join("cut.jpg");
        fs::write(&cut, camera_jpeg(Some(&Block::camera(false).build()[..40]), None)).unwrap();
        let text = dir.0.join("text.jpg");
        fs::write(&text, b"hello").unwrap();
        let missing = dir.0.join("missing.jpg");

        let sources = [None, Some(&bare), Some(&broken), Some(&cut), Some(&text), Some(&missing), Some(&dir.0)];
        for format in [JPEG, SaveFormat::Png, SaveFormat::WebP, SaveFormat::Tiff] {
            let (plain, out) = (dir.0.join("plain"), dir.0.join("out"));
            save(&img, &plain, format).unwrap();
            for source in sources {
                save_with_metadata(&img, &out, format, source.map(|p| p.as_path())).unwrap();
                assert!(fs::read(&out).unwrap() == fs::read(&plain).unwrap(), "{format:?} {source:?}");
            }
        }
    }

    #[test]
    fn failed_save_keeps_the_original() {
        let dir = TempDir::new("keep");
        let path = dir.0.join("photo.jpg");
        let original = camera_jpeg(Some(&Block::camera(true).build()), None);
        fs::write(&path, &original).unwrap();
        assert!(save_with_metadata(&ImageData::new(65_536, 1), &path, JPEG, Some(&path)).is_err());
        assert!(fs::read(&path).unwrap() == original);

        let taken = dir.0.join("taken.jpg");
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("keep"), b"x").unwrap();
        assert!(save_with_metadata(&gradient(|_| 255), &taken, JPEG, Some(&path)).is_err());
        let mut names = dir.names();
        names.sort();
        assert_eq!(names, ["photo.jpg", "taken.jpg"]);
    }

    #[test]
    fn dimensions_keep_short_until_they_outgrow_it() {
        for little in [true, false] {
            let block = Block { dim_kind: SHORT, ..Block::camera(little) }.build();
            let small = clean_exif(block.clone(), Some((640, 65_535))).unwrap();
            assert_eq!(small, Block::saved(little, SHORT, (640, 65_535)).build());
            let big = clean_exif(block, Some((70_000, 65_536))).unwrap();
            assert_eq!(big, Block::saved(little, LONG, (70_000, 65_536)).build());
        }
    }

    #[test]
    fn thumbnail_before_other_data_is_blanked_in_place() {
        let mut block = Block::camera(true).build();
        let end = block.len();
        block.extend(b"tail");
        let clean = clean_exif(block, None).unwrap();
        assert!(clean[THUMB_AT..end].iter().all(|&b| b == 0));
        assert_eq!(&clean[end..], b"tail");
    }

    #[test]
    fn damaged_exif_is_dropped_without_panicking() {
        for little in [true, false] {
            let block = Block::camera(little).build();
            for len in 0..block.len() {
                assert_eq!(clean_exif(block[..len].to_vec(), Some((5, 5))).is_some(), len >= IFD1_AT, "{len}");
            }
            for at in 0..THUMB_AT {
                for value in [0, 1, 0x7F, 0xFF] {
                    let mut bad = block.clone();
                    bad[at] = value;
                    if let Some(clean) = clean_exif(bad, Some((5, 5))) {
                        assert!(clean_exif(clean.clone(), Some((5, 5))) == Some(clean), "{at} {value}");
                    }
                }
            }
        }
        let mut overlapping = Block::camera(true).build();
        overlapping[8 + 2 + 24 + 8] = 12;
        assert_eq!(clean_exif(overlapping, None), None);
    }

    #[test]
    fn unusable_icc_is_dropped() {
        let dir = TempDir::new("icc");
        let path = dir.0.join("p.jpg");
        let icc_of = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            read_metadata_for_save(&path).icc
        };
        let icc = icc_profile(70_000);
        let good = camera_jpeg(None, Some(&icc));
        assert!(icc_of(&good) == Some(icc.clone()));
        let mut gap = good.clone();
        gap[2 + 4 + ICC_PREFIX.len()] = 3;
        assert_eq!(icc_of(&gap), None);
        assert_eq!(icc_of(&good[..5000]), None);
        let mut cmyk = icc;
        cmyk[16..20].copy_from_slice(b"CMYK");
        assert_eq!(icc_of(&camera_jpeg(None, Some(&cmyk))), None);
    }

    #[test]
    fn png_exif_after_the_pixels_is_found() {
        let exif = Block::camera(false).build();
        let mut png = encode(&gradient(|_| 255), SaveFormat::Png).unwrap();
        let end = png.split_off(png.len() - 12);
        png.extend((exif.len() as u32).to_be_bytes());
        png.extend(b"eXIf");
        png.extend(&exif);
        png.extend([0; 4]);
        png.extend(end);
        assert_eq!(read_raw(&mut Cursor::new(png)).unwrap().exif, Some(exif));
    }

    #[test]
    fn oversized_exif_is_left_out_of_jpeg_only() {
        let dir = TempDir::new("big");
        let mut exif = Block::saved(true, LONG, (17, 9)).build();
        exif.resize(MAX_JPEG_EXIF + 1, 7);
        let source = dir.0.join("s.webp");
        let img = gradient(|_| 255);
        let carried = CarriedMetadata { exif: Some(exif.clone()), icc: None };
        fs::write(&source, crate::save::encode_with(&img, SaveFormat::WebP, carried).unwrap()).unwrap();
        for (name, format, expected) in [("a.jpg", JPEG, None), ("a.png", SaveFormat::Png, Some(exif))] {
            let path = dir.0.join(name);
            save_with_metadata(&img, &path, format, Some(&source)).unwrap();
            assert!(embedded(&fs::read(&path).unwrap()).exif == expected, "{name}");
        }
    }
}
