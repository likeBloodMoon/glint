use super::*;
use std::process::Command;

/// Tag, field type, values.
type Tag = (u16, u16, Vec<u64>);

const SHORT: u16 = 3;
const LONG: u16 = 4;

#[derive(Clone, Default)]
struct TestPage {
    tags: Vec<Tag>,
    chunks: Vec<Vec<u8>>,
    tiled: bool,
}

impl TestPage {
    fn new(width: u64, height: u64, bits: u64, samples: u64, photometric: u64, data: &[u8]) -> Self {
        let tags = vec![
            (256, LONG, vec![width]),
            (257, LONG, vec![height]),
            (258, SHORT, vec![bits; samples as usize]),
            (259, SHORT, vec![1]),
            (262, SHORT, vec![photometric]),
            (277, SHORT, vec![samples]),
        ];
        Self { tags, chunks: vec![data.to_vec()], tiled: false }
    }

    fn grey(value: u8) -> Self {
        Self::new(1, 1, 8, 1, 1, &[value])
    }

    fn with(mut self, tag: u16, kind: u16, values: &[u64]) -> Self {
        self.tags.retain(|t| t.0 != tag);
        self.tags.push((tag, kind, values.to_vec()));
        self
    }

    fn chunks(mut self, chunks: &[&[u8]]) -> Self {
        self.chunks = chunks.iter().map(|c| c.to_vec()).collect();
        self
    }

    fn tiles(mut self, width: u64, height: u64, chunks: &[&[u8]]) -> Self {
        self.tiled = true;
        self.chunks(chunks).with(322, LONG, &[width]).with(323, LONG, &[height])
    }
}

#[derive(Clone, Copy)]
struct Kind {
    little: bool,
    big: bool,
}

const LE: Kind = Kind { little: true, big: false };
const BE: Kind = Kind { little: false, big: false };
const KINDS: [Kind; 4] = [LE, BE, Kind { little: true, big: true }, Kind { little: false, big: true }];

impl Kind {
    fn put(self, out: &mut Vec<u8>, value: u64, size: usize) {
        if self.little {
            out.extend_from_slice(&value.to_le_bytes()[..size]);
        } else {
            out.extend_from_slice(&value.to_be_bytes()[8 - size..]);
        }
    }

    /// Writes the pages; the last directory points at directory `back_to`, if any.
    fn build(self, pages: &[TestPage], back_to: Option<usize>) -> Vec<u8> {
        let word = if self.big { 8 } else { 4 };
        let mut out = if self.little { b"II".to_vec() } else { b"MM".to_vec() };
        self.put(&mut out, if self.big { 43 } else { 42 }, 2);
        if self.big {
            self.put(&mut out, 8, 2);
            self.put(&mut out, 0, 2);
        }
        let mut link = out.len();
        self.put(&mut out, 0, word);
        let mut starts = Vec::new();
        for page in pages {
            let mut tags = page.tags.clone();
            let (offsets, counts) = if page.tiled { (324, 325) } else { (273, 279) };
            let mut at = Vec::new();
            for chunk in &page.chunks {
                at.push(out.len() as u64);
                out.extend_from_slice(chunk);
            }
            tags.push((offsets, LONG, at));
            if !tags.iter().any(|t| t.0 == counts) {
                tags.push((counts, LONG, page.chunks.iter().map(|c| c.len() as u64).collect()));
            }
            tags.sort_by_key(|t| t.0);
            let mut table = Vec::new();
            for (tag, kind, values) in &tags {
                let size = match kind {
                    1 | 7 => 1,
                    3 => 2,
                    _ => 4,
                };
                self.put(&mut table, (*tag).into(), 2);
                self.put(&mut table, (*kind).into(), 2);
                self.put(&mut table, values.len() as u64, word);
                let mut data = Vec::new();
                values.iter().for_each(|&v| self.put(&mut data, v, size));
                if data.len() <= word {
                    data.resize(word, 0);
                    table.extend_from_slice(&data);
                } else {
                    self.put(&mut table, out.len() as u64, word);
                    out.extend_from_slice(&data);
                }
            }
            let start = out.len() as u64;
            self.patch(&mut out, link, start, word);
            starts.push(start);
            self.put(&mut out, tags.len() as u64, if self.big { 8 } else { 2 });
            out.extend_from_slice(&table);
            link = out.len();
            self.put(&mut out, 0, word);
        }
        if let Some(i) = back_to {
            self.patch(&mut out, link, starts[i], word);
        }
        out
    }

