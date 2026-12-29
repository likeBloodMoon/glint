use exif::{Exif, In, Tag};
use glint_core::{ImageData, Orientation};
use image::codecs::jpeg::JpegDecoder;
use image::{DynamicImage, ImageDecoder};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// Hard cap on bytes read per file. Segments that are not needed are seeked over, so real files stay far below it.
const READ_BUDGET: usize = 512 * 1024;
/// An EXIF segment holds at most 64 KiB, so a larger claimed size is bogus.
const MAX_THUMB_SIDE: u32 = 2048;
/// Mean luma (0..=255) up to which a row or column counts as a letterbox bar.
const BAR_LUMA: u64 = 24;
/// Aspect mismatch, in percent, put down to the camera rounding the thumbnail size.
const ASPECT_SLACK_PERCENT: u64 = 3;

/// Embedded EXIF preview, upright, with any letterbox bars cropped away. `None` if the file has none,
/// it is smaller than `min_side` on its longest side, or anything about it looks wrong.
pub fn embedded_thumbnail(path: &Path, min_side: u32) -> Option<ImageData> {
    read_thumbnail(File::open(path).ok()?, min_side)
}

fn read_thumbnail<R: Read + Seek>(source: R, min_side: u32) -> Option<ImageData> {
    let head = scan_head(&mut BufReader::new(Budget { inner: source, left: READ_BUDGET }))?;
    let exif = exif::Reader::new()
        .continue_on_error(true)
        .read_raw(head.exif)
        .or_else(|e| e.distill_partial_result(|_| ()))
        .ok()?;
    let uint = |tag, ifd| exif.get_field(tag, ifd).and_then(|f| f.value.get_uint(0));

    let (w, h, pixels) = decode(thumbnail_bytes(&exif)?, min_side)?;
    let exif_size = uint(Tag::PixelXDimension, In::PRIMARY).zip(uint(Tag::PixelYDimension, In::PRIMARY));
    // The frame header wins: editors often leave the EXIF size stale after a crop.
    let main = head.frame.or(exif_size).filter(|&(w, h)| w > 0 && h > 0);
    let crop = match main {
        Some(main) => photo_area(&pixels, (w, h), main)?,
        None if has_dark_border(&pixels, w, h) => return None,
        None => Crop { x: 0, y: 0, w, h },
    };
    if crop.w.max(crop.h) < min_side {
        return None;
    }
    let orientation = Orientation::from_exif(uint(Tag::Orientation, In::PRIMARY).unwrap_or(1));
    crop_upright(pixels, (w, h), crop, orientation)
}

/// Fails reads once `left` bytes have been handed out; seeking is free.
struct Budget<R> {
    inner: R,
    left: usize,
}

impl<R: Read> Read for Budget<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..len])?;
        self.left -= n;
        Ok(n)
    }
}

impl<R: Seek> Seek for Budget<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

struct Head {
    /// TIFF structure from the EXIF segment.
    exif: Vec<u8>,
    /// Stored width and height from the frame header, if it was within reach.
    frame: Option<(u32, u32)>,
}

fn scan_head<R: Read + Seek>(r: &mut BufReader<R>) -> Option<Head> {
    if read_array(r)? != [0xFF, 0xD8] {
        return None;
    }
    let mut exif = None;
    let frame = scan_segments(r, &mut exif);
    Some(Head { exif: exif?, frame })
}

/// Walks marker segments up to the frame header, picking up the first EXIF segment on the way.
fn scan_segments<R: Read + Seek>(r: &mut BufReader<R>, exif: &mut Option<Vec<u8>>) -> Option<(u32, u32)> {
    loop {
        let marker = next_marker(r)?;
        if matches!(marker, 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if matches!(marker, 0x00 | 0xD8..=0xDA) {
            return None;
        }
        let len = usize::from(u16::from_be_bytes(read_array(r)?)).checked_sub(2)?;
        match marker {
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let [_, h1, h0, w1, w0] = read_array(r)?;
                return Some((u16::from_be_bytes([w1, w0]).into(), u16::from_be_bytes([h1, h0]).into()));
            }
            0xE1 if exif.is_none() && len > 6 => {
                let id: [u8; 6] = read_array(r)?;
                if id.starts_with(b"Exif\0") {
                    let mut data = vec![0; len - 6];
                    r.read_exact(&mut data).ok()?;
                    *exif = Some(data);
                } else {
                    r.seek_relative(len as i64 - 6).ok()?;
                }
            }
            _ => r.seek_relative(len as i64).ok()?,
        }
    }
}

fn next_marker(r: &mut impl BufRead) -> Option<u8> {
    let [first] = read_array(r)?;
    if first != 0xFF {
        return None;
    }
    loop {
        let [byte] = read_array(r)?;
        if byte != 0xFF {
            return Some(byte);
        }
    }
}

