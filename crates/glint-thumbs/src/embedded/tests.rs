use super::*;
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;

const RED: [u8; 3] = [220, 40, 40];
const GREEN: [u8; 3] = [40, 200, 40];
const BLUE: [u8; 3] = [40, 40, 220];
const WHITE: [u8; 3] = [240, 240, 240];

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("glint-thumbs-exif-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn jpeg(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 92).encode_image(img).unwrap();
    out
}

/// Red, green / blue, white quadrants, with black bars of `bar_x` columns and `bar_y` rows around them.
fn quadrants(w: u32, h: u32, bar_x: u32, bar_y: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        if x < bar_x || x >= w - bar_x || y < bar_y || y >= h - bar_y {
            return Rgb([0; 3]);
        }
        Rgb(match (x < w / 2, y < h / 2) {
            (true, true) => RED,
            (false, true) => GREEN,
            (true, false) => BLUE,
            (false, false) => WHITE,
        })
    })
}

#[derive(Clone)]
struct Tiff {
    big_endian: bool,
    orientation: u16,
    exif_size: Option<(u32, u32)>,
    thumb: Vec<u8>,
    offset: Option<u32>,
    len: Option<u32>,
}

impl Tiff {
    fn new(thumb: &RgbImage) -> Self {
        Self { big_endian: false, orientation: 1, exif_size: None, thumb: jpeg(thumb), offset: None, len: None }
    }

    fn u16(&self, v: u16) -> [u8; 2] {
        if self.big_endian { v.to_be_bytes() } else { v.to_le_bytes() }
    }

    fn u32(&self, v: u32) -> [u8; 4] {
        if self.big_endian { v.to_be_bytes() } else { v.to_le_bytes() }
    }

    fn ifd(&self, out: &mut Vec<u8>, entries: &[(u16, u16, u32)], next: u32) {
        out.extend(self.u16(entries.len() as u16));
        for &(tag, kind, value) in entries {
            out.extend(self.u16(tag));
            out.extend(self.u16(kind));
            out.extend(self.u32(1));
            if kind == 3 {
                out.extend(self.u16(value as u16));
                out.extend([0, 0]);
            } else {
                out.extend(self.u32(value));
            }
        }
        out.extend(self.u32(next));
    }

    fn bytes(&self) -> Vec<u8> {
        const IFD_LEN: u32 = 2 + 2 * 12 + 4;
        let (exif_ifd, ifd1) = (8 + IFD_LEN, 8 + 2 * IFD_LEN);
        let thumb_at = ifd1 + IFD_LEN;
        let (w, h) = self.exif_size.unwrap_or((0, 0));
        let mut out = if self.big_endian { b"MM".to_vec() } else { b"II".to_vec() };
        out.extend(self.u16(42));
        out.extend(self.u32(8));
        self.ifd(&mut out, &[(0x0112, 3, self.orientation.into()), (0x8769, 4, exif_ifd)], ifd1);
        self.ifd(&mut out, &[(0xA002, 4, w), (0xA003, 4, h)], 0);
        let len = self.len.unwrap_or(self.thumb.len() as u32);
        self.ifd(&mut out, &[(0x0201, 4, self.offset.unwrap_or(thumb_at)), (0x0202, 4, len)], 0);
        assert_eq!(out.len(), thumb_at as usize);
        out.extend(&self.thumb);
        out
    }
}

fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend((payload.len() as u16 + 2).to_be_bytes());
    out.extend(payload);
    out
}

fn exif_segment(tiff: &Tiff) -> Vec<u8> {
    segment(0xE1, &[b"Exif\0\0", &tiff.bytes()[..]].concat())
}

/// A decodable `w`x`h` JPEG with `segments` spliced in after the start marker.
fn photo(w: u32, h: u32, segments: &[u8]) -> Vec<u8> {
    let main = jpeg(&RgbImage::from_pixel(w, h, Rgb([128; 3])));
    [&main[..2], segments, &main[2..]].concat()
}

fn thumb_of(main: (u32, u32), tiff: &Tiff, min_side: u32) -> Option<ImageData> {
    read_thumbnail(Cursor::new(photo(main.0, main.1, &exif_segment(tiff))), min_side)
}

/// Colours at the centres of the top-left, top-right, bottom-left and bottom-right quadrants.
#[track_caller]
fn assert_corners(img: &ImageData, want: [[u8; 3]; 4]) {
    let (w, h) = img.size();
    let at = [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)];
    for ((x, y), want) in at.into_iter().zip(want) {
        let got = img.pixel(x, y);
        assert!(got.iter().zip(want).all(|(&g, w)| g.abs_diff(w) < 12), "at {x},{y}: {got:?}, expected {want:?}");
    }
}

