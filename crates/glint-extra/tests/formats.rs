use flate2::{write::GzEncoder, Compression};
use glint_core::{GlintError, ImageData, ImageFormat};
use glint_extra::{decode, probe, sniff};
use std::io::Write;
use zune_core::bit_depth::BitDepth;
use zune_core::colorspace::{ColorCharacteristics, ColorSpace};
use zune_core::options::EncoderOptions;
use zune_jpegxl::JxlSimpleEncoder;

fn near(got: [u8; 4], want: [u8; 4], tolerance: u8) {
    assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= tolerance), "got {got:?}, want {want:?}");
}

/// Damaged input may still decode when only trailing bytes are missing, but never where `must_fail` says so.
fn check_prefixes(bytes: &[u8], format: ImageFormat, must_fail: usize) {
    let step = (bytes.len() / 300).max(1);
    for len in (0..bytes.len()).step_by(step) {
        let result = decode(&bytes[..len], format, None);
        assert!(len >= must_fail || result.is_err(), "{format:?}: {len} of {} bytes decoded", bytes.len());
        let _ = probe(&bytes[..len], format);
        sniff(&bytes[..len]);
    }
}

/// Flips bytes one at a time: any result is fine, a panic or abort is not.
fn check_corruption(bytes: &[u8], format: ImageFormat) {
    let step = (bytes.len() / 150).max(1);
    for i in (0..bytes.len()).step_by(step) {
        for flip in [0xff, 0x10] {
            let mut bad = bytes.to_vec();
            bad[i] ^= flip;
            let _ = decode(&bad, format, Some(64));
        }
    }
}

mod jxl {
    use super::*;

    const F: ImageFormat = ImageFormat::JpegXl;

    fn encode(data: &[u8], w: usize, h: usize, space: ColorSpace, depth: BitDepth) -> Vec<u8> {
        let mut out = Vec::new();
        JxlSimpleEncoder::new(data, EncoderOptions::new(w, h, space, depth)).encode(&mut out).unwrap();
        out
    }