    fn patch(self, out: &mut [u8], at: usize, value: u64, size: usize) {
        let mut bytes = Vec::new();
        self.put(&mut bytes, value, size);
        out[at..at + size].copy_from_slice(&bytes);
    }
}

fn one(page: TestPage) -> Vec<u8> {
    LE.build(&[page], None)
}

fn pixels(page: TestPage) -> Vec<[u8; 4]> {
    rgba(&decode(&one(page), 0).unwrap())
}

fn rgba(image: &ImageData) -> Vec<[u8; 4]> {
    image.pixels.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect()
}

fn greys(levels: &[u8]) -> Vec<[u8; 4]> {
    levels.iter().map(|&v| [v, v, v, 255]).collect()
}

fn unsupported(page: TestPage) -> String {
    match decode(&one(page), 0) {
        Err(GlintError::Unsupported(message)) => message,
        other => panic!("expected an unsupported error, got {other:?}"),
    }
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("glint-pages-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn counts_and_orders_pages_in_every_container() {
    let pages = [10, 20, 30].map(TestPage::grey);
    for kind in KINDS {
        assert_eq!(count(&kind.build(&pages[..1], None)), 1);
        let bytes = kind.build(&pages, None);
        assert_eq!(count(&bytes), 3);
        for (i, v) in [10, 20, 30].into_iter().enumerate() {
            assert_eq!(rgba(&decode(&bytes, i).unwrap()), greys(&[v]));
        }
        let error = decode(&bytes, 3).unwrap_err();
        assert!(matches!(&error, GlintError::Decode(m) if m.contains("no page 4")), "{error}");
        assert!(decode(&bytes, usize::MAX).is_err());
    }
}

#[test]
fn thumbnails_and_masks_are_not_pages() {
    let pages = [
        TestPage::grey(1).with(254, LONG, &[1]),
        TestPage::grey(10).with(254, LONG, &[2]),
        TestPage::grey(2).with(255, SHORT, &[2]),
        TestPage::grey(3).with(254, LONG, &[4]),
        TestPage::grey(20),
        TestPage::grey(4).with(254, LONG, &[5]),
    ];
    let bytes = LE.build(&pages, None);
    assert_eq!(count(&bytes), 2);
    assert_eq!(rgba(&decode(&bytes, 0).unwrap()), greys(&[10]));
    assert_eq!(rgba(&decode(&bytes, 1).unwrap()), greys(&[20]));
    assert!(decode(&bytes, 2).is_err());

    let only_reduced = LE.build(&[pages[0].clone(), pages[5].clone()], None);
    assert_eq!(count(&only_reduced), 1);
    assert_eq!(rgba(&decode(&only_reduced, 0).unwrap()), greys(&[1]));
    assert!(decode(&only_reduced, 1).is_err());
}

#[test]
fn files_that_are_not_tiffs_count_as_one_page() {
    for bytes in [&b""[..], b"II", b"II*\0", b"II*\0\0\0\0\0", b"\x89PNG\r\n\x1a\n0000", b"MM\0*\xff\xff\xff\xff"] {
        assert_eq!(count(bytes), 1);
        assert!(decode(bytes, 0).is_err());
    }
    let missing = Path::new("/nonexistent/scan.tif");
    assert_eq!(count_file(missing), 1);
    assert!(matches!(decode_file(missing, 0), Err(GlintError::Io(_))));
    assert!(size_file(missing, 0).is_err());
}

#[test]
fn looping_and_endless_chains_stop() {
    let pages = [1, 2, 3].map(TestPage::grey);
    for back_to in 0..3 {
        let bytes = LE.build(&pages, Some(back_to));
        assert_eq!(count(&bytes), 3);
        assert!(decode(&bytes, 2).is_ok());
        assert!(decode(&bytes, 3).is_err());
    }
    let many = LE.build(&vec![TestPage::grey(0); 10_050], None);
    assert_eq!(count(&many), 10_000);
}

#[test]
fn bilevel_in_both_polarities() {
    // Ten pixels, so the second byte is only partly used.
    let data = [0b1010_0000, 0b0111_1111, 0b0000_0000, 0b1000_0000];
    let black_is_zero = [255, 0, 255, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0];
    let white_is_zero = black_is_zero.map(|v| 255 - v);
    assert_eq!(pixels(TestPage::new(10, 2, 1, 1, 1, &data)), greys(&black_is_zero));
    assert_eq!(pixels(TestPage::new(10, 2, 1, 1, 0, &data)), greys(&white_is_zero));
    let reversed = data.map(u8::reverse_bits);
    let page = TestPage::new(10, 2, 1, 1, 1, &reversed).with(266, SHORT, &[2]);
    assert_eq!(pixels(page), greys(&black_is_zero));
}

#[test]
fn grey_depths() {
    assert_eq!(pixels(TestPage::new(5, 1, 2, 1, 1, &[0b0001_1011, 0b1000_0000])), greys(&[0, 85, 170, 255, 170]));
    assert_eq!(pixels(TestPage::new(3, 1, 4, 1, 1, &[0x0f, 0x70])), greys(&[0, 255, 119]));
    assert_eq!(pixels(TestPage::new(3, 1, 4, 1, 0, &[0x0f, 0x70])), greys(&[255, 0, 136]));
    assert_eq!(pixels(TestPage::new(3, 1, 8, 1, 1, &[0, 7, 255])), greys(&[0, 7, 255]));
    assert_eq!(pixels(TestPage::new(3, 1, 8, 1, 0, &[0, 7, 255])), greys(&[255, 248, 0]));
    for kind in KINDS {
        let mut data = Vec::new();
        [0, 128, 129, 0x8000, 0xffff].iter().for_each(|&v| kind.put(&mut data, v, 2));
        let bytes = kind.build(&[TestPage::new(5, 1, 16, 1, 1, &data)], None);
        assert_eq!(rgba(&decode(&bytes, 0).unwrap()), greys(&[0, 0, 1, 128, 255]));
    }
}

#[test]
fn alpha_is_straightened_only_when_associated() {
    let grey = TestPage::new(2, 1, 8, 2, 1, &[50, 100, 9, 0]);
    let straight = vec![[50, 50, 50, 100], [9, 9, 9, 0]];
    assert_eq!(pixels(grey.clone()), straight);
    assert_eq!(pixels(grey.clone().with(338, SHORT, &[2])), straight);
    assert_eq!(pixels(grey.clone().with(338, SHORT, &[1])), [[128, 128, 128, 100], [0, 0, 0, 0]]);
    assert_eq!(pixels(grey.with(338, SHORT, &[0])), greys(&[50, 9]));

    let color = TestPage::new(2, 1, 8, 4, 2, &[10, 20, 30, 51, 40, 50, 60, 255]);
    assert_eq!(pixels(color.clone().with(338, SHORT, &[2])), [[10, 20, 30, 51], [40, 50, 60, 255]]);
    assert_eq!(pixels(color.with(338, SHORT, &[1])), [[50, 100, 150, 51], [40, 50, 60, 255]]);

    let mut data = Vec::new();
    [0x1000, 0x2000, 0x8000, 0x4000].iter().for_each(|&v| LE.put(&mut data, v, 2));
    let deep = TestPage::new(1, 1, 16, 4, 2, &data);
    assert_eq!(pixels(deep.clone().with(338, SHORT, &[2])), [[16, 32, 128, 64]]);
    assert_eq!(pixels(deep.with(338, SHORT, &[1])), [[64, 128, 255, 64]]);
}

#[test]
fn colour_models() {
    assert_eq!(pixels(TestPage::new(2, 1, 8, 3, 2, &[1, 2, 3, 4, 5, 6])), [[1, 2, 3, 255], [4, 5, 6, 255]]);
    let cmyk = [0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255, 0, 255, 0, 127];
    let expected = [[255, 255, 255, 255], [0, 255, 255, 255], [0, 0, 0, 255], [128, 0, 128, 255]];
    assert_eq!(pixels(TestPage::new(4, 1, 8, 4, 5, &cmyk)), expected);
    let ycbcr = TestPage::new(2, 1, 8, 3, 6, &[90, 128, 128, 76, 85, 255]);
    assert_eq!(pixels(ycbcr.clone().with(530, SHORT, &[1, 1])), [[90, 90, 90, 255], [254, 0, 0, 255]]);
    assert!(unsupported(ycbcr).contains("YCbCr"));
}

#[test]
fn palettes() {
    let map = [0, 0xffff, 0x8000, 0, 0, 0, 0x8000, 0xffff, 0, 0, 0xffff, 0];
    let page = TestPage::new(5, 1, 2, 1, 3, &[0b0001_1011, 0]).with(320, SHORT, &map);
    let expected = [[0, 0, 0, 255], [255, 0, 0, 255], [128, 128, 255, 255], [0, 255, 0, 255], [0, 0, 0, 255]];
    assert_eq!(pixels(page.clone()), expected);

    // Some writers store 8-bit colour tables.
    let narrow = page.clone().with(320, SHORT, &map.map(|v| v >> 8));
    assert_eq!(pixels(narrow), expected);

    let mut wide = vec![0; 768];
    (wide[200], wide[456], wide[712]) = (0x0a0a, 0x1414, 0x1e1e);
    assert_eq!(pixels(TestPage::new(1, 1, 8, 1, 3, &[200]).with(320, SHORT, &wide)), [[10, 20, 30, 255]]);

    let with_alpha = TestPage::new(2, 1, 4, 2, 3, &[0x1f, 0x20]).with(320, SHORT, &{
        let mut map = vec![0; 48];
        (map[1], map[18]) = (0xffff, 0xffff);
        map
    });
    assert_eq!(pixels(with_alpha), [[255, 0, 0, 255], [0, 255, 0, 255]]);
    assert!(decode(&one(page.with(320, SHORT, &[1, 2, 3])), 0).is_err());
}

#[test]
fn float_samples_are_linear_light() {
    let data: Vec<u8> = [-1.0f32, 0.5, 7.0, f32::NAN].iter().flat_map(|v| v.to_le_bytes()).collect();
    let grey = TestPage::new(4, 1, 32, 1, 1, &data).with(339, SHORT, &[3]);
    assert_eq!(pixels(grey), greys(&[0, 188, 255, 0]));
    let color = TestPage::new(1, 1, 32, 3, 2, &data[..12]).with(339, SHORT, &[3, 3, 3]);
    assert_eq!(pixels(color), [[0, 188, 255, 255]]);
}

#[test]
fn strips_tiles_and_planes() {
    let strips = TestPage::new(2, 3, 8, 1, 1, &[]).with(278, LONG, &[2]).chunks(&[&[1, 2, 3, 4], &[5, 6]]);
    assert_eq!(pixels(strips), greys(&[1, 2, 3, 4, 5, 6]));
    let endless = TestPage::new(2, 1, 8, 1, 1, &[8, 9]).with(278, LONG, &[0xffff_ffff]);
    assert_eq!(pixels(endless), greys(&[8, 9]));

    let tiles = TestPage::new(3, 3, 8, 1, 1, &[]).tiles(
        2,
        2,
        &[&[1, 2, 4, 5], &[3, 0, 6, 0], &[7, 8, 0, 0], &[9, 0, 0, 0]],
    );
    assert_eq!(pixels(tiles), greys(&[1, 2, 3, 4, 5, 6, 7, 8, 9]));

    let planes = TestPage::new(2, 1, 8, 3, 2, &[]).with(284, SHORT, &[2]).chunks(&[&[1, 2], &[3, 4], &[5, 6]]);
    assert_eq!(pixels(planes), [[1, 3, 5, 255], [2, 4, 6, 255]]);
    let bits = TestPage::new(2, 1, 1, 3, 2, &[]).with(284, SHORT, &[2]).chunks(&[&[0x80], &[0x40], &[0xc0]]);
    assert_eq!(pixels(bits), [[255, 0, 255, 255], [0, 255, 255, 255]]);
}

#[test]
fn strips_without_lengths() {
    let page = TestPage::new(2, 1, 8, 1, 1, &[8, 9]);
    assert_eq!(pixels(page.clone().with(279, LONG, &[0])), greys(&[8, 9]));
    let packed = page.with(259, SHORT, &[32773]).with(279, LONG, &[0]).chunks(&[&[1, 8, 9]]);
    assert_eq!(pixels(packed), greys(&[8, 9]));
}

#[test]
fn every_orientation() {
    let page = TestPage::new(2, 1, 8, 1, 1, &[1, 2]);
    let dir = TempDir::new("orientation");
    let path = dir.0.join("page.tif");
    for (value, size, expected) in [
        (1, (2, 1), [1, 2]),
        (2, (2, 1), [2, 1]),
        (3, (2, 1), [2, 1]),
        (4, (2, 1), [1, 2]),
        (5, (1, 2), [1, 2]),
        (6, (1, 2), [1, 2]),
        (7, (1, 2), [2, 1]),
        (8, (1, 2), [2, 1]),
        (99, (2, 1), [1, 2]),
    ] {
        let bytes = one(page.clone().with(274, SHORT, &[value]));
        let image = decode(&bytes, 0).unwrap();
        assert_eq!((image.size(), rgba(&image)), (size, greys(&expected)), "orientation {value}");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(size_file(&path, 0).unwrap(), size);
    }
}

#[test]
fn files_on_disk_match_memory() {
    let dir = TempDir::new("disk");
    let path = dir.0.join("scan.tif");
    let pages = [TestPage::grey(5), TestPage::new(3, 2, 8, 1, 1, &[1, 2, 3, 4, 5, 6])];
    let bytes = BE.build(&pages, None);
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(count_file(&path), 2);
    assert_eq!(size_file(&path, 0).unwrap(), (1, 1));
    assert_eq!(size_file(&path, 1).unwrap(), (3, 2));
    assert!(size_file(&path, 2).is_err());
    assert_eq!(decode_file(&path, 1).unwrap(), decode(&bytes, 1).unwrap());
}

fn gradient(width: u32, height: u32) -> Vec<u8> {
    (0..height).flat_map(|y| (0..width).flat_map(move |x| [x as u8, y as u8, (x * y) as u8])).collect()
}

#[test]
fn lossless_compressions_round_trip() {
    use tiff::encoder::{colortype::RGB8, Compression, DeflateLevel, Predictor, TiffEncoder};
    let data = gradient(61, 40);
    let expected: Vec<_> = data.chunks_exact(3).map(|p| [p[0], p[1], p[2], 255]).collect();
    let methods = [Compression::Uncompressed, Compression::Lzw, Compression::Deflate(DeflateLevel::Fast), Compression::Packbits];
    for method in methods {
        for predictor in [Predictor::None, Predictor::Horizontal] {
            if predictor == Predictor::Horizontal && matches!(method, Compression::Uncompressed | Compression::Packbits) {
                continue;
            }
            let mut out = Cursor::new(Vec::new());
            let mut encoder =
                TiffEncoder::new(&mut out).unwrap().with_compression(method).with_predictor(predictor);
            for _ in 0..2 {
                let mut image = encoder.new_image::<RGB8>(61, 40).unwrap();
                image.rows_per_strip(7).unwrap();
                image.write_data(&data).unwrap();
            }
            let bytes = out.into_inner();
            assert_eq!(count(&bytes), 2);
            assert!(rgba(&decode(&bytes, 1).unwrap()) == expected, "{predictor:?}");
        }
    }
}

#[test]
fn large_pages_match_when_decoded_in_parallel() {
    let (w, h) = (2000, 1100);
    let data = gradient(w, h);
    let expected: Vec<_> = data.chunks_exact(3).map(|p| [p[0], p[1], p[2], 255]).collect();
    let page = TestPage::new(w.into(), h.into(), 8, 3, 2, &data);
    assert!(pixels(page.clone()) == expected);
    let strips: Vec<_> = data.chunks(w as usize * 3 * 64).collect();
    assert!(pixels(page.with(278, LONG, &[64]).chunks(&strips)) == expected);
}

#[test]
fn jpeg_strips() {
    let rgb: Vec<u8> = [200, 60, 30].repeat(16 * 16);
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
        .encode(&rgb, 16, 16, image::ExtendedColorType::Rgb8)
        .unwrap();
    let page = TestPage::new(16, 16, 8, 3, 6, &jpeg).with(259, SHORT, &[7]);
    for p in pixels(page.clone()) {
        assert!(p[0].abs_diff(200) < 5 && p[1].abs_diff(60) < 5 && p[2].abs_diff(30) < 5 && p[3] == 255, "{p:?}");
    }
    // A frame that disagrees with the page would come out as noise.
    assert!(decode(&one(page.clone().with(256, LONG, &[17])), 0).is_err());
    assert!(decode(&one(page.with(257, LONG, &[17])), 0).is_err());

    let mut grey = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut grey).encode(&[77; 64], 8, 8, image::ExtendedColorType::L8).unwrap();
    let page = TestPage::new(8, 8, 8, 1, 1, &grey).with(259, SHORT, &[7]);
    assert!(pixels(page).iter().all(|p| p[0].abs_diff(77) < 3));
}

