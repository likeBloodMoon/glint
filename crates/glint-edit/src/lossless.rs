use crate::metadata::{overlaps, Tiff, EXIF_PREFIX, MAX_JPEG_EXIF, SHORT};
use crate::save::write_atomic;
use glint_core::{Orientation, Result};
use std::fs::File;
use std::io::Read;
use std::ops::Range;
use std::path::Path;

const ORIENTATION: u16 = 0x0112;

/// Rotate/flip a JPEG file without touching its compressed image data, by rewriting its EXIF orientation.
/// `change` is applied on top of the orientation already stored. `Ok(false)` leaves the file untouched and
/// means it cannot be done this way: not a JPEG, damaged or truncated, or EXIF that is unsafe to rewrite.
pub fn rotate_jpeg_lossless(path: &Path, change: Orientation) -> Result<bool> {
    let mut file = File::open(path)?;
    let mut jpeg = Vec::new();
    file.by_ref().take(2).read_to_end(&mut jpeg)?;
    if jpeg != [0xFF, 0xD8] {
        return Ok(false);
    }
    file.read_to_end(&mut jpeg)?;
    drop(file);
    let Some(turned) = rotate_jpeg_bytes(&jpeg, change) else { return Ok(false) };
    if turned != jpeg {
        write_atomic(path, &turned)?;
    }
    Ok(true)
}

/// [`rotate_jpeg_lossless`] on bytes: the new file, or `None` when it cannot be done.
pub fn rotate_jpeg_bytes(jpeg: &[u8], change: Orientation) -> Option<Vec<u8>> {
    let layout = scan(jpeg)?;
    if change == Orientation::Normal {
        return Some(jpeg.to_vec());
    }
    let (tiff, replaced) = match layout.exif {
        Some(segment) => {
            let old = jpeg.get(segment.start + 4 + EXIF_PREFIX.len()..segment.end)?;
            (turn_exif(old.to_vec(), change)?, segment)
        }
        None => (minimal_exif(change), layout.insert_at..layout.insert_at),
    };
    if tiff.len() > MAX_JPEG_EXIF {
        return None;
    }
    let len = u16::try_from(2 + EXIF_PREFIX.len() + tiff.len()).ok()?;
    let mut out = Vec::with_capacity(jpeg.len() + 64);
    out.extend_from_slice(&jpeg[..replaced.start]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(EXIF_PREFIX);
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&jpeg[replaced.end..]);
    Some(out)
}

/// The orientation that results from applying `second` after `first`.
pub fn compose_orientation(first: Orientation, second: Orientation) -> Orientation {
    let ((mirror1, turns1), (mirror2, turns2)) = (mirror_then_turns(first), mirror_then_turns(second));
    // Mirroring after a turn equals turning the other way after mirroring.
    let turns = if mirror2 { turns2 + 4 - turns1 } else { turns2 + turns1 } % 4;
    match (mirror1 != mirror2, turns) {
        (false, 0) => Orientation::Normal,
        (false, 1) => Orientation::Rotate90,
        (false, 2) => Orientation::Rotate180,
        (false, _) => Orientation::Rotate270,
        (true, 0) => Orientation::FlipH,
        (true, 1) => Orientation::Transverse,
        (true, 2) => Orientation::FlipV,
        (true, _) => Orientation::Transpose,
    }
}

/// An orientation as an optional left-right mirror followed by clockwise quarter turns.
fn mirror_then_turns(o: Orientation) -> (bool, u8) {
    match o {
        Orientation::Normal => (false, 0),
        Orientation::Rotate90 => (false, 1),
        Orientation::Rotate180 => (false, 2),
        Orientation::Rotate270 => (false, 3),
        Orientation::FlipH => (true, 0),
        Orientation::Transverse => (true, 1),
        Orientation::FlipV => (true, 2),
        Orientation::Transpose => (true, 3),
    }
}

fn exif_value(o: Orientation) -> u16 {
    match o {
        Orientation::Normal => 1,
        Orientation::FlipH => 2,
        Orientation::Rotate180 => 3,
        Orientation::FlipV => 4,
        Orientation::Transpose => 5,
        Orientation::Rotate90 => 6,
        Orientation::Transverse => 7,
        Orientation::Rotate270 => 8,
    }
}