#[test]
fn plain_thumbnail_is_returned() {
    let dir = TempDir::new("plain");
    for big_endian in [false, true] {
        let tiff = Tiff { big_endian, ..Tiff::new(&quadrants(160, 120, 0, 0)) };
        let path = dir.file("photo.jpg", &photo(400, 300, &exif_segment(&tiff)));
        let thumb = embedded_thumbnail(&path, 100).unwrap();
        assert_eq!(thumb.size(), (160, 120));
        assert!(!thumb.has_alpha());
        assert_corners(&thumb, [RED, GREEN, BLUE, WHITE]);
    }
}

#[test]
fn every_orientation_is_applied() {
    let expected = [
        (1, [RED, GREEN, BLUE, WHITE]),
        (2, [GREEN, RED, WHITE, BLUE]),
        (3, [WHITE, BLUE, GREEN, RED]),
        (4, [BLUE, WHITE, RED, GREEN]),
        (5, [RED, BLUE, GREEN, WHITE]),
        (6, [BLUE, RED, WHITE, GREEN]),
        (7, [WHITE, GREEN, BLUE, RED]),
        (8, [GREEN, WHITE, RED, BLUE]),
    ];
    let dir = TempDir::new("orientation");
    for (orientation, corners) in expected {
        let tiff = Tiff { orientation, ..Tiff::new(&quadrants(160, 120, 0, 0)) };
        let path = dir.file("photo.jpg", &photo(400, 300, &exif_segment(&tiff)));
        let thumb = embedded_thumbnail(&path, 100).unwrap();
        assert_eq!(thumb.size(), if orientation < 5 { (160, 120) } else { (120, 160) }, "orientation {orientation}");
        assert_corners(&thumb, corners);
    }
}

#[test]
fn letterbox_bars_are_cropped() {
    let dir = TempDir::new("letterbox");
    let tiff = Tiff::new(&quadrants(160, 120, 0, 7));
    let path = dir.file("photo.jpg", &photo(600, 400, &exif_segment(&tiff)));
    let thumb = embedded_thumbnail(&path, 100).unwrap();
    assert_eq!(thumb.size(), (160, 106));
    for y in [0, 105] {
        assert!(row_luma(&thumb.pixels, 160, y) > 60, "row {y} is still dark");
    }
    assert_corners(&thumb, [RED, GREEN, BLUE, WHITE]);

    let rotated = thumb_of((600, 400), &Tiff { orientation: 6, ..tiff }, 100).unwrap();
    assert_eq!(rotated.size(), (106, 160));
    assert_corners(&rotated, [BLUE, RED, WHITE, GREEN]);
}

#[test]
fn pillarbox_and_wide_bars_are_cropped() {
    let portrait = thumb_of((400, 600), &Tiff::new(&quadrants(160, 120, 40, 0)), 100).unwrap();
    assert_eq!(portrait.size(), (80, 120));
    assert_corners(&portrait, [RED, GREEN, BLUE, WHITE]);
    let wide = thumb_of((640, 360), &Tiff::new(&quadrants(160, 120, 0, 15)), 100).unwrap();
    assert_eq!(wide.size(), (160, 90));
}

#[test]
fn shape_mismatch_without_bars_is_rejected() {
    let tiff = Tiff::new(&quadrants(160, 120, 0, 0));
    assert_eq!(thumb_of((600, 400), &tiff, 0), None);
    assert_eq!(thumb_of((300, 400), &tiff, 0), None);
    assert_eq!(thumb_of((4000, 2), &tiff, 0), None);
    let rounded = Tiff::new(&quadrants(160, 109, 0, 0));
    assert_eq!(thumb_of((600, 400), &rounded, 0).unwrap().size(), (160, 109));
}

#[test]
fn min_side_is_checked_after_cropping() {
    let plain = Tiff::new(&quadrants(160, 120, 0, 0));
    assert!(thumb_of((400, 300), &plain, 160).is_some());
    assert_eq!(thumb_of((400, 300), &plain, 161), None);
    let pillarboxed = Tiff::new(&quadrants(160, 120, 40, 0));
    assert!(thumb_of((400, 600), &pillarboxed, 120).is_some());
    assert_eq!(thumb_of((400, 600), &pillarboxed, 121), None);
}