/// Eight pixels wide: three lines with pixels 3 and 4 black, then the end-of-block code.
const FAX4: [u8; 5] = [0b0011_0001, 0b1111_1111, 0b1000_0000, 0b0000_1000, 0b0000_0001];

#[test]
fn group4_fax() {
    let line = [255, 255, 255, 0, 0, 255, 255, 255];
    let page = TestPage::new(8, 3, 1, 1, 0, &FAX4).with(259, SHORT, &[4]);
    assert_eq!(pixels(page.clone()), greys(&line.repeat(3)));
    assert_eq!(pixels(page.clone().with(278, LONG, &[0xffff_ffff])), greys(&line.repeat(3)));
    assert_eq!(pixels(page.clone().with(262, SHORT, &[1])), greys(&line.map(|v| 255 - v).repeat(3)));

    let reversed = FAX4.map(u8::reverse_bits);
    assert_eq!(pixels(page.clone().chunks(&[&reversed]).with(266, SHORT, &[2])), greys(&line.repeat(3)));

    // Lines missing before the end-of-block code are blank.
    let mut padded = line.repeat(3);
    padded.extend([255; 16]);
    assert_eq!(pixels(page.with(257, LONG, &[5])), greys(&padded));
}

#[test]
fn unsupported_files_say_why() {
    let page = TestPage::grey(0);
    for (tag, name) in [(2, "Huffman"), (3, "Group 3"), (6, "old-style JPEG"), (50000, "Zstandard"), (50001, "WebP"), (999, "999")] {
        let message = unsupported(page.clone().with(259, SHORT, &[tag]));
        assert!(message.contains(name), "{message}");
    }
    assert!(unsupported(page.clone().with(262, SHORT, &[8])).contains("Lab"));
    assert!(unsupported(page.clone().with(258, SHORT, &[12])).contains("12-bit"));
    assert!(unsupported(page.clone().with(339, SHORT, &[2])).contains("signed"));
    assert!(unsupported(page.with(256, LONG, &[40_000]).with(257, LONG, &[40_000])).contains("too large"));
}

