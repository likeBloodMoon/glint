#[cfg(not(windows))]
mod elsewhere {
    use crate::*;
    use glint_core::GlintError;

    #[test]
    fn everything_reports_unsupported() {
        let path = Path::new("photo.heic");
        assert!(!available());
        assert!(extensions().is_empty());
        assert!(matches!(decode_file(path, None), Err(GlintError::Unsupported(_))));
        assert!(matches!(decode_bytes(b"x", Some(10)), Err(GlintError::Unsupported(_))));
        assert!(matches!(probe_file(path), Err(GlintError::Unsupported(_))));
    }
}

#[cfg(windows)]
mod on_windows {
    use crate::wic::{check_size, fit, parse_extensions, pending_orientation};
    use crate::*;
    use glint_core::{GlintError, Orientation};
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
    use std::io::Cursor;
    use std::path::PathBuf;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    fn encode(img: impl Into<DynamicImage>, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.into().write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn reference(bytes: &[u8]) -> ImageData {
        let img = image::load_from_memory(bytes).unwrap().to_rgba8();
        ImageData::from_rgba(img.width(), img.height(), img.into_raw()).unwrap()
    }

    fn gradient(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, 90]))
    }

    fn alpha_png() -> Vec<u8> {
        let img = RgbaImage::from_fn(37, 23, |x, y| Rgba([x as u8 * 6, y as u8 * 11, 200, (x * y % 256) as u8]));
        encode(img, ImageFormat::Png)
    }

    fn assert_close(a: &ImageData, b: &ImageData, tolerance: u8) {
        assert_eq!(a.size(), b.size());
        let worst = a.pixels.iter().zip(&b.pixels).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= tolerance, "worst difference {worst}");
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("glint-wic-{}-{name}", std::process::id()));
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
    fn lossless_formats_match_exactly() {
        let dir = TempDir::new("lossless");
        for (name, bytes) in [("a 1.png", alpha_png()), ("b.bmp", encode(gradient(41, 19), ImageFormat::Bmp))] {
            let expected = reference(&bytes);
            let path = dir.write(name, &bytes);
            for got in [decode_bytes(&bytes, None).unwrap(), decode_file(&path, None).unwrap()] {
                assert_eq!(got.image.size(), expected.size());
                assert!(got.image == expected, "{name}");
                assert_eq!(got.original_size, expected.size());
                assert!(!got.codec.is_empty());
            }
            assert_eq!(probe_file(&path).unwrap(), expected.size());
        }
    }

    #[test]
    fn jpeg_matches_closely() {
        let bytes = encode(gradient(64, 48), ImageFormat::Jpeg);
        let got = decode_bytes(&bytes, None).unwrap();
        assert_close(&got.image, &reference(&bytes), 6);
        assert!(got.codec.to_lowercase().contains("jpeg"), "{}", got.codec);
    }

    #[test]
    fn scaling_keeps_aspect_and_colour() {
        let bytes = encode(gradient(400, 200), ImageFormat::Png);
        let got = decode_bytes(&bytes, Some(100)).unwrap();
        assert_eq!(got.image.size(), (100, 50));
        assert_eq!(got.original_size, (400, 200));
        assert_close(&got.image, &decode_bytes(&encode(gradient(100, 50), ImageFormat::Png), None).unwrap().image, 8);
        assert_eq!(decode_bytes(&bytes, Some(4000)).unwrap().image.size(), (400, 200));
    }

    #[test]
    fn scaling_returns_straight_alpha() {
        let bytes = encode(RgbaImage::from_pixel(64, 32, Rgba([200, 100, 40, 128])), ImageFormat::Png);
        let got = decode_bytes(&bytes, Some(16)).unwrap().image;
        assert_close(&got, &ImageData::filled(16, 8, [200, 100, 40, 128]), 2);
    }

    fn jpeg_with_orientation(img: RgbImage, orientation: u8) -> Vec<u8> {
        let jpeg = encode(img, ImageFormat::Jpeg);
        let mut app1 = vec![0xff, 0xe1, 0, 34];
        app1.extend_from_slice(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
        app1.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0]);
        [&jpeg[..2], &app1, &jpeg[2..]].concat()
    }

    /// 4x2 grey TIFF holding 0, 10, .. 70, marked "rotate 90 clockwise to view".
    fn turned_tiff() -> Vec<u8> {
        let short = |tag: u16, value: u32| (tag, 3u16, value);
        let tags = [
            short(256, 4),
            short(257, 2),
            short(258, 8),
            short(259, 1),
            short(262, 1),
            (273, 4, 134),
            short(274, 6),
            short(277, 1),
            short(278, 2),
            (279, 4, 8),
        ];
        let mut out = b"II*\0\x08\0\0\0\x0a\0".to_vec();
        for (tag, kind, value) in tags {
            out.extend(tag.to_le_bytes());
            out.extend(kind.to_le_bytes());
            out.extend(1u32.to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend([0; 4]);
        assert_eq!(out.len(), 134);
        out.extend([0, 10, 20, 30, 40, 50, 60, 70]);
        out
    }

    #[test]
    fn tiff_orientation_is_applied() {
        let bytes = turned_tiff();
        let got = decode_bytes(&bytes, None).unwrap();
        assert_eq!((got.image.size(), got.original_size), ((2, 4), (2, 4)));
        let grey: Vec<u8> = got.image.pixels.chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(grey, [40, 0, 50, 10, 60, 20, 70, 30]);

        let small = decode_bytes(&bytes, Some(2)).unwrap();
        assert_eq!((small.image.size(), small.original_size), ((1, 2), (2, 4)));
        let dir = TempDir::new("orientation");
        assert_eq!(probe_file(&dir.write("turned.tif", &bytes)).unwrap(), (2, 4));
    }

    #[test]
    fn jpeg_exif_orientation_is_applied() {
        let img = RgbImage::from_fn(64, 32, |x, _| if x < 32 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) });
        let got = decode_bytes(&jpeg_with_orientation(img, 6), None).unwrap();
        // Wine's JPEG decoder exposes no metadata, so there it can only be checked that the file still opens.
        if std::env::var_os("WINEPREFIX").is_some() {
            assert_eq!(got.image.size(), (64, 32));
            return;
        }
        assert_eq!((got.image.size(), got.original_size), ((32, 64), (32, 64)));
        let (top, bottom) = (got.image.pixel(16, 8), got.image.pixel(16, 56));
        assert!(top[0] > 240 && top[2] < 15, "{top:?}");
        assert!(bottom[2] > 240 && bottom[0] < 15, "{bottom:?}");
    }

    #[test]
    fn orientation_is_not_applied_twice() {
        let turned = || Orientation::Rotate90;
        assert_eq!(pending_orientation(&GUID_ContainerFormatJpeg, (30, 40), turned), Orientation::Rotate90);
        assert_eq!(pending_orientation(&GUID_ContainerFormatHeif, (40, 30), turned), Orientation::Normal);
        assert_eq!(pending_orientation(&GUID_ContainerFormatRaw, (40, 30), turned), Orientation::Rotate90);
        assert_eq!(pending_orientation(&GUID_ContainerFormatRaw, (30, 40), turned), Orientation::Normal);
    }

    #[test]
    fn bad_input_gives_readable_errors() {
        let garbage = [0x5a; 300];
        let dir = TempDir::new("bad");
        for result in [decode_bytes(&garbage, None), decode_file(&dir.write("x.heic", &garbage), None)] {
            let Err(GlintError::Unsupported(message)) = result else { panic!("{result:?}") };
            assert_eq!(message, "Windows has no codec installed for this file");
        }
        assert!(decode_bytes(&[], None).is_err());
        // Windows' own PNG codec shows what it can of a cut-off file where others refuse it: either is fine,
        // as long as nothing crashes and the picture has the size the header promised.
        if let Ok(partial) = decode_bytes(&alpha_png()[..60], None) {
            assert_eq!(partial.original_size, (37, 23));
        }
        let missing = probe_file(&dir.0.join("missing.png"));
        assert!(matches!(&missing, Err(GlintError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound), "{missing:?}");
    }

    #[test]
    fn paths_past_max_path_open() {
        let dir = TempDir::new("long");
        let deep = dir.0.join("d".repeat(120)).join("e".repeat(120));
        std::fs::create_dir_all(&deep).unwrap();
        let path = deep.join("photo.png");
        std::fs::write(&path, alpha_png()).unwrap();
        assert_eq!(probe_file(&path).unwrap(), (37, 23));
    }

    #[test]
    fn lists_installed_extensions() {
        let found = extensions();
        for ext in ["png", "jpg", "bmp"] {
            assert!(found.iter().any(|e| e == ext), "{ext} missing from {found:?}");
        }
        assert!(found.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(parse_extensions(".JPG, .jpe;,heic").collect::<Vec<_>>(), ["jpg", "jpe", "heic"]);
    }

    #[test]
    fn works_from_many_threads_and_from_an_sta() {
        let bytes = alpha_png();
        let expected = reference(&bytes);
        std::thread::scope(|s| {
            for sta in [false, false, false, true] {
                let (bytes, expected) = (&bytes, &expected);
                s.spawn(move || {
                    let entered = sta && unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
                    for _ in 0..10 {
                        assert!(decode_bytes(bytes, None).unwrap().image == *expected);
                    }
                    if entered {
                        unsafe { CoUninitialize() }
                    }
                });
            }
        });
    }

    #[test]
    fn size_limits() {
        assert!(check_size(32_768, 30_000).is_ok());
        for (w, h) in [(32_769, 1), (1, 32_769), (32_768, 32_768)] {
            assert!(matches!(check_size(w, h), Err(GlintError::Unsupported(_))));
        }
        assert!(check_size(0, 5).is_err());
        assert_eq!(fit((3000, 1), Some(100)), (100, 1));
        assert_eq!(fit((200, 400), Some(0)), (1, 1));
        assert_eq!(fit((200, 400), None), (200, 400));
    }
}
