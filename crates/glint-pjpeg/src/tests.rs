use super::*;
use bits::{peek, unstuff};
use huffman::CATEGORIES;
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType::{Rgb8, L8};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use zune_core::bytestream::ZCursor;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
}

/// Gradients, hard edges, a flat area and an area of noise.
fn picture(w: usize, h: usize, channels: usize) -> Vec<u8> {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut pixels = Vec::with_capacity(w * h * channels);
    for y in 0..h {
        for x in 0..w {
            for c in 0..channels {
                pixels.push(match (x / 40 + y / 56) % 4 {
                    0 => (x * 3 + y * (c + 1)) as u8,
                    1 => random.below(256) as u8,
                    2 => [250, 3, 128][(c + y / 56) % 3],
                    _ => (((x / 5 + y / 3) % 2) * 200 + c * 20) as u8,
                });
            }
        }
    }
    pixels
}

fn encode(w: usize, h: usize, quality: u8, grey: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let (channels, color) = if grey { (1, L8) } else { (3, Rgb8) };
    let pixels = picture(w, h, channels);
    JpegEncoder::new_with_quality(&mut out, quality).encode(&pixels, w as u32, h as u32, color).unwrap();
    out
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("glint-pjpeg-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Encodes with ImageMagick, which can do more than the `image` crate. `None` where it is not installed.
pub fn magick(w: usize, h: usize, args: &str) -> Option<Vec<u8>> {
    if cfg!(windows) {
        return None;
    }
    let dir = TempDir::new();
    let (input, output) = (dir.0.join("in.ppm"), dir.0.join("out.jpg"));
    let ppm = [format!("P6 {w} {h} 255\n").into_bytes(), picture(w, h, 3)].concat();
    std::fs::write(&input, ppm).unwrap();
    let status = Command::new("convert").arg(&input).args(args.split_whitespace()).arg(&output).status().ok()?;
    assert!(status.success(), "{args}");
    Some(std::fs::read(output).unwrap())
}

pub fn decode(jpeg: &[u8], strict: bool) -> Option<Vec<u8>> {
    let options = DecoderOptions::default().set_strict_mode(strict);
    JpegDecoder::new_with_options(ZCursor::new(jpeg), options).decode().ok()
}

fn samples() -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    for (w, h) in [(1, 1), (7, 5), (8, 8), (9, 17), (203, 307), (640, 401)] {
        for quality in [30, 75, 100] {
            for grey in [false, true] {
                files.push((format!("{w}x{h} q{quality} grey {grey}"), encode(w, h, quality, grey)));
            }
        }
        for sampling in ["1x1", "2x1", "2x2", "1x2", "4x1"] {
            for rest in ["-quality 90", "-quality 97 -define jpeg:optimize-coding=true", "-quality 35 -colorspace Gray"]
            {
                let args = format!("-sampling-factor {sampling} -interlace none {rest}");
                files.extend(magick(w, h, &args).map(|jpeg| (format!("{w}x{h} {args}"), jpeg)));
            }
        }
    }
    files
}

fn assert_same(a: &RowIndex, b: &RowIndex, name: &str) {
    assert!(a.rows == b.rows && a.end == b.end && a.data == b.data && a.frame.header == b.frame.header, "{name}");
}

#[test]
fn a_slice_of_everything_is_the_original_picture() {
    for (name, jpeg) in samples() {
        let index = RowIndex::build(&jpeg, 1).unwrap_or_else(|| panic!("{name} refused"));
        let whole = index.slice(0..index.mcu_rows()).unwrap();
        assert!(decode(&whole, true).unwrap() == decode(&jpeg, false).unwrap(), "{name}");
        assert!(index.slice(0..0).is_none() && index.slice(0..index.mcu_rows() + 1).is_none());
        assert!(index.mcu_rows() == index.height().div_ceil(index.mcu_height()));
    }
}

#[test]
fn slices_without_subsampling_are_exact_rows() {
    let (w, h) = (203, 307);
    let optimised = "-sampling-factor 1x1 -quality 92 -define jpeg:optimize-coding=true";
    let files = [Some(encode(w, h, 90, false)), Some(encode(w, h, 60, true)), magick(w, h, optimised)];
    for jpeg in files.into_iter().flatten() {
        let index = RowIndex::build(&jpeg, 3).unwrap();
        let all = decode(&jpeg, false).unwrap();
        let stride = all.len() / h;
        for a in 0..index.mcu_rows() {
            for b in a + 1..=index.mcu_rows() {
                let part = decode(&index.slice(a..b).unwrap(), true).unwrap();
                assert!(part == all[a * 8 * stride..(b * 8).min(h) * stride], "rows {a}..{b}");
            }
        }
    }
}

#[test]
fn threads_do_not_change_the_result() {
    let mut random = Random(77);
    for (name, jpeg) in samples() {
        let want = RowIndex::build(&jpeg, 1).unwrap();
        for threads in [2, 3, 4, 8, 16] {
            assert_same(&RowIndex::build(&jpeg, threads).unwrap(), &want, &name);
            for _ in 0..4 {
                let cuts = |len| {
                    let mut cuts: Vec<usize> = (1..threads).map(|_| random.below(len + 1)).collect();
                    cuts.sort_unstable();
                    cuts
                };
                assert_same(&RowIndex::build_split(&jpeg, cuts).unwrap(), &want, &name);
            }
        }
    }
}

#[test]
fn guesses_fall_in_step_with_the_real_decoder() {
    let jpeg = encode(640, 401, 90, false);
    let index = RowIndex::build(&jpeg, 1).unwrap();
    let blocks = index.frame.blocks();
    let start = index.data.len() / 2;
    let marks = walk::speculate(&blocks, &index.data[start..]);
    let mut rows = Rows::new(index.frame.mcus_per_row(), index.mcu_rows());
    let distance = rows.adopt(&blocks, &index.data, &marks, start as u32 * 8).unwrap();
    assert!(distance < 8 * 4096, "{distance} bits");
}

#[test]
fn headers_of_all_kinds_are_understood() {
    let plain = encode(203, 307, 80, false);
    let want = decode(&plain, false).unwrap();
    let mut extra = vec![0xff, 0xd8];
    let mut add = |marker: u8, body: &[u8]| {
        extra.extend_from_slice(&[0xff, 0xff, 0xff, marker]);
        extra.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        extra.extend_from_slice(body);
    };
    add(0xe1, b"Exif\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0");
    add(0xe2, b"ICC_PROFILE\0\x01\x01not a profile");
    add(0xee, b"Adobe\0\x64\0\0\0\0\x01");
    add(0xfe, &[0xff, 0xda, 0xff, 0xd9]);
    add(0xdd, &[0, 0]);
    extra.extend_from_slice(&plain[2..]);
    extra.truncate(extra.len() - 2);
    extra.extend_from_slice(&[0xff, 0xff, 0xd9]);
    extra.extend_from_slice(b"appended \xff\xd8\xff\xda data");
    let index = RowIndex::build(&extra, 4).unwrap();
    let slice = index.slice(0..index.mcu_rows()).unwrap();
    assert!(decode(&slice, true).unwrap() == want && decode(&extra, false).unwrap() == want);
    assert!(!slice.windows(4).any(|w| w == b"Exif" || w == b"ICC_"));
}

#[test]
fn sampling_factors_of_a_single_component_mean_nothing() {
    let mut jpeg = encode(203, 307, 80, true);
    let want = decode(&jpeg, false).unwrap();
    let frame = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    assert_eq!(jpeg[frame + 11], 0x11);
    jpeg[frame + 11] = 0x22;
    let index = RowIndex::build(&jpeg, 2).unwrap();
    assert_eq!((index.mcu_height(), index.mcu_rows()), (8, 39));
    assert!(decode(&index.slice(0..39).unwrap(), true).unwrap() == want);
}

#[test]
fn other_kinds_of_jpeg_are_refused() {
    let jpeg = encode(203, 307, 80, false);
    let refused = |jpeg: &[u8]| [1, 4].iter().all(|&threads| RowIndex::build(jpeg, threads).is_none());
    let frame = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    for marker in [0xc2, 0xc3, 0xc5, 0xc9, 0xca, 0xcb] {
        let mut other = jpeg.clone();
        other[frame + 1] = marker;
        assert!(refused(&other), "{marker:x}");
    }
    for (offset, value) in [(4, 12), (11, 0x01), (11, 0x51), (13, 3)] {
        let mut other = jpeg.clone();
        other[frame + offset] = value;
        assert!(refused(&other), "{value} at {offset}");
    }
    let restarts = [&jpeg[..frame], &[0xff, 0xdd, 0, 4, 0, 10], &jpeg[frame..]].concat();
    assert!(refused(&restarts));
    let mut taller = jpeg.clone();
    taller[frame + 5] += 1;
    let mut shorter = jpeg.clone();
    shorter[frame + 5] -= 1;
    assert!(refused(&taller) && refused(&shorter));
    let marker = [&jpeg[..jpeg.len() - 300], &[0xff, 0xd0], &jpeg[jpeg.len() - 300..]].concat();
    assert!(refused(&marker));
    for args in ["-interlace JPEG", "-colorspace CMYK", "-define jpeg:restart-interval=5"] {
        if let Some(other) = magick(203, 307, args) {
            let has_restarts = other.windows(2).any(|w| w == [0xff, 0xdd]);
            assert!(refused(&other) || (args.contains("restart") && !has_restarts), "{args}");
        }
    }
    for cut in (0..jpeg.len()).step_by(7).chain(jpeg.len() - 40..jpeg.len()) {
        assert!(refused(&jpeg[..cut]), "cut to {cut}");
        assert!(refused(&[&jpeg[..cut], &[0xff, 0xd9]].concat()) || cut >= jpeg.len() - 2, "ended at {cut}");
    }
}

#[test]
fn damage_is_never_fatal_and_threads_agree_on_it() {
    let mut random = Random(4711);
    let files = [
        Some(encode(90, 70, 85, false)),
        Some(encode(120, 90, 50, true)),
        magick(90, 70, "-sampling-factor 2x2 -quality 90"),
        magick(90, 70, "-sampling-factor 2x1 -quality 80 -define jpeg:optimize-coding=true"),
    ];
    let mut accepted = 0;
    for jpeg in files.into_iter().flatten() {
        let scan = jpeg.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
        for round in 0..1000 {
            let mut bad = jpeg.clone();
            for _ in 0..=random.below(3) {
                let at = if round % 4 == 0 { random.below(jpeg.len()) } else { scan + random.below(jpeg.len() - scan) };
                match random.below(4) {
                    0 => bad[at] = 0xff,
                    1 => bad[at] = random.below(256) as u8,
                    _ => bad[at] ^= 1 << random.below(8),
                }
            }
            let one = RowIndex::build(&bad, 1);
            let cuts = |len: usize| vec![len / 4, len / 2, len / 4 * 3];
            let four = RowIndex::build_split(&bad, cuts);
            assert_eq!(one.is_some(), four.is_some(), "round {round}");
            let (Some(one), Some(four)) = (one, four) else { continue };
            assert_same(&one, &four, "damaged");
            if let Some(slice) = one.slice(0..one.mcu_rows()) {
                if let Some(pixels) = decode(&slice, true) {
                    accepted += 1;
                    assert!(decode(&bad, false).unwrap() == pixels, "round {round}");
                }
            }
            for a in 0..one.mcu_rows() {
                let _ = one.slice(a..one.mcu_rows());
            }
        }
    }
    assert!(accepted > 0);
}

#[test]
fn stuffing_is_removed_and_restored() {
    let mut random = Random(5);
    for len in [0, 1, 31, 32, 33, 1000, 1024, 1025, 5000] {
        for _ in 0..20 {
            let clean: Vec<u8> = (0..len).map(|_| [0xff, 0, 7, 0xfe][random.below(4)]).collect();
            let raw: Vec<u8> = clean.iter().flat_map(|&b| [b, 0].into_iter().take(1 + usize::from(b == 0xff))).collect();
            let file = [&raw[..], &[0xff, 0xd9]].concat();
            let stuffing = Stuffing::scan(&file).unwrap();
            assert!(stuffing.data == raw);
            let cut = stuffing.boundary(random.below(raw.len() + 1));
            let middle = stuffing.unstuffed(cut);
            let mut out = vec![0; stuffing.unstuffed(raw.len())];
            let (a, b) = out.split_at_mut(middle);
            unstuff(&raw[..cut], a);
            unstuff(&raw[cut..], b);
            assert!(out == clean);

            out.extend_from_slice(&[0; PADDING]);
            let (skip, bits) = (random.below(9).min(len), len * 8);
            let mut writer = BitWriter::new(Vec::new());
            writer.copy(&out, 0, skip).unwrap();
            writer.copy(&out, skip, bits).unwrap();
            assert!(writer.finish() == raw);
        }
    }
    assert!(Stuffing::scan(&[1, 2, 0xff, 0]).is_none());
    assert_eq!(peek(&[0x0f; 8], 4), Some(0xf0f0_f0f0_f0f0_f0f0));
    assert_eq!(peek(&[0; 8], 8), None);
}

#[test]
fn codes_survive_a_round_trip_and_make_room_for_more() {
    let counts = [0, 1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let codes = Codes::new(counts, vec![4, 5, 3, 2, 6, 1]).unwrap();
    let full = codes.clone().with_symbols(CATEGORIES);
    for symbol in CATEGORIES {
        let (code, len) = full.encode(symbol).unwrap();
        assert_eq!(full.decode(code << (16 - len)), Some((len, symbol)));
        assert!(codes.encode(symbol).is_none_or(|old| old == (code, len)));
        assert!(code + 1 < 1 << len);
    }
    assert!(Codes::new([2; 16], vec![0; 32]).is_none());
    assert!(Codes::new(counts, vec![0; 5]).is_none());
    let mut longest = [1; 16];
    longest[15] = 0;
    let crowded = Codes::new(longest, (0..15).map(|v| v + 1).collect()).unwrap();
    assert!(crowded.clone().with_symbols(CATEGORIES).encode(0).is_some());
    assert!(crowded.with_symbols(16..20).encode(16).is_none());
}

/// Prints how speculation does on real photos: `GLINT_PHOTOS=<dir> cargo test --release -p glint-pjpeg --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn photos_from_a_directory() {
    let Ok(dir) = std::env::var("GLINT_PHOTOS") else { return };
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "jpg") {
            continue;
        }
        let jpeg = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        let Some(index) = RowIndex::build(&jpeg, 1) else {
            println!("{name}: refused");
            continue;
        };
        let whole = index.slice(0..index.mcu_rows()).unwrap();
        assert!(decode(&whole, true).unwrap() == decode(&jpeg, false).unwrap(), "{name}");
        let blocks = index.frame.blocks();
        let (mut distances, mut failed) = (Vec::new(), 0);
        let mut rows = Rows::new(index.frame.mcus_per_row(), index.mcu_rows());
        for chunks in [2, 3, 4, 8, 16] {
            assert_same(&RowIndex::build(&jpeg, chunks).unwrap(), &index, &name);
        }
        let step = index.data.len() / 64;
        for i in 1..64 {
            let start = i * step;
            let marks = walk::speculate(&blocks, &index.data[start..start + step]);
            rows.walk(&blocks, &index.data[..start]);
            match rows.adopt(&blocks, &index.data, &marks, start as u32 * 8) {
                Some(distance) => distances.push(distance / 8),
                None => failed += 1,
            }
        }
        distances.sort_unstable();
        let (typical, worst) = (distances[distances.len() / 2], distances[distances.len() - 1]);
        println!("{name}: in step after {typical} bytes, at worst {worst}; {failed} of 63 not at all");
    }
}