    fn pattern(w: u32, h: u32) -> ImageData {
        let mut img = ImageData::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.set_pixel(x, y, [(x * 7) as u8, (y * 5) as u8, (x ^ y) as u8, (255 - x % 200) as u8]);
            }
        }
        img
    }

    #[test]
    fn lossless_rgba_is_exact() {
        for (w, h) in [(37, 23), (300, 280)] {
            let img = pattern(w, h);
            let file = encode(&img.pixels, w as usize, h as usize, ColorSpace::RGBA, BitDepth::Eight);
            assert_eq!(sniff(&file), Some(F));
            assert_eq!(probe(&file, F).unwrap(), (w, h));
            assert_eq!(decode(&file, F, None).unwrap(), img);
        }
    }

    #[test]
    fn rgb_gray_and_16_bit() {
        let rgb: Vec<u8> = (0..8 * 4 * 3).map(|i| (i * 2) as u8).collect();
        let img = decode(&encode(&rgb, 8, 4, ColorSpace::RGB, BitDepth::Eight), F, None).unwrap();
        assert_eq!(img.pixel(3, 1), [66, 68, 70, 255]);

        let gray: Vec<u8> = (0..32).map(|i| i * 8).collect();
        let img = decode(&encode(&gray, 8, 4, ColorSpace::Luma, BitDepth::Eight), F, None).unwrap();
        assert_eq!(img.pixel(5, 2), [168, 168, 168, 255]);

        let deep: Vec<u8> = (0..8 * 4 * 3u32).flat_map(|i| ((i * 257 * 2) as u16).to_ne_bytes()).collect();
        let img = decode(&encode(&deep, 8, 4, ColorSpace::RGB, BitDepth::Sixteen), F, None).unwrap();
        assert_eq!(img.pixel(3, 1), [66, 68, 70, 255]);
    }

    #[test]
    fn linear_light_is_converted_to_srgb() {
        let data = [55u8; 4 * 4 * 3];
        let mut encoder =
            JxlSimpleEncoder::new(&data, EncoderOptions::new(4, 4, ColorSpace::RGB, BitDepth::Eight));
        encoder.set_color_characteristics(ColorCharacteristics::Linear);
        let mut file = Vec::new();
        encoder.encode(&mut file).unwrap();
        // 55 / 255 linear is 128 in sRGB.
        near(decode(&file, F, None).unwrap().pixel(1, 1), [128, 128, 128, 255], 1);
    }

    #[test]
    fn orientation_is_applied() {
        let img = pattern(6, 4);
        // A non-default intensity target makes the encoder write the orientation field, at bit 44.
        let options = EncoderOptions::new(6, 4, ColorSpace::RGBA, BitDepth::Eight).set_intensity_target(300.0);
        let mut file = Vec::new();
        JxlSimpleEncoder::new(&img.pixels, options).encode(&mut file).unwrap();
        assert_eq!(decode(&file, F, None).unwrap(), img);
        file[5] |= 5 << 4;
        let turned = decode(&file, F, None).unwrap();
        assert_eq!(probe(&file, F).unwrap(), (4, 6));
        assert_eq!(turned.size(), (4, 6));
        assert_eq!(turned.pixel(3, 0), img.pixel(0, 0));
        assert_eq!(turned.pixel(0, 5), img.pixel(5, 3));
    }

    #[test]
    fn lossy_files_match_libjxl() {
        let quad = decode(include_bytes!("data/quad_lossy.jxl"), F, None).unwrap();
        assert_eq!(quad.size(), (64, 48));
        near(quad.pixel(8, 8), [200, 40, 40, 255], 2);
        near(quad.pixel(50, 8), [40, 180, 60, 255], 2);
        near(quad.pixel(8, 40), [30, 60, 210, 255], 2);
        assert_eq!(quad.pixel(50, 40)[3], 0);

        let ramp = decode(include_bytes!("data/gray_lossy.jxl"), F, None).unwrap();
        assert_eq!(ramp.size(), (64, 32));
        for x in 0..64 {
            let v = (x * 4) as u8;
            near(ramp.pixel(x, 20), [v, v, v, 255], 3);
        }
    }

    #[test]
    fn libjxl_samples() {
        let load = |file: &[u8]| {
            let img = decode(file, F, None).unwrap();
            assert_eq!(sniff(file), Some(F));
            assert_eq!(probe(file, F).unwrap(), img.size());
            img
        };
        let boxed = load(include_bytes!("data/square-extended-size-container.jxl"));
        assert_eq!(boxed, ImageData::filled(8, 8, [0, 0, 0, 255]));

        // HDR steps from black to white come out as a rising grey ramp inside the 8-bit range.
        let hdr = load(include_bytes!("data/pq_gradient.jxl"));
        assert_eq!(hdr.size(), (1088, 64));
        let steps: Vec<u8> = (0..16).map(|i| hdr.pixel(i * 68, 32)[1]).collect();
        assert!(steps.is_sorted() && steps[0] < 10 && steps[7] > 90 && steps[15] > 245, "{steps:?}");

        // The first frame of an animation whose frames are smaller than the canvas.
        let light = load(include_bytes!("data/cropped_traffic_light.jxl"));
        assert_eq!(light.size(), (50, 80));
        assert_eq!(light.pixel(0, 0), [255; 4]);
        assert_eq!(light.pixel(25, 40), [118, 118, 118, 255]);
        near(light.pixel(30, 23), [237, 27, 25, 255], 8);
    }

    #[test]
    fn max_dimension() {
        let flat = ImageData::filled(300, 100, [9, 99, 199, 255]);
        let file = encode(&flat.pixels, 300, 100, ColorSpace::RGBA, BitDepth::Eight);
        let small = decode(&file, F, Some(60)).unwrap();
        assert_eq!(small, ImageData::filled(60, 20, [9, 99, 199, 255]));
    }

    #[test]
    fn damaged_files() {
        let file = encode(&pattern(40, 30).pixels, 40, 30, ColorSpace::RGBA, BitDepth::Eight);
        check_prefixes(&file, F, file.len());
        check_corruption(&file, F);
        for file in [
            &include_bytes!("data/cropped_traffic_light.jxl")[..],
            include_bytes!("data/square-extended-size-container.jxl"),
        ] {
            check_prefixes(file, F, file.len() / 2);
            check_corruption(file, F);
        }
    }

    #[test]
    fn oversized_is_refused() {
        let mut file = encode(&[0; 12], 2, 2, ColorSpace::RGB, BitDepth::Eight);
        // Size header with 30-bit fields for 20000 x 20000, then default metadata.
        let bits: u128 = 0b110 | 19999 << 3 | 0b11 << 36 | 19999 << 38 | 0b11 << 68;
        file.truncate(2);
        file.extend_from_slice(&bits.to_le_bytes()[..9]);
        assert!(matches!(probe(&file, F), Err(GlintError::Unsupported(_))));
        assert!(matches!(decode(&file, F, Some(10)), Err(GlintError::Unsupported(_))));
    }
}