#[test]
fn impossible_sizes_are_refused() {
    let page = TestPage::grey(0);
    assert!(decode(&one(page.clone().with(256, LONG, &[0])), 0).is_err());
    assert!(decode(&one(page.clone().with(257, LONG, &[0])), 0).is_err());
    for codec in [1, 5, 8, 32773] {
        let huge = page.clone().with(256, LONG, &[30_000]).with(257, LONG, &[30_000]).with(259, SHORT, &[codec]);
        assert!(matches!(decode(&one(huge), 0), Err(GlintError::Decode(_))));
    }
}

fn mixed_file(kind: Kind) -> Vec<u8> {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode(&[77; 64], 8, 8, image::ExtendedColorType::L8).unwrap();
    // "aaaa" as a zlib stream, and as LZW codes: clear, 'a', 258, 'a', end.
    let deflated = [0x78, 0x9c, 0x4b, 0x4c, 0x4c, 0x4c, 0x04, 0x00, 0x03, 0xce, 0x01, 0x85];
    let lzw = [0x80, 0x18, 0x60, 0x46, 0x18, 0x08];
    let pages = [
        TestPage::new(8, 3, 1, 1, 0, &FAX4).with(259, SHORT, &[4]),
        TestPage::new(2, 1, 2, 1, 3, &[0x40]).with(320, SHORT, &[9; 12]).with(274, SHORT, &[6]),
        TestPage::new(4, 1, 8, 1, 1, &[253, 7]).with(259, SHORT, &[32773]),
        TestPage::new(3, 3, 8, 1, 1, &[]).tiles(2, 2, &[&[1; 4], &[2; 4], &[3; 4], &[4; 4]]),
        TestPage::new(2, 1, 8, 3, 2, &[]).with(284, SHORT, &[2]).chunks(&[&[1, 2], &[3, 4], &[5, 6]]),
        TestPage::new(4, 1, 8, 1, 1, &deflated).with(259, SHORT, &[8]),
        TestPage::new(4, 1, 8, 1, 1, &lzw).with(259, SHORT, &[5]),
        TestPage::new(8, 8, 8, 1, 1, &jpeg).with(259, SHORT, &[7]),
    ];
    kind.build(&pages, None)
}

