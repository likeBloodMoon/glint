use super::*;
use image::{DynamicImage, ImageFormat as F, Rgb, Rgba};
use std::path::PathBuf;

fn gradient(w: u32, h: u32) -> DynamicImage {
    DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
        Rgb([(x * 255 / w.max(1)) as u8, (y * 255 / h.max(1)) as u8, 90])
    }))
}

fn encode(img: &DynamicImage, format: F) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn decode(bytes: &[u8]) -> Result<Decoded> {
    decode_bytes(bytes, &DecodeOptions::default())
}

/// JPEG with an EXIF APP1 segment holding only the orientation tag.
fn jpeg_with_orientation(img: &DynamicImage, orientation: u8) -> Vec<u8> {
    let jpeg = encode(img, F::Jpeg);
    let mut app1 = vec![0xff, 0xe1, 0, 34];
    app1.extend_from_slice(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
    app1.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0]);
    assert_eq!(app1.len(), 36);
    [&jpeg[..2], &app1, &jpeg[2..]].concat()
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("glint-decode-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lossless_formats_round_trip() {
    let img = gradient(37, 21);
    let want = img.to_rgba8().into_raw();
    for (f, format) in [
        (F::Png, ImageFormat::Png),
        (F::Bmp, ImageFormat::Bmp),
        (F::Qoi, ImageFormat::Qoi),
        (F::Tiff, ImageFormat::Tiff),
        (F::WebP, ImageFormat::WebP),
        (F::Pnm, ImageFormat::Pnm),
        (F::Tga, ImageFormat::Tga),
    ] {
        let bytes = encode(&img, f);
        let out = decode_as(&bytes, format, &DecodeOptions::default()).unwrap();
        assert_eq!((out.format, out.original_size, out.image.size()), (format, (37, 21), (37, 21)));
        assert!(out.image.pixels == want, "{format:?}");
        if format != ImageFormat::Tga {
            assert_eq!(sniff_format(&bytes), format);
        }
    }
}

#[test]
fn jpeg_is_close_to_the_source() {
    let img = gradient(64, 48);
    let out = decode(&encode(&img, F::Jpeg)).unwrap();
    assert_eq!((out.format, out.image.size()), (ImageFormat::Jpeg, (64, 48)));
    let worst = out.image.pixels.iter().zip(img.to_rgba8().as_raw()).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst.unwrap() < 24, "{worst:?}");
}

#[test]
fn gif_gives_the_first_frame() {
    let mut bytes = Vec::new();
    {
        let mut enc = image::codecs::gif::GifEncoder::new(&mut bytes);
        for c in [[255, 0, 0, 255], [0, 0, 255, 255]] {
            enc.encode_frame(image::Frame::new(image::RgbaImage::from_pixel(8, 5, Rgba(c)))).unwrap();
        }
    }
    let out = decode(&bytes).unwrap();
    assert_eq!((out.format, out.image.size()), (ImageFormat::Gif, (8, 5)));
    assert_eq!(out.image.pixel(3, 3), [255, 0, 0, 255]);
}

#[test]
fn deep_grey_and_float_pixels_become_rgba8() {
    let grey = DynamicImage::ImageLuma16(image::ImageBuffer::from_pixel(3, 2, image::Luma([0x8080])));
    assert_eq!(decode(&encode(&grey, F::Png)).unwrap().image.pixel(2, 1), [128, 128, 128, 255]);
    let deep = DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(3, 2, Rgba([65535, 0, 257, 0x4040])));
    assert_eq!(decode(&encode(&deep, F::Png)).unwrap().image.pixel(0, 0), [255, 0, 1, 64]);
    let hdr = DynamicImage::ImageRgb32F(image::ImageBuffer::from_pixel(9, 4, Rgb([4.0, 0.25, 0.0])));
    let out = decode(&encode(&hdr, F::Hdr)).unwrap();
    assert_eq!((out.format, out.image.pixel(8, 3)), (ImageFormat::Hdr, [255, 137, 0, 255]));
    let exr = DynamicImage::ImageRgba32F(image::ImageBuffer::from_pixel(9, 4, Rgba([0.5, 0.0, 0.0, 0.5])));
    let out = decode(&encode(&exr, F::OpenExr)).unwrap();
    assert_eq!((out.format, out.image.pixel(8, 3)), (ImageFormat::OpenExr, [255, 0, 0, 128]));
}