#[test]
fn lying_offsets_and_lengths_are_rejected() {
    let good = Tiff::new(&quadrants(160, 120, 0, 0));
    let real = good.thumb.len() as u32;
    for (offset, len) in [
        (None, Some(real + 1)),
        (None, Some(u32::MAX)),
        (None, Some(0)),
        (None, Some(real / 2)),
        (Some(u32::MAX), None),
        (Some(u32::MAX), Some(u32::MAX)),
        (Some(0), None),
        (Some(9), Some(40)),
    ] {
        assert_eq!(thumb_of((400, 300), &Tiff { offset, len, ..good.clone() }, 0), None, "{offset:?} {len:?}");
    }
    let huge = {
        let mut t = good.clone();
        let sof = t.thumb.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        t.thumb[sof + 5..sof + 9].fill(0xFF);
        t
    };
    assert_eq!(thumb_of((400, 300), &huge, 0), None);
}

#[test]
fn damaged_files_never_panic() {
    let file = photo(400, 300, &exif_segment(&Tiff::new(&quadrants(32, 24, 0, 0))));
    let exif_end = file.windows(2).position(|w| w == [0xFF, 0xD9]).unwrap();
    for cut in 0..exif_end {
        assert_eq!(read_thumbnail(Cursor::new(&file[..cut]), 0), None, "cut at {cut}");
    }
    for i in 0..exif_end.min(400) {
        for value in [0x00, 0x7F, 0xFF] {
            let mut bad = file.clone();
            bad[i] = value;
            read_thumbnail(Cursor::new(bad), 0);
        }
    }
}

#[test]
fn files_without_a_thumbnail_give_none() {
    let dir = TempDir::new("none");
    assert_eq!(embedded_thumbnail(&dir.file("plain.jpg", &photo(60, 40, &[])), 0), None);
    let png = dir.0.join("image.png");
    quadrants(60, 40, 0, 0).save(&png).unwrap();
    assert_eq!(embedded_thumbnail(&png, 0), None);
    assert_eq!(embedded_thumbnail(&dir.file("empty.jpg", b""), 0), None);
    assert_eq!(embedded_thumbnail(&dir.0.join("missing.jpg"), 0), None);
    assert_eq!(embedded_thumbnail(&dir.0, 0), None);
}

#[test]
fn exif_size_is_used_when_the_frame_header_is_out_of_reach() {
    let headless = |tiff: &Tiff| {
        let bytes = [&[0xFF, 0xD8][..], &exif_segment(tiff), &[0xFF, 0xDA]].concat();
        read_thumbnail(Cursor::new(bytes), 0).map(|t| t.size())
    };
    let barred = Tiff::new(&quadrants(160, 120, 0, 7));
    assert_eq!(headless(&Tiff { exif_size: Some((6000, 4000)), ..barred.clone() }), Some((160, 106)));
    assert_eq!(headless(&barred), None);
    assert_eq!(headless(&Tiff::new(&quadrants(160, 120, 0, 0))), Some((160, 120)));
}

struct Counting<'a> {
    inner: Cursor<Vec<u8>>,
    read: &'a Cell<usize>,
}

impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n);
        Ok(n)
    }
}

impl Seek for Counting<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn only_the_head_is_read() {
    let count = |bytes: Vec<u8>| {
        let read = Cell::new(0);
        let found = read_thumbnail(Counting { inner: Cursor::new(bytes), read: &read }, 100).is_some();
        (found, read.get())
    };
    let tiff = Tiff { exif_size: Some((400, 300)), ..Tiff::new(&quadrants(160, 120, 0, 0)) };
    let exif = exif_segment(&tiff);

    let mut big = photo(400, 300, &exif);
    big.resize(15 << 20, 0);
    let (found, read) = count(big);
    assert!(found && read <= 64 * 1024, "{read}");

    let filler = segment(0xE2, &[0; 65_000]).repeat(200);
    let (found, read) = count(photo(400, 300, &[&exif[..], &filler].concat()));
    assert!(found && read <= READ_BUDGET, "{read}");

    let padding = vec![0xFF; 4 << 20];
    let (found, read) = count(photo(400, 300, &[&exif[..], &padding].concat()));
    assert!(found && read <= READ_BUDGET, "{read}");
    let (found, read) = count(photo(400, 300, &[&padding[..], &exif].concat()));
    assert!(!found && read <= READ_BUDGET, "{read}");
}

/// `cargo test -p glint-thumbs --release -- --ignored --nocapture speed`
#[test]
#[ignore = "benchmark"]
fn speed() {
    use std::io::Write;
    let dir = TempDir::new("speed");
    let mut bytes = photo(600, 400, &exif_segment(&Tiff { orientation: 6, ..Tiff::new(&quadrants(160, 120, 0, 7)) }));
    bytes.resize(15 << 20, 0);
    let path = dir.file("photo.jpg", &bytes);
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(embedded_thumbnail(&path, 100).is_some());
    }
    writeln!(io::stdout(), "{:?} per call", start.elapsed() / 1000).unwrap();
}