fn read_array<const N: usize>(r: &mut impl Read) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    r.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn thumbnail_bytes(exif: &Exif) -> Option<&[u8]> {
    let uint = |tag| exif.get_field(tag, In::THUMBNAIL)?.value.get_uint(0).map(|v| v as usize);
    let start = uint(Tag::JPEGInterchangeFormat)?;
    let end = start.checked_add(uint(Tag::JPEGInterchangeFormatLength)?)?;
    let jpeg = exif.buf().get(start..end)?;
    // The decoder fills a cut-off image with grey instead of failing, so insist on an end marker.
    let complete = jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.windows(2).rev().any(|w| w == [0xFF, 0xD9]);
    complete.then_some(jpeg)
}

fn decode(jpeg: &[u8], min_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let decoder = JpegDecoder::new(Cursor::new(jpeg)).ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || !(min_side..=MAX_THUMB_SIDE).contains(&w.max(h)) {
        return None;
    }
    let pixels = DynamicImage::from_decoder(decoder).ok()?.into_rgba8().into_raw();
    Some((w, h, pixels))
}

#[derive(Clone, Copy)]
struct Crop {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

/// The part of the thumbnail showing the photo, or `None` if its shape cannot be explained by black bars.
fn photo_area(pixels: &[u8], (w, h): (u32, u32), main: (u32, u32)) -> Option<Crop> {
    let full = Crop { x: 0, y: 0, w, h };
    let (tw, th, mw, mh) = (u64::from(w), u64::from(h), u64::from(main.0), u64::from(main.1));
    let letterboxed = tw * mh < th * mw;
    // Rounding down keeps the half-black edge line out of the crop.
    let (have, want) = if letterboxed { (h, (tw * mh / mw) as u32) } else { (w, (th * mw / mh) as u32) };
    let extra = have - want.min(have);
    if extra <= 1 {
        return Some(full);
    }

    let lead = extra / 2;
    // The innermost line of a bar is blurred by JPEG compression.
    let sure = (lead - 1).max(1);
    let is_bar = |i| if letterboxed { row_luma(pixels, w, i) } else { column_luma(pixels, w, i) } <= BAR_LUMA;
    if want > 0 && (0..sure).chain(have - sure..have).all(is_bar) {
        return Some(if letterboxed {
            Crop { y: lead, h: want, ..full }
        } else {
            Crop { x: lead, w: want, ..full }
        });
    }
    (u64::from(extra) * 100 <= u64::from(have) * ASPECT_SLACK_PERCENT).then_some(full)
}

fn has_dark_border(pixels: &[u8], w: u32, h: u32) -> bool {
    [0, h - 1].into_iter().any(|y| row_luma(pixels, w, y) <= BAR_LUMA)
        || [0, w - 1].into_iter().any(|x| column_luma(pixels, w, x) <= BAR_LUMA)
}

fn row_luma(pixels: &[u8], w: u32, y: u32) -> u64 {
    let w = w as usize;
    mean_luma(pixels.chunks_exact(4).skip(y as usize * w).take(w))
}

fn column_luma(pixels: &[u8], w: u32, x: u32) -> u64 {
    mean_luma(pixels.chunks_exact(4).skip(x as usize).step_by(w as usize))
}

fn mean_luma<'a>(line: impl Iterator<Item = &'a [u8]>) -> u64 {
    let (sum, count) = line.fold((0, 0), |(sum, count), p| {
        (sum + u64::from(p[0]) * 77 + u64::from(p[1]) * 150 + u64::from(p[2]) * 29, count + 1)
    });
    sum / 256 / u64::max(count, 1)
}

fn crop_upright(pixels: Vec<u8>, (w, h): (u32, u32), crop: Crop, orientation: Orientation) -> Option<ImageData> {
    if orientation == Orientation::Normal && (crop.w, crop.h) == (w, h) {
        return ImageData::from_rgba(w, h, pixels).ok();
    }
    let (right, bottom) = (crop.w - 1, crop.h - 1);
    let (out_w, out_h) = if orientation.swaps_axes() { (crop.h, crop.w) } else { (crop.w, crop.h) };
    let mut out = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for y in 0..out_h {
        for x in 0..out_w {
            let (sx, sy) = match orientation {
                Orientation::Normal => (x, y),
                Orientation::FlipH => (right - x, y),
                Orientation::Rotate180 => (right - x, bottom - y),
                Orientation::FlipV => (x, bottom - y),
                Orientation::Transpose => (y, x),
                Orientation::Rotate90 => (y, bottom - x),
                Orientation::Transverse => (right - y, bottom - x),
                Orientation::Rotate270 => (right - y, x),
            };
            let i = ((crop.y + sy) as usize * w as usize + (crop.x + sx) as usize) * 4;
            out.extend_from_slice(pixels.get(i..i + 4)?);
        }
    }
    ImageData::from_rgba(out_w, out_h, out).ok()
}

#[cfg(test)]
mod tests;