#[test]
fn content_beats_extension_and_extension_is_the_fallback() {
    let dir = TempDir::new("ext");
    let img = gradient(10, 6);
    let png = dir.write("really_a_png.jpg", &encode(&img, F::Png));
    assert_eq!(decode_file(&png, &DecodeOptions::default()).unwrap().format, ImageFormat::Png);
    assert_eq!(probe(&png).unwrap(), (10, 6, ImageFormat::Png));

    let tga = encode(&img, F::Tga);
    let tga_v1 = &tga[..tga.len() - if tga.ends_with(TGA_FOOTER) { 26 } else { 0 }];
    let tga = dir.write("a.tga", tga_v1);
    assert_eq!(decode_file(&tga, &DecodeOptions::default()).unwrap().format, ImageFormat::Tga);
    assert_eq!(probe(&tga).unwrap(), (10, 6, ImageFormat::Tga));
    assert!(matches!(decode(tga_v1), Err(GlintError::Unsupported(_))));
}

#[test]
fn probe_reads_jpeg_headers() {
    let dir = TempDir::new("probe");
    let bytes = jpeg_with_orientation(&gradient(40, 20), 6);
    let path = dir.write("a.jpg", &bytes);
    assert_eq!(probe(&path).unwrap(), (40, 20, ImageFormat::Jpeg));
    assert!(jpeg_size(&mut Cursor::new(&bytes)).is_some());
    let headless = dir.write("b.jpg", &bytes[..40]);
    assert!(probe(&headless).is_err());
    assert!(matches!(probe(&dir.0.join("missing.png")), Err(GlintError::Io(_))));
}

#[test]
fn damaged_input_is_an_error_not_a_panic() {
    let img = gradient(64, 64);
    for f in [F::Png, F::Bmp, F::Gif, F::Qoi, F::Tiff, F::WebP] {
        let bytes = encode(&img, f);
        assert!(decode(&bytes[..bytes.len() / 2]).is_err(), "{f:?}");
    }
    for f in [F::Png, F::Jpeg, F::Bmp, F::Gif, F::Qoi, F::Tiff, F::WebP, F::Pnm, F::Ico] {
        let bytes = encode(&DynamicImage::ImageRgba8(img.to_rgba8()).thumbnail(16, 16), f);
        for cut in (0..bytes.len()).step_by(bytes.len() / 40 + 1) {
            let _ = decode(&bytes[..cut]);
        }
    }
    let jpeg = encode(&img, F::Jpeg);
    assert!(decode(&jpeg[..100]).is_err());
    let half = decode(&jpeg[..jpeg.len() * 3 / 4]);
    assert!(half.is_ok_and(|d| d.image.size() == (64, 64)), "a cut-off JPEG still shows what it has");
    assert!(decode(&[]).is_err());
    assert!(decode(b"P1ain text, not a bitmap").is_err());
}


#[test]
fn orientation_is_baked_in_or_only_reported() {
    let mut img = image::RgbImage::from_pixel(32, 16, Rgb([0, 0, 0]));
    for y in 0..8 {
        for x in 0..8 {
            img.put_pixel(x, y, Rgb([255, 255, 255]));
        }
    }
    let bytes = jpeg_with_orientation(&DynamicImage::ImageRgb8(img), 6);

    let out = decode(&bytes).unwrap();
    assert_eq!(out.orientation, Orientation::Rotate90);
    assert_eq!((out.image.size(), out.original_size), ((16, 32), (16, 32)));
    assert!(out.image.pixel(12, 3)[0] > 200 && out.image.pixel(3, 3)[0] < 50);

    let raw = decode_bytes(&bytes, &DecodeOptions { apply_orientation: false, ..Default::default() }).unwrap();
    assert_eq!(raw.orientation, Orientation::Rotate90);
    assert_eq!((raw.image.size(), raw.original_size), ((32, 16), (32, 16)));
}