mod svg {
    use super::*;

    const F: ImageFormat = ImageFormat::Svg;
    const SCENE: &str = r##"<?xml version="1.0"?><!-- a > b --><!DOCTYPE svg [<!ENTITY c "#ff0000">]>
        <svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
        <defs><linearGradient id="g"><stop offset="0" stop-color="#000"/><stop offset="1" stop-color="#fff"/></linearGradient></defs>
        <rect x="10" y="10" width="40" height="40" fill="&c;"/>
        <circle cx="100" cy="50" r="20" fill="#0000ff" fill-opacity="0.5"/>
        <rect x="140" y="10" width="50" height="80" fill="url(#g)"/></svg>"##;

    fn gzip(text: &str) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(text.as_bytes()).unwrap();
        e.finish().unwrap()
    }

    fn doc(attrs: &str, body: &str) -> String {
        format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' {attrs}>{body}</svg>")
    }

    fn check_scene(img: &ImageData) {
        let at = |x: f32, y: f32| img.pixel((x / 200.0 * img.width as f32) as u32, (y / 100.0 * img.height as f32) as u32);
        assert_eq!(at(30.0, 30.0), [255, 0, 0, 255]);
        near(at(100.0, 50.0), [0, 0, 255, 128], 1);
        near(at(165.0, 50.0), [128, 128, 128, 255], 4);
        for (x, y) in [(0.0, 0.0), (199.0, 0.0), (0.0, 99.0), (199.0, 99.0)] {
            assert_eq!(at(x, y)[3], 0);
        }
    }

    #[test]
    fn renders_shapes() {
        let img = decode(SCENE.as_bytes(), F, None).unwrap();
        assert_eq!(img.size(), (2048, 1024));
        check_scene(&img);
        let small = decode(SCENE.as_bytes(), F, Some(400)).unwrap();
        assert_eq!(small.size(), (400, 200));
        check_scene(&small);
    }

    #[test]
    fn gzipped() {
        let file = gzip(SCENE);
        assert_eq!(sniff(&file), Some(F));
        assert_eq!(probe(&file, F).unwrap(), (2048, 1024));
        check_scene(&decode(&file, F, Some(500)).unwrap());
    }

    #[test]
    fn sizes() {
        let size = |attrs: &str| {
            let file = doc(attrs, "<rect width='50' height='25'/>");
            let probed = probe(file.as_bytes(), F).unwrap();
            assert_eq!(decode(file.as_bytes(), F, None).unwrap().size(), probed, "{attrs}");
            probed
        };
        assert_eq!(size("width='30' height='60'"), (1024, 2048));
        assert_eq!(size("viewBox='0 0 40 10'"), (2048, 512));
        assert_eq!(size("width='100%' height='100%' viewBox='0 0 40 10'"), (2048, 512));
        assert_eq!(size("width='3000' height='1500' viewBox='0 0 2 1'"), (3000, 1500));
        assert_eq!(size("width='100000' height='10'"), (8192, 1));
        assert_eq!(size(""), (2048, 1024));
    }

    #[test]
    fn text_uses_system_fonts() {
        let file = doc("width='200' height='50'", "<text x='5' y='40' font-size='40'>Glint</text>");
        let start = std::time::Instant::now();
        let img = decode(file.as_bytes(), F, Some(400)).unwrap();
        // A machine without fonts still gets a picture, only without the letters.
        println!("first SVG with text: {:?}, letters drawn: {}", start.elapsed(), img.pixels.iter().any(|&b| b != 0));
    }

    #[test]
    fn embedded_images_only() {
        let inner = doc("width='10' height='10'", "<rect width='10' height='10' fill='lime'/>").replace('<', "%3C");
        let file = doc("width='10' height='10'", &format!("<image width='10' height='10' xlink:href=\"data:image/svg+xml,{inner}\"/>"));
        assert_eq!(decode(file.as_bytes(), F, Some(20)).unwrap().pixel(10, 10), [0, 255, 0, 255]);

        let path = std::env::temp_dir().join(format!("glint-extra-{}.svg", std::process::id()));
        std::fs::write(&path, doc("width='10' height='10'", "<rect width='10' height='10'/>")).unwrap();
        let file = doc("width='10' height='10'", &format!("<image width='10' height='10' xlink:href='{}'/>", path.display()));
        let img = decode(file.as_bytes(), F, Some(20));
        std::fs::remove_file(&path).unwrap();
        assert!(img.unwrap().pixels.iter().all(|&b| b == 0));
    }

    #[test]
    fn hostile_nesting_is_an_error_or_a_picture() {
        let deep = format!("{}{}", "<g opacity='.5'>".repeat(900), "<rect width='9' height='9'/>");
        let file = doc("width='9' height='9'", &(deep + &"</g>".repeat(900)));
        assert!(matches!(decode(file.as_bytes(), F, None), Err(GlintError::Unsupported(_))));
        assert!(decode(file.as_bytes(), F, Some(16)).is_ok());

        let file = doc("width='9' height='9'", &("<g>".repeat(200_000) + &"</g>".repeat(200_000)));
        assert!(decode(file.as_bytes(), F, Some(16)).is_err());

        let recursive = "<g id='a'><use xlink:href='#a'/></g><pattern id='p' width='1' height='1'><rect width='9' height='9' fill='url(#p)'/></pattern><rect width='9' height='9' fill='url(#p)'/>";
        let _ = decode(doc("width='9' height='9'", recursive).as_bytes(), F, Some(16));

        let mut nested = doc("width='9' height='9'", "<rect width='9' height='9'/>");
        for _ in 0..12 {
            let escaped = nested.replace('%', "%25").replace('"', "%22").replace('<', "%3C");
            nested = doc("width='9' height='9'", &format!("<image width='9' height='9' xlink:href=\"data:image/svg+xml,{escaped}\"/>"));
        }
        assert!(decode(nested.as_bytes(), F, Some(16)).is_ok());
    }

    #[test]
    fn latin1_text() {
        let mut file = b"<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><title>".to_vec();
        file.extend_from_slice(b"Gr\xfc\xdfe</title><rect width='4' height='4' fill='red'/></svg>");
        assert_eq!(decode(&file, F, Some(4)).unwrap().pixel(2, 2), [255, 0, 0, 255]);
    }

    #[test]
    fn damaged_files() {
        check_prefixes(SCENE.as_bytes(), F, SCENE.len());
        let file = gzip(SCENE);
        check_prefixes(&file, F, file.len());
        check_corruption(SCENE.as_bytes(), F);
        check_corruption(&file, F);
    }
}