fn exercise(bytes: &[u8]) {
    let pages = count(bytes);
    for page in 0..pages.min(8) {
        if let Ok(image) = decode(bytes, page) {
            assert_eq!(image.pixels.len(), image.width as usize * image.height as usize * 4);
        }
        let _ = size_in(Cursor::new(bytes), page);
    }
}

#[test]
fn truncated_files_never_panic() {
    for kind in [LE, KINDS[3]] {
        let bytes = mixed_file(kind);
        assert_eq!(count(&bytes), 8);
        (0..8).for_each(|page| assert!(decode(&bytes, page).is_ok(), "page {page}"));
        (0..bytes.len()).for_each(|len| exercise(&bytes[..len]));
    }
}

#[test]
fn corrupted_files_never_panic() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % limit
    };
    for kind in KINDS {
        let bytes = mixed_file(kind);
        for _ in 0..1000 {
            let mut damaged = bytes.clone();
            for _ in 0..1 + random(4) {
                let at = random(damaged.len());
                damaged[at] = random(256) as u8;
            }
            exercise(&damaged);
        }
    }
}

/// Runs ImageMagick; false when it is missing or was built without what the test needs.
fn convert(args: &[&str], dir: &Path) -> bool {
    !cfg!(windows) && Command::new("convert").args(args).current_dir(dir).output().is_ok_and(|o| o.status.success())
}