#[test]
fn max_dimension_limits_the_longest_side() {
    let opts = |max| DecodeOptions { max_dimension: Some(max), ..Default::default() };
    let png = encode(&gradient(200, 100), F::Png);
    let out = decode_bytes(&png, &opts(50)).unwrap();
    assert_eq!((out.image.size(), out.original_size), ((50, 25), (200, 100)));
    assert_eq!(decode_bytes(&png, &opts(200)).unwrap().image.size(), (200, 100));
    assert_eq!(decode_bytes(&png, &opts(5000)).unwrap().image.size(), (200, 100));

    let rotated = jpeg_with_orientation(&gradient(200, 100), 8);
    let out = decode_bytes(&rotated, &opts(50)).unwrap();
    assert_eq!((out.image.size(), out.original_size), ((25, 50), (100, 200)));
}

#[test]
fn decompression_bombs_are_refused() {
    let mut farbfeld = b"farbfeld".to_vec();
    farbfeld.extend_from_slice(&40_000u32.to_be_bytes());
    farbfeld.extend_from_slice(&40_000u32.to_be_bytes());
    assert!(matches!(decode(&farbfeld), Err(GlintError::Unsupported(_))));
    assert!(matches!(decode(b"P5 100000 100000 255\n"), Err(GlintError::Unsupported(_))));
}

/// BC4U texture without mips, every texel `grey`.
fn bc4u_dds(w: u32, h: u32, grey: u8) -> Vec<u8> {
    let mut dds = vec![0u8; 128];
    dds[..4].copy_from_slice(b"DDS ");
    for (at, v) in [(4, 124), (8, 0x1007), (12, h), (16, w), (76, 32), (80, 4), (108, 0x1000)] {
        dds[at..at + 4].copy_from_slice(&u32::to_le_bytes(v));
    }
    dds[84..88].copy_from_slice(b"BC4U");
    dds.extend([grey, 0, 0, 0, 0, 0, 0, 0].repeat((w.div_ceil(4) * h.div_ceil(4)) as usize));
    dds
}

#[test]
fn dds_goes_through_glint_dds() {
    let block = bc4u_dds(4, 4, 200);
    assert_eq!(sniff_format(&block), ImageFormat::Dds);
    let out = decode(&block).unwrap();
    assert_eq!((out.format, out.original_size, out.image.size()), (ImageFormat::Dds, (4, 4), (4, 4)));
    assert_eq!(out.orientation, Orientation::Normal);
    assert!(out.image.pixels.chunks(4).all(|p| p == [200, 200, 200, 255]));
    assert!(decode(&block[..130]).is_err());

    let limited = DecodeOptions { max_dimension: Some(6), ..Default::default() };
    let out = decode_bytes(&bc4u_dds(16, 8, 90), &limited).unwrap();
    assert_eq!((out.original_size, out.image.size()), ((16, 8), (6, 3)));
    assert_eq!(out.image.pixel(5, 2), [90, 90, 90, 255]);
}

#[test]
fn dds_with_a_wrong_extension_opens() {
    let dir = TempDir::new("dds");
    let path = dir.write("texture.jpg", &bc4u_dds(4, 4, 77));
    let out = decode_file(&path, &DecodeOptions::default()).unwrap();
    assert_eq!((out.format, out.image.pixel(3, 3)), (ImageFormat::Dds, [77, 77, 77, 255]));
    assert_eq!(probe(&path).unwrap(), (4, 4, ImageFormat::Dds));
}

fn encode_with_icc(img: &DynamicImage, format: F, icc: &[u8]) -> Vec<u8> {
    fn write(mut encoder: impl image::ImageEncoder, img: &DynamicImage, icc: &[u8]) {
        encoder.set_icc_profile(icc.to_vec()).unwrap();
        img.write_with_encoder(encoder).unwrap();
    }
    let mut out = Cursor::new(Vec::new());
    match format {
        F::Jpeg => write(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95), img, icc),
        F::Png => write(image::codecs::png::PngEncoder::new(&mut out), img, icc),
        F::WebP => write(image::codecs::webp::WebPEncoder::new_lossless(&mut out), img, icc),
        F::Tiff => write(image::codecs::tiff::TiffEncoder::new(&mut out), img, icc),
        other => panic!("{other:?}"),
    }
    out.into_inner()
}

const UNMANAGED: DecodeOptions = DecodeOptions { max_dimension: None, apply_orientation: true, color_manage: false };