mod psd {
    use super::*;

    const F: ImageFormat = ImageFormat::Psd;

    #[derive(Clone)]
    struct Spec {
        version: u16,
        mode: u16,
        depth: u16,
        resources: Vec<u8>,
        layers: Vec<u8>,
        rle: bool,
    }

    const PLAIN: Spec = Spec { version: 1, mode: 3, depth: 8, resources: Vec::new(), layers: Vec::new(), rle: false };

    fn build(w: u32, h: u32, planes: &[Vec<u8>], spec: &Spec) -> Vec<u8> {
        let mut f = b"8BPS".to_vec();
        f.extend(spec.version.to_be_bytes());
        f.extend([0; 6]);
        f.extend((planes.len() as u16).to_be_bytes());
        f.extend(h.to_be_bytes());
        f.extend(w.to_be_bytes());
        f.extend(spec.depth.to_be_bytes());
        f.extend(spec.mode.to_be_bytes());
        for section in [&Vec::new(), &spec.resources, &spec.layers] {
            f.extend((section.len() as u32).to_be_bytes());
            f.extend(section);
        }
        f.extend([0, spec.rle as u8]);
        if spec.rle {
            for _ in 0..planes.len() * h as usize {
                f.extend((w as u16 + 1).to_be_bytes());
            }
        }
        for row in planes.iter().flat_map(|p| p.chunks(w as usize)) {
            if spec.rle {
                f.push(w as u8 - 1);
            }
            f.extend(row);
        }
        f
    }

    fn rgb() -> Vec<Vec<u8>> {
        vec![vec![255, 0, 0, 10, 20, 30], vec![0, 255, 0, 40, 50, 60], vec![0, 0, 255, 70, 80, 90]]
    }

    fn resource(id: u16, data: &[u8]) -> Vec<u8> {
        let mut r = b"8BIM".to_vec();
        r.extend(id.to_be_bytes());
        r.extend([0, 0]);
        r.extend((data.len() as u32).to_be_bytes());
        r.extend(data);
        r.resize(r.len().next_multiple_of(2), 0);
        r
    }