struct Layout {
    /// The EXIF segment from its marker (the last `FF` before `E1`) to its end.
    exif: Option<Range<usize>>,
    /// After SOI and any JFIF segments.
    insert_at: usize,
}

/// Walk every segment up to the end-of-image marker. `None` unless the file is complete and well formed.
fn scan(jpeg: &[u8]) -> Option<Layout> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut layout = Layout { exif: None, insert_at: 2 };
    let (mut frame, mut scanned) = (false, false);
    let mut at = 2;
    loop {
        let start = at;
        if *jpeg.get(at)? != 0xFF {
            return None;
        }
        while *jpeg.get(at + 1)? == 0xFF {
            at += 1;
        }
        let marker = jpeg[at + 1];
        match marker {
            0xD9 => return (frame && scanned).then_some(layout),
            0x00 | 0x01 | 0xD0..=0xD8 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
        let mut end = at + 2 + len;
        let payload = jpeg.get(at + 4..end)?;
        match marker {
            0xE0 if start == layout.insert_at && (payload.starts_with(b"JFIF\0") || payload.starts_with(b"JFXX\0")) => {
                layout.insert_at = end;
            }
            0xE1 if payload.starts_with(b"Exif") => {
                if !payload.starts_with(EXIF_PREFIX) || layout.exif.is_some() || scanned {
                    return None;
                }
                layout.exif = Some(at..end);
            }
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => frame = true,
            0xDA => {
                if !frame {
                    return None;
                }
                scanned = true;
                end += jpeg[end..].windows(2).position(|w| w[0] == 0xFF && !matches!(w[1], 0x00 | 0xD0..=0xD7 | 0xFF))?;
            }
            _ => {}
        }
        at = end;
    }
}

/// Compose `change` onto the orientation in a TIFF block. An existing tag is patched in place; without one,
/// IFD0 is copied to the end of the block with the tag added, so nothing else moves.
fn turn_exif(data: Vec<u8>, change: Orientation) -> Option<Vec<u8>> {
    let mut tiff = Tiff::new(data)?;
    let ifd0_at = tiff.u32(4)? as usize;
    let mut values = vec![0..8];
    let entries = tiff.entries(ifd0_at, &mut values)?;
    let first = ifd0_at + 2;
    let next_at = first + entries.len() * 12;
    let next = tiff.u32(next_at)?;
    if values.iter().any(|v| overlaps(v, &(ifd0_at..next_at + 4))) {
        return None;
    }

    let mut tags = entries.iter().filter(|e| e.tag == ORIENTATION);
    if let Some(e) = tags.next() {
        if tags.next().is_some() || e.kind != SHORT || e.count != 1 {
            return None;
        }
        let stored = Orientation::from_exif(tiff.u16(e.at + 8)?.into());
        let value = tiff.short_bytes(exif_value(compose_orientation(stored, change)));
        tiff.put(e.at + 8, &value);
        return Some(tiff.data);
    }

    let split = entries.iter().find(|e| e.tag > ORIENTATION).map_or(next_at, |e| e.at);
    let mut ifd = Vec::with_capacity(next_at + 18 - ifd0_at);
    ifd.extend_from_slice(&tiff.short_bytes(u16::try_from(entries.len() + 1).ok()?));
    ifd.extend_from_slice(tiff.data.get(first..split)?);
    ifd.extend_from_slice(&tiff.short_bytes(ORIENTATION));
    ifd.extend_from_slice(&tiff.short_bytes(SHORT));
    ifd.extend_from_slice(&tiff.long_bytes(1));
    ifd.extend_from_slice(&tiff.short_bytes(exif_value(change)));
    ifd.extend_from_slice(&[0; 2]);
    ifd.extend_from_slice(tiff.data.get(split..next_at)?);
    ifd.extend_from_slice(&tiff.long_bytes(next));
    if tiff.data.len() % 2 == 1 {
        tiff.data.push(0);
    }
    let moved_to = tiff.long_bytes(u32::try_from(tiff.data.len()).ok()?);
    tiff.put(4, &moved_to);
    tiff.data.extend_from_slice(&ifd);
    Some(tiff.data)
}