#[test]
fn wide_gamut_pictures_are_converted() {
    let img = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64, 48, Rgb([120, 180, 90])));
    let icc = glint_color::adobe_rgb();
    for format in [F::Jpeg, F::Png, F::WebP, F::Tiff] {
        let bytes = encode_with_icc(&img, format, icc);
        let raw = decode_bytes(&bytes, &UNMANAGED).unwrap();
        assert_eq!((raw.profile.as_deref(), raw.converted), (Some("Adobe RGB (1998)"), false), "{format:?}");
        assert!(raw.image.pixels == decode(&encode(&img, format)).unwrap().image.pixels || format == F::Jpeg);

        let out = decode(&bytes).unwrap();
        assert_eq!((out.profile.as_deref(), out.converted), (Some("Adobe RGB (1998)"), true), "{format:?}");
        let (before, after) = (raw.image.pixel(30, 20), out.image.pixel(30, 20));
        assert!(after[0] + 20 < before[0] && after[1].abs_diff(before[1]) < 4, "greener: {before:?} {after:?}");
        let mut want = raw.image.pixels;
        assert!(glint_color::to_srgb(&mut want, icc));
        assert!(out.image.pixels == want, "{format:?}");

        let small = decode_bytes(&bytes, &DecodeOptions { max_dimension: Some(16), ..Default::default() }).unwrap();
        assert!(small.converted && small.image.size() == (16, 12));
        assert!(small.image.pixel(8, 6).iter().zip(after).all(|(a, b)| a.abs_diff(b) <= 2), "{format:?}");
    }
}

#[test]
fn transparency_survives_the_conversion() {
    let img = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(16, 16, |x, _| Rgba([120, 180, 90, x as u8 * 17])));
    let out = decode(&encode_with_icc(&img, F::Png, glint_color::adobe_rgb())).unwrap();
    assert!(out.converted);
    assert!((0..16).all(|x| out.image.pixel(x, 5)[3] == x as u8 * 17));
}

/// The Adobe RGB profile with the sRGB primaries and curve patched in.
fn srgb_icc() -> Vec<u8> {
    let mut icc = glint_color::adobe_rgb().to_vec();
    let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    let curve = icc.len() as u32;
    icc.extend(b"para\0\0\0\0\0\x03\0\0");
    icc.extend([2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045].iter().flat_map(|&v| fixed(v)));
    let count = u32::from_be_bytes(icc[128..132].try_into().unwrap()) as usize;
    for at in (0..count).map(|i| 132 + i * 12) {
        let data = u32::from_be_bytes(icc[at + 4..at + 8].try_into().unwrap()) as usize;
        let xyz = match &icc[at..at + 4] {
            b"rXYZ" => [0.4361, 0.2225, 0.0139],
            b"gXYZ" => [0.3851, 0.7169, 0.0971],
            b"bXYZ" => [0.1431, 0.0606, 0.7141],
            b"rTRC" | b"gTRC" | b"bTRC" => {
                icc[at + 4..at + 8].copy_from_slice(&curve.to_be_bytes());
                icc[at + 8..at + 12].copy_from_slice(&32u32.to_be_bytes());
                continue;
            }
            _ => continue,
        };
        for (i, v) in xyz.into_iter().enumerate() {
            icc[data + 8 + i * 4..][..4].copy_from_slice(&fixed(v));
        }
    }
    let len = icc.len() as u32;
    icc[..4].copy_from_slice(&len.to_be_bytes());
    icc
}

#[test]
fn srgb_and_unusable_profiles_change_nothing() {
    let img = gradient(64, 48);
    let mut cmyk = glint_color::adobe_rgb().to_vec();
    cmyk[16..20].copy_from_slice(b"CMYK");
    for format in [F::Jpeg, F::Png] {
        let plain = |icc: Option<&[u8]>| {
            let bytes = match (icc, format) {
                (Some(icc), _) => encode_with_icc(&img, format, icc),
                (None, F::Jpeg) => encode_with_icc(&img, format, &[]),
                (None, _) => encode(&img, format),
            };
            decode(&bytes).unwrap()
        };
        let untagged = plain(None);
        assert_eq!((&untagged.profile, untagged.converted), (&None, false));
        let tagged = plain(Some(&srgb_icc()));
        assert_eq!((&tagged.profile, tagged.converted), (&None, false));
        assert!(tagged.image == untagged.image);
        let foreign = plain(Some(&cmyk));
        assert_eq!((foreign.profile.as_deref(), foreign.converted), (Some("Adobe RGB (1998)"), false));
        assert!(foreign.image == untagged.image);
        let garbage = plain(Some(&[7; 500]));
        assert_eq!((&garbage.profile, garbage.converted), (&None, false));
        assert!(garbage.image == untagged.image);
    }
}