#[test]
fn reads_files_written_by_libtiff() {
    let dir = TempDir::new("libtiff");
    let art = ["-size", "300x200", "xc:white", "-fill", "black", "-draw", "circle 150,100 150,30", "-draw", "line 3,190 290,170"];
    let mut reference = art.to_vec();
    reference.extend(["-monochrome", "a.png"]);
    if !convert(&reference, &dir.0) || !convert(&["a.png", "-rotate", "180", "-monochrome", "b.png"], &dir.0) {
        return;
    }
    let expected = ["a.png", "b.png"].map(|n| image::open(dir.0.join(n)).unwrap().into_rgba8().into_raw());
    for codec in ["None", "Group4", "LZW", "Zip", "RLE"] {
        for order in ["MSB", "LSB"] {
            if !convert(&["a.png", "b.png", "-endian", order, "-compress", codec, "out.tif"], &dir.0) {
                continue;
            }
            let path = dir.0.join("out.tif");
            assert_eq!(count_file(&path), 2);
            for (i, expected) in expected.iter().enumerate() {
                assert_eq!(size_file(&path, i).unwrap(), (300, 200));
                assert!(decode_file(&path, i).unwrap().pixels == *expected, "{codec} {order} page {i}");
            }
        }
    }
    if convert(&["a.png", "-compress", "Fax", "fax3.tif"], &dir.0) {
        let result = decode_file(&dir.0.join("fax3.tif"), 0);
        assert!(matches!(&result, Err(GlintError::Unsupported(m)) if m.contains("Group 3")), "{result:?}");
    }
}