fn minimal_exif(o: Orientation) -> Vec<u8> {
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    tiff.extend_from_slice(&exif_value(o).to_be_bytes());
    tiff.extend_from_slice(&[0; 6]);
    tiff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::tests::{decode, TempDir};
    use crate::{apply_orientation, encode, SaveFormat};
    use exif::{In, Tag, Value};
    use glint_core::ImageData;
    use image::codecs::jpeg::JpegDecoder;
    use image::ImageDecoder;
    use std::fs;
    use std::io::Cursor;

    const THUMB: &[u8] = b"\xFF\xD8thumbnail\xFF\xD9";
    const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>";

    fn all() -> [Orientation; 8] {
        [1, 2, 3, 4, 5, 6, 7, 8].map(Orientation::from_exif)
    }

    fn picture() -> ImageData {
        let mut img = ImageData::new(24, 16);
        for y in 0..16 {
            for x in 0..24 {
                img.set_pixel(x, y, [(x * 10) as u8, (y * 15) as u8, 40, 255]);
            }
        }
        img
    }

    fn segment(marker: u8, parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        let len = u16::try_from(body.len() + 2).unwrap().to_be_bytes();
        [&[0xFF, marker, len[0], len[1]], &body[..]].concat()
    }

    /// JFIF segment and the rest of a plain JPEG, without SOI.
    fn plain() -> (Vec<u8>, Vec<u8>) {
        let bytes = encode(&picture(), SaveFormat::Jpeg { quality: 90 }).unwrap();
        assert_eq!(bytes[2..4], [0xFF, 0xE0]);
        let end = 4 + u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
        (bytes[2..end].to_vec(), bytes[end..].to_vec())
    }

    fn jpeg(segments: &[&[u8]]) -> Vec<u8> {
        [&[0xFF, 0xD8], &segments.concat()[..], &plain().1].concat()
    }

    fn exif_segment(tiff: &[u8]) -> Vec<u8> {
        segment(0xE1, &[EXIF_PREFIX, tiff])
    }

    /// IFD0 (Make, orientation if any, Software) and IFD1 with a thumbnail. Odd length.
    fn tiff_block(little: bool, orientation: Option<(u16, u16)>) -> Vec<u8> {
        let mut t = Tiff::new(if little { b"II*\0".to_vec() } else { b"MM\0*".to_vec() }).unwrap();
        let entries = 2 + orientation.is_some() as u32;
        let make_at = 8 + 2 + entries * 12 + 4;
        let ifd1_at = make_at + 10;
        let thumb_at = ifd1_at + 2 + 24 + 4;
        let entry = |t: &mut Tiff, tag, kind, count, value: [u8; 4]| {
            t.data.extend(t.short_bytes(tag));
            t.data.extend(t.short_bytes(kind));
            t.data.extend(t.long_bytes(count));
            t.data.extend(value);
        };
        t.data.extend(t.long_bytes(8));
        t.data.extend(t.short_bytes(entries as u16));
        let at = t.long_bytes(make_at);
        entry(&mut t, 0x010F, 2, 10, at);
        if let Some((kind, value)) = orientation {
            let [a, b] = t.short_bytes(value);
            entry(&mut t, ORIENTATION, kind, 1, [a, b, 0, 0]);
        }
        entry(&mut t, 0x0131, 2, 4, *b"abc\0");
        t.data.extend(t.long_bytes(ifd1_at));
        t.data.extend(b"Glint Cam\0");
        t.data.extend(t.short_bytes(2));
        let (at, len) = (t.long_bytes(thumb_at), t.long_bytes(THUMB.len() as u32));
        entry(&mut t, 0x0201, 4, 1, at);
        entry(&mut t, 0x0202, 4, 1, len);
        t.data.extend(t.long_bytes(0));
        assert_eq!(t.data.len() as u32, thumb_at);
        t.data.extend(THUMB);
        t.data
    }

    fn stored(jpeg: &[u8]) -> u32 {
        let parsed = exif::Reader::new().read_from_container(&mut Cursor::new(jpeg)).unwrap();
        let value = parsed.get_field(Tag::Orientation, In::PRIMARY).unwrap().value.get_uint(0).unwrap();
        let seen = JpegDecoder::new(Cursor::new(jpeg)).unwrap().orientation().unwrap();
        assert_eq!(u32::from(seen.to_exif()), value);
        value
    }

    fn assert_camera_fields(jpeg: &[u8]) {
        let parsed = exif::Reader::new().read_from_container(&mut Cursor::new(jpeg)).unwrap();
        for (tag, text) in [(Tag::Make, "Glint Cam"), (Tag::Software, "abc")] {
            let Value::Ascii(v) = &parsed.get_field(tag, In::PRIMARY).unwrap().value else { panic!() };
            assert_eq!(v[0], text.as_bytes());
        }
        let number = |tag| parsed.get_field(tag, In::THUMBNAIL).unwrap().value.get_uint(0).unwrap() as usize;
        let at = number(Tag::JPEGInterchangeFormat);
        assert_eq!(&parsed.buf()[at..at + number(Tag::JPEGInterchangeFormatLength)], THUMB);
    }

    /// The file without its EXIF segment.
    fn without_exif(jpeg: &[u8]) -> Vec<u8> {
        let mut out = jpeg.to_vec();
        if let Some(range) = scan(jpeg).unwrap().exif {
            out.drain(range);
        }
        out
    }

    #[test]
    fn composition_matches_pixels() {
        let img = ImageData::from_rgba(3, 2, (0..24).collect()).unwrap();
        for first in all() {
            for second in all() {
                let steps = apply_orientation(apply_orientation(img.clone(), first), second);
                let once = apply_orientation(img.clone(), compose_orientation(first, second));
                assert_eq!(once, steps, "{first:?} then {second:?}");
            }
        }
        assert_eq!(compose_orientation(Orientation::Rotate90, Orientation::Rotate90), Orientation::Rotate180);
    }

    #[test]
    fn every_layout_turns_losslessly() {
        let jfif = plain().0;
        let xmp = segment(0xE1, &[XMP]);
        let icc = segment(0xE2, &[b"ICC_PROFILE\0\x01\x01", &[7; 200]]);
        for change in all() {
            for little in [true, false] {
                for old in [None, Some(0), Some(1), Some(3), Some(5), Some(6), Some(8)] {
                    let exif = exif_segment(&tiff_block(little, old.map(|o| (SHORT, o))));
                    let layouts: [&[&[u8]]; 4] =
                        [&[&exif], &[&jfif, &exif], &[&jfif, &exif, &xmp, &icc], &[&jfif, &xmp, &icc, &exif]];
                    for layout in layouts {
                        let source = jpeg(layout);
                        let turned = rotate_jpeg_bytes(&source, change).unwrap();
                        if change == Orientation::Normal {
                            assert_eq!(turned, source);
                            continue;
                        }
                        let before = Orientation::from_exif(old.unwrap_or(1).into());
                        let now = Orientation::from_exif(stored(&turned));
                        assert_eq!(now, compose_orientation(before, change));
                        assert_camera_fields(&turned);
                        assert!(decode(&turned) == decode(&source));
                        assert!(without_exif(&turned) == without_exif(&source));
                        if old.is_some() {
                            let changed = turned.iter().zip(&source).filter(|(a, b)| a != b).count();
                            assert!(turned.len() == source.len() && changed <= 1);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exif_is_inserted_after_jfif() {
        let jfif = plain().0;
        let xmp = segment(0xE1, &[XMP]);
        let layouts: [(&[&[u8]], usize); 4] =
            [(&[], 2), (&[&jfif], 2 + jfif.len()), (&[&jfif, &xmp], 2 + jfif.len()), (&[&xmp], 2)];
        for (layout, at) in layouts {
            let source = jpeg(layout);
            assert_eq!(rotate_jpeg_bytes(&source, Orientation::Normal).unwrap(), source);
            for change in all().into_iter().skip(1) {
                let turned = rotate_jpeg_bytes(&source, change).unwrap();
                assert_eq!(Orientation::from_exif(stored(&turned)), change);
                assert_eq!(scan(&turned).unwrap().exif.unwrap(), at..at + 36);
                assert!(without_exif(&turned) == source);
                assert!(decode(&turned) == decode(&source));
            }
        }
    }

    #[test]
    fn four_turns_restore_the_original_orientation() {
        let jfif = plain().0;
        let tagged = exif_segment(&tiff_block(true, Some((SHORT, 1))));
        let untagged = exif_segment(&tiff_block(false, None));
        let layouts: [&[&[u8]]; 3] = [&[&jfif], &[&jfif, &tagged], &[&jfif, &untagged]];
        for layout in layouts {
            let source = jpeg(layout);
            let mut now = source.clone();
            for expected in [6, 3, 8, 1] {
                now = rotate_jpeg_bytes(&now, Orientation::Rotate90).unwrap();
                assert_eq!(stored(&now), expected);
            }
            assert!(without_exif(&now) == without_exif(&source));
        }
    }

    #[test]
    fn unsafe_exif_is_refused() {
        let refused = |segments: &[&[u8]]| rotate_jpeg_bytes(&jpeg(segments), Orientation::Rotate90).is_none();
        let good = tiff_block(true, Some((SHORT, 1)));
        assert!(!refused(&[&exif_segment(&good)]));
        assert!(refused(&[&exif_segment(&tiff_block(true, Some((4, 1))))]));
        assert!(refused(&[&exif_segment(&good), &exif_segment(&good)]));
        assert!(refused(&[&exif_segment(b"")]));
        assert!(refused(&[&exif_segment(b"not a tiff block")]));
        assert!(refused(&[&segment(0xE1, &[b"Exif\0"])]));
        let mut full = tiff_block(true, None);
        // The moved directory takes 42 bytes and starts at an even offset.
        full.resize(MAX_JPEG_EXIF - 43, 0);
        assert!(!refused(&[&exif_segment(&full)]));
        full.resize(MAX_JPEG_EXIF - 42, 0);
        assert!(refused(&[&exif_segment(&full)]));
        let mut tagged = good.clone();
        tagged.resize(MAX_JPEG_EXIF, 0);
        assert!(!refused(&[&exif_segment(&tagged)]));
    }

    #[test]
    fn damaged_files_never_panic() {
        let jfif = plain().0;
        for tag in [None, Some((SHORT, 6))] {
            let source = jpeg(&[&jfif, &exif_segment(&tiff_block(false, tag))]);
            for len in 0..source.len() {
                assert!(rotate_jpeg_bytes(&source[..len], Orientation::Rotate90).is_none(), "{len}");
            }
            let header = source.len() - plain().1.len();
            for at in 0..header + 40 {
                for value in [0, 1, 0x7F, 0xD9, 0xFF] {
                    let mut bad = source.clone();
                    bad[at] = value;
                    let _ = rotate_jpeg_bytes(&bad, Orientation::Rotate90);
                }
            }
        }
        let garbage: Vec<u8> = (0..5000u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8).collect();
        assert!(rotate_jpeg_bytes(&garbage, Orientation::Rotate90).is_none());
        assert!(rotate_jpeg_bytes(&[&[0xFF, 0xD8], &garbage[..]].concat(), Orientation::Rotate90).is_none());
        assert!(rotate_jpeg_bytes(&[0xFF; 100], Orientation::Rotate90).is_none());
    }

    #[test]
    fn data_after_the_image_is_kept() {
        let mut source = jpeg(&[&plain().0]);
        source.extend(b"\xFF\xD8 second picture or video");
        let turned = rotate_jpeg_bytes(&source, Orientation::Rotate270).unwrap();
        assert_eq!(stored(&turned), 8);
        assert!(without_exif(&turned) == source);
    }

    #[test]
    fn files_are_replaced_or_left_alone() {
        let dir = TempDir::new("lossless");
        let path = dir.0.join("bild ö.jpg");
        let source = jpeg(&[&plain().0, &exif_segment(&tiff_block(true, Some((SHORT, 6))))]);
        fs::write(&path, &source).unwrap();
        assert!(rotate_jpeg_lossless(&path, Orientation::Rotate90).unwrap());
        let turned = fs::read(&path).unwrap();
        assert_eq!(stored(&turned), 3);
        assert!(rotate_jpeg_lossless(&path, Orientation::Normal).unwrap());
        assert!(fs::read(&path).unwrap() == turned);

        let png = encode(&picture(), SaveFormat::Png).unwrap();
        for bad in [&source[..source.len() - 1], &png, b"", b"\xFF"] {
            fs::write(&path, bad).unwrap();
            assert!(!rotate_jpeg_lossless(&path, Orientation::Rotate90).unwrap());
            assert!(fs::read(&path).unwrap() == bad);
        }
        assert_eq!(dir.names(), ["bild ö.jpg"]);
        assert!(rotate_jpeg_lossless(&dir.0.join("missing.jpg"), Orientation::Rotate90).is_err());
    }
}