    #[test]
    fn raw_and_rle_rgb() {
        for rle in [false, true] {
            let file = build(3, 2, &rgb(), &Spec { rle, ..PLAIN });
            assert_eq!(sniff(&file), Some(F));
            assert_eq!(probe(&file, F).unwrap(), (3, 2));
            let img = decode(&file, F, None).unwrap();
            let want = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [10, 40, 70, 255], [20, 50, 80, 255], [30, 60, 90, 255]];
            assert_eq!(img.pixels, want.concat());
        }
    }

    #[test]
    fn grayscale() {
        for rle in [false, true] {
            let spec = Spec { mode: 1, rle, ..PLAIN };
            let img = decode(&build(2, 1, &[vec![7, 200]], &spec), F, None).unwrap();
            assert_eq!(img.pixels, [7, 7, 7, 255, 200, 200, 200, 255]);
            let img = decode(&build(2, 1, &[vec![7, 200], vec![255, 9]], &spec), F, None).unwrap();
            assert_eq!(img.pixels, [7, 7, 7, 255, 200, 200, 200, 9]);
        }
    }

    #[test]
    fn extra_channel_is_transparency_only_when_the_file_says_so() {
        let planes = [vec![255; 2], vec![127; 2], vec![127; 2], vec![128, 0]];
        let alpha = |spec: &Spec| decode(&build(2, 1, &planes, spec), F, None).unwrap();
        assert_eq!(alpha(&PLAIN).pixel(0, 0), [255, 127, 127, 128]);

        let selection = Spec { resources: resource(1006, b"\x05Alpha"), ..PLAIN };
        assert_eq!(alpha(&selection).pixel(1, 0), [255, 127, 127, 255]);

        let layered = |count: i16| {
            let mut layers = 2u32.to_be_bytes().to_vec();
            layers.extend(count.to_be_bytes());
            Spec { layers, ..PLAIN }
        };
        assert_eq!(alpha(&layered(1)).pixel(1, 0), [255, 127, 127, 255]);
        near(alpha(&layered(-1)).pixel(0, 0), [255, 0, 0, 128], 1);
        assert_eq!(alpha(&layered(-1)).pixel(1, 0)[3], 0);
    }

    #[test]
    fn max_dimension() {
        let planes = vec![vec![40; 100 * 50]; 3];
        assert_eq!(decode(&build(100, 50, &planes, &PLAIN), F, Some(10)).unwrap(), ImageData::filled(10, 5, [40, 40, 40, 255]));
    }

    #[test]
    fn unsupported_kinds() {
        let no_composite = Spec { resources: resource(1057, &[0, 0, 0, 1, 0]), ..PLAIN };
        for spec in [
            Spec { version: 2, ..PLAIN },
            Spec { mode: 4, ..PLAIN },
            Spec { mode: 2, ..PLAIN },
            Spec { depth: 16, ..PLAIN },
            no_composite,
        ] {
            let file = build(3, 2, &rgb(), &spec);
            assert!(matches!(decode(&file, F, None), Err(GlintError::Unsupported(_))));
            assert!(matches!(probe(&file, F), Err(GlintError::Unsupported(_))));
        }
        let mut huge = build(3, 2, &rgb(), &PLAIN);
        huge[14..22].copy_from_slice(&[0, 0, 0x75, 0x30, 0, 0, 0x75, 0x30]);
        assert!(matches!(decode(&huge, F, None), Err(GlintError::Unsupported(_))));
    }

    #[test]
    fn damaged_files() {
        for rle in [false, true] {
            let spec = Spec { rle, resources: resource(1057, &[0, 0, 0, 1, 1]), ..PLAIN };
            let file = build(3, 2, &rgb(), &spec);
            check_prefixes(&file, F, file.len());
            check_corruption(&file, F);
        }
    }
}

#[test]
fn sniff_negatives() {
    for bytes in [
        &b""[..],
        b"<",
        b"<?xml version='1.0'?><note>svg</note>",
        b"<!DOCTYPE html><html><body><svg></svg></body></html>",
        b"<svgfoo/>",
        b"<!-- <svg> -->",
        b"hello <svg>",
        b"\xff\xd8\xff\xe0",
        b"\x1f\x8b\x08\x00\x00",
        b"\x89PNG\r\n\x1a\n",
        &[0x5a; 300],
    ] {
        assert_eq!(sniff(bytes), None, "{:?}", String::from_utf8_lossy(bytes));
    }
    assert_eq!(sniff(b"\xef\xbb\xbf\n<svg:svg xmlns:svg='http://www.w3.org/2000/svg'>"), Some(ImageFormat::Svg));
    assert!(decode(b"", ImageFormat::Png, None).is_err());
}