#[test]
fn a_profile_split_over_jpeg_segments_is_joined() {
    let mut icc = glint_color::adobe_rgb().to_vec();
    icc.resize(150_000, 0);
    let len = icc.len() as u32;
    icc[..4].copy_from_slice(&len.to_be_bytes());
    let bytes = encode_with_icc(&gradient(64, 48), F::Jpeg, &icc);
    assert!(bytes.windows(12).filter(|w| w == b"ICC_PROFILE\0").count() > 1);
    assert!(decode(&bytes).unwrap().converted);
}

/// EXIF block with ColorSpace and an interoperability index.
fn color_space_exif(space: u16, index: &[u8; 4]) -> Vec<u8> {
    let mut exif = b"MM\0*\0\0\0\x08".to_vec();
    let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &count.to_be_bytes(), &value].concat()
    };
    exif.extend([0, 1]);
    exif.extend(entry(0x8769, 4, 1, 26u32.to_be_bytes()));
    exif.extend([0; 4]);
    exif.extend([0, 2]);
    exif.extend(entry(0xa001, 3, 1, [space.to_be_bytes()[0], space.to_be_bytes()[1], 0, 0]));
    exif.extend(entry(0xa005, 4, 1, 56u32.to_be_bytes()));
    exif.extend([0; 4]);
    exif.extend([0, 1]);
    exif.extend(entry(1, 2, 4, *index));
    exif.extend([0; 4]);
    exif
}

#[test]
fn adobe_rgb_claimed_only_in_exif_is_honoured() {
    let img = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32, 32, Rgb([120, 180, 90])));
    let with_exif = |exif: Vec<u8>| {
        let mut out = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        image::ImageEncoder::set_exif_metadata(&mut encoder, exif).unwrap();
        img.write_with_encoder(encoder).unwrap();
        out
    };
    for (space, index, adobe) in
        [(2, b"R98\0", true), (0xffff, b"R03\0", true), (0xffff, b"R98\0", false), (1, b"R03\0", false)]
    {
        let bytes = with_exif(color_space_exif(space, index));
        let generic = decode_generic(&bytes, ImageFormat::Jpeg, &DecodeOptions::default()).unwrap();
        for out in [decode(&bytes).unwrap(), generic] {
            assert_eq!(out.converted, adobe, "{space:#x}");
            assert_eq!(out.profile.is_some(), adobe, "{space:#x}");
        }
    }
    let exif = color_space_exif(0xffff, b"R03\0");
    for cut in 0..exif.len() {
        let _ = color::Profile::from_exif(&exif[..cut]);
    }
}

/// A 2x2 grey picture with alpha, as an uncompressed TIFF: a layout the general TIFF reader turns down.
const GREY_ALPHA_TIFF: &[u8] = &[73, 73, 42, 0, 8, 0, 0, 0, 11, 0, 0, 1, 4, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 1, 4, 0, 1, 0, 0, 0, 2, 0, 0, 0, 2, 1, 3, 0, 2, 0, 0, 0, 8, 0, 8, 0, 3, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 6, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 17, 1, 4, 0, 1, 0, 0, 0, 146, 0, 0, 0, 21, 1, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0, 22, 1, 4, 0, 1, 0, 0, 0, 2, 0, 0, 0, 23, 1, 4, 0, 1, 0, 0, 0, 8, 0, 0, 0, 28, 1, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 82, 1, 3, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 255, 100, 128, 200, 0, 255, 255];

#[test]
fn tiff_layouts_the_general_reader_refuses_still_open() {
    let decoded = decode_bytes(GREY_ALPHA_TIFF, &DecodeOptions::default()).unwrap();
    assert_eq!(decoded.format, ImageFormat::Tiff);
    assert_eq!(decoded.original_size, (2, 2));
    assert_eq!(decoded.image.pixels, [0, 0, 0, 255, 100, 100, 100, 128, 200, 200, 200, 0, 255, 255, 255, 255]);
}
