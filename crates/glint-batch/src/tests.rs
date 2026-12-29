use super::*;
use image::{Rgba, RgbaImage};
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("glint-batch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// A gradient saved in the format of the extension.
    fn picture(&self, name: &str, w: u32, h: u32, alpha: u8) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let img = RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 3) as u8, (y * 5) as u8, 90, alpha]));
        if alpha == 255 {
            image::DynamicImage::ImageRgba8(img).into_rgb8().save(&path).unwrap();
        } else {
            img.save(&path).unwrap();
        }
        path
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.0.join(folder)).unwrap();
        let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn go(sources: &[PathBuf], job: &Job) -> Report {
    run(sources, job, 2, &|_, _| true)
}

/// Runs the job, which must convert everything, and returns the file names written.
fn written(sources: &[PathBuf], job: &Job) -> Vec<String> {
    let report = go(sources, job);
    assert_eq!((report.skipped, &report.failed), (0, &vec![]));
    assert_eq!(report.written.len(), sources.len());
    report.written.iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_owned()).collect()
}

fn named(name: &str) -> Job {
    Job { name: name.to_owned(), ..Job::default() }
}

fn targets(sources: &[PathBuf], job: &Job) -> Vec<String> {
    plan(sources, job).iter().map(|p| p.target.file_name().unwrap().to_str().unwrap().to_owned()).collect()
}

/// The smallest useful EXIF block: camera make and orientation.
fn exif(orientation: u8) -> Vec<u8> {
    let mut b = b"II*\0\x08\0\0\0\x02\0".to_vec();
    b.extend(b"\x0F\x01\x02\0\x04\0\0\0Cam\0");
    b.extend([0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]);
    b.extend([0; 4]);
    b
}

fn add_exif(jpeg: &Path, orientation: u8) {
    let exif = exif(orientation);
    let bytes = fs::read(jpeg).unwrap();
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend((exif.len() as u16 + 8).to_be_bytes());
    out.extend(b"Exif\0\0");
    out.extend(exif);
    out.extend(&bytes[2..]);
    fs::write(jpeg, out).unwrap();
}

#[test]
fn every_format_and_size() {
    let dir = TempDir::new("matrix");
    let sources = [dir.picture("a.png", 60, 40, 255), dir.picture("b.jpg", 40, 60, 255)];
    let sizes = [
        (Size::Keep, (60, 40)),
        (Size::LongSide(30), (30, 20)),
        (Size::LongSide(500), (60, 40)),
        (Size::Percent(50), (30, 20)),
        (Size::Percent(200), (120, 80)),
        (Size::Within(500, 20), (30, 20)),
        (Size::Within(500, 500), (60, 40)),
    ];
    for format in Format::ALL {
        for (n, (size, (w, h))) in sizes.into_iter().enumerate() {
            let folder = format!("{}-{n}", format.label());
            let job = Job { format, size, destination: Destination::Subfolder(folder.clone()), ..Job::default() };
            validate(&sources, &job).unwrap();
            let report = go(&sources, &job);
            assert_eq!((report.written.len(), &report.failed), (2, &vec![]), "{job:?}");
            for (source, path) in sources.iter().zip(&report.written) {
                let kept = if source == &sources[0] { ImageFormat::Png } else { ImageFormat::Jpeg };
                let expected = match format {
                    Format::Keep => kept,
                    Format::Jpeg => ImageFormat::Jpeg,
                    Format::Png => ImageFormat::Png,
                    Format::WebP => ImageFormat::WebP,
                    Format::Bmp => ImageFormat::Bmp,
                    Format::Tiff => ImageFormat::Tiff,
                };
                let out = glint_decode::decode_file(path, &Default::default()).unwrap();
                let size = match (source == &sources[0], size) {
                    (true, _) => (w, h),
                    (false, Size::Within(500, 20)) => (13, 20),
                    (false, _) => (h, w),
                };
                assert_eq!((out.format, out.image.size()), (expected, size), "{job:?}");
                assert_eq!(ImageFormat::from_path(path), expected);
            }
        }
    }
}

#[test]
fn unchanged_pictures_are_copied_byte_for_byte() {
    let dir = TempDir::new("copy");
    let sources = [dir.picture("a.png", 60, 40, 255), dir.picture("B.JPEG", 40, 60, 255)];
    add_exif(&sources[1], 6);
    for size in [Size::Keep, Size::LongSide(60), Size::Within(60, 60), Size::Percent(100)] {
        for name in ["{name}", "{name}-{w}x{h}"] {
            let report = go(&sources, &Job { size, ..named(name) });
            for (source, path) in sources.iter().zip(&report.written) {
                assert!(fs::read(source).unwrap() == fs::read(path).unwrap(), "{size:?}");
            }
        }
    }
    assert!(dir.names("Converted").contains(&"B.JPEG".to_owned()), "keeps its own spelling of the extension");
    assert!(dir.names("Converted").contains(&"B-60x40.JPEG".to_owned()), "upright size");
    let job = Job { format: Format::Jpeg, destination: Destination::Subfolder("j".into()), ..Job::default() };
    let report = go(&sources[1..], &job);
    assert!(fs::read(&sources[1]).unwrap() == fs::read(&report.written[0]).unwrap(), "already a JPEG");
}

#[test]
fn a_picture_on_its_side_is_measured_upright() {
    let dir = TempDir::new("upright");
    let source = [dir.picture("a.jpg", 60, 40, 255)];
    add_exif(&source[0], 6);
    let report = go(&source, &Job { size: Size::Within(40, 40), ..Job::default() });
    let out = glint_decode::decode_file(&report.written[0], &Default::default()).unwrap();
    assert_eq!((out.image.size(), out.orientation), ((27, 40), glint_core::Orientation::Normal));
    let report = go(&source, &Job { size: Size::Within(60, 40), ..named("b") });
    let out = glint_decode::decode_file(&report.written[0], &Default::default()).unwrap();
    assert_eq!(out.image.size(), (27, 40), "stored 60 x 40 fits, but upright it does not");
}

#[test]
fn metadata_is_kept_or_dropped() {
    let dir = TempDir::new("exif");
    let source = [dir.picture("a.jpg", 60, 40, 255)];
    add_exif(&source[0], 1);
    let has_make = |path: &Path| fs::read(path).unwrap().windows(4).any(|w| w == b"Cam\0");
    assert!(has_make(&source[0]));
    for keep_metadata in [true, false] {
        for size in [Size::Keep, Size::LongSide(30)] {
            for format in [Format::Keep, Format::Jpeg, Format::Png, Format::WebP] {
                let report = go(&source, &Job { keep_metadata, size, format, ..Job::default() });
                assert_eq!(has_make(&report.written[0]), keep_metadata, "{size:?} {format:?}");
            }
        }
    }
}

#[test]
fn names_follow_the_pattern() {
    let dir = TempDir::new("pattern");
    let sources = [dir.picture("x.png", 6, 4, 255), dir.picture("y.png", 8, 4, 255), dir.picture("z.png", 9, 4, 255)];
    assert_eq!(targets(&sources, &named("{name}")), ["x.png", "y.png", "z.png"]);
    assert_eq!(targets(&sources, &named("trip-{n}")), ["trip-1.png", "trip-2.png", "trip-3.png"]);
    let job = Job { start_number: 9, format: Format::Jpeg, ..named("{n:3} {name}") };
    assert_eq!(targets(&sources, &job), ["009 x.jpg", "010 y.jpg", "011 z.jpg"]);
    assert_eq!(targets(&sources, &named("same")), ["same.png", "same (2).png", "same (3).png"]);
    assert_eq!(targets(&sources, &named("{name}_{w}x{h}"))[0], "x_{w}x{h}.png");
    assert!(!dir.path("Converted").exists(), "planning writes nothing");

    assert_eq!(written(&sources, &job), ["009 x.jpg", "010 y.jpg", "011 z.jpg"]);
    assert_eq!(written(&sources, &named("{name}_{w}x{h}")), ["x_6x4.png", "y_8x4.png", "z_9x4.png"]);
    let sized = Job { size: Size::Percent(200), ..named("{w}") };
    assert_eq!(written(&sources, &sized), ["12.png", "16.png", "18.png"]);
}

#[test]
fn patterns_are_parsed_once() {
    let source = Path::new("a/{n}.jpg");
    let expand = |p: &str| names::expand(&names::parse(p), source, 7, Some((3, 2)));
    assert_eq!(expand("{name}-{n:2}"), "{n}-07", "a placeholder in the original name is just text");
    assert_eq!(expand("{h}{w}}"), "23}");
    for unknown in ["{date}", "{n:0}", "{n:99}", "{n:x}", "{", "a{name"] {
        assert_eq!(expand(unknown), unknown);
        assert!(validate(&[source.to_path_buf()], &named(unknown)).is_err(), "{unknown}");
    }
}

#[test]
fn clashes_inside_the_batch_are_numbered() {
    let dir = TempDir::new("clash");
    let sources = [
        dir.picture("one/a.png", 6, 4, 255),
        dir.picture("two/A.png", 8, 4, 255),
        dir.picture("two/a.jpg", 9, 4, 255),
    ];
    for conflict in [Conflict::Number, Conflict::Overwrite, Conflict::Skip] {
        let folder = dir.path(&format!("{conflict:?}"));
        let job = Job { format: Format::Png, conflict, destination: Destination::Folder(folder), ..Job::default() };
        assert_eq!(targets(&sources, &job), ["a.png", "A (2).png", "a (3).png"]);
        assert_eq!(written(&sources, &job), ["a.png", "A (2).png", "a (3).png"]);
    }
}

#[test]
fn existing_files() {
    let dir = TempDir::new("existing");
    let sources = [dir.picture("a.png", 6, 4, 255), dir.picture("b.png", 6, 4, 255)];
    fs::create_dir(dir.path("Converted")).unwrap();
    let old = dir.path("Converted/a.png");
    let with = |conflict| Job { conflict, ..Job::default() };
    fs::write(&old, b"old").unwrap();
    assert_eq!(written(&sources, &with(Conflict::Number)), ["a (2).png", "b.png"]);
    assert_eq!(fs::read(&old).unwrap(), b"old");

    let report = go(&sources, &with(Conflict::Skip));
    assert_eq!((report.written.len(), report.skipped, report.failed.len()), (0, 2, 0));
    assert_eq!(fs::read(&old).unwrap(), b"old");

    assert_eq!(written(&sources, &with(Conflict::Overwrite)), ["a.png", "b.png"]);
    assert!(fs::read(&old).unwrap() == fs::read(&sources[0]).unwrap());
    assert_eq!(dir.names("Converted"), ["a (2).png", "a.png", "b.png"], "no temporary files left");
}

#[test]
fn converting_in_place() {
    let dir = TempDir::new("place");
    let sources = [dir.picture("big.png", 60, 40, 255), dir.picture("small.png", 6, 4, 255)];
    let small = fs::read(&sources[1]).unwrap();
    let job = |conflict| Job {
        size: Size::LongSide(30),
        // The same folder by another name.
        destination: Destination::Folder(dir.path("../").join(dir.0.file_name().unwrap())),
        conflict,
        ..Job::default()
    };
    let report = go(&sources, &job(Conflict::Skip));
    assert_eq!((report.written.len(), report.skipped), (0, 2));
    let report = go(&sources, &job(Conflict::Overwrite));
    assert_eq!((report.written.len(), report.skipped, report.failed.len()), (1, 1, 0));
    assert_eq!(image::image_dimensions(&sources[0]).unwrap(), (30, 20));
    assert!(fs::read(&sources[1]).unwrap() == small);
    assert_eq!(dir.names(""), ["big.png", "small.png"]);
    assert_eq!(written(&sources, &job(Conflict::Number)), ["big (2).png", "small (2).png"]);
}

#[test]
fn renumbering_in_place_never_replaces_another_source() {
    let dir = TempDir::new("shift");
    let sources = [dir.picture("1.png", 6, 4, 255), dir.picture("2.png", 8, 4, 255), dir.picture("3.png", 9, 4, 255)];
    let before: Vec<_> = sources.iter().map(|s| fs::read(s).unwrap()).collect();
    let job = Job {
        destination: Destination::SameFolder,
        conflict: Conflict::Overwrite,
        start_number: 2,
        ..named("{n}")
    };
    assert_eq!(written(&sources, &job), ["2 (2).png", "3 (2).png", "4.png"]);
    assert!(sources.iter().zip(before).all(|(s, old)| fs::read(s).unwrap() == old));
}

#[test]
fn formats_glint_cannot_write_become_jpeg_or_png() {
    let dir = TempDir::new("fallback");
    let opaque = dir.picture("opaque.tga", 20, 10, 255);
    let clear = dir.picture("clear.tga", 20, 10, 100);
    let sources = [opaque, clear];
    assert_eq!(targets(&sources, &Job::default()), ["opaque.png", "clear.png"], "a guess");
    assert_eq!(written(&sources, &Job::default()), ["opaque.jpg", "clear.png"]);
}

#[test]
fn transparency_becomes_white_in_a_jpeg() {
    let dir = TempDir::new("alpha");
    let source = [dir.picture("a.png", 20, 20, 0)];
    let job = Job { format: Format::Jpeg, jpeg_quality: 100, ..Job::default() };
    let report = go(&source, &job);
    let out = image::open(&report.written[0]).unwrap().into_rgb8();
    assert!(out.pixels().all(|p| p.0.iter().all(|&c| c >= 250)));
}

#[test]
fn a_broken_file_does_not_stop_the_others() {
    let dir = TempDir::new("broken");
    let bad = dir.path("bad.png");
    fs::write(&bad, b"not a picture").unwrap();
    let missing = dir.path("missing.jpg");
    let sources = [bad.clone(), dir.picture("a.png", 6, 4, 255), missing.clone(), dir.picture("b.png", 6, 4, 255)];
    for format in [Format::Keep, Format::Jpeg] {
        let report = go(&sources, &Job { format, conflict: Conflict::Overwrite, ..Job::default() });
        assert_eq!(report.written.len(), 2);
        assert_eq!(report.failed.iter().map(|f| &f.0).collect::<Vec<_>>(), [&bad, &missing]);
        assert!(report.failed.iter().all(|f| !f.1.is_empty()));
    }
    assert_eq!(dir.names("Converted"), ["a.jpg", "a.png", "b.jpg", "b.png"]);
}

#[test]
fn absurd_enlargements_fail_cleanly() {
    let dir = TempDir::new("huge");
    let source = [dir.picture("a.png", 4000, 1, 255)];
    let report = go(&source, &Job { size: Size::Percent(1000), ..Job::default() });
    assert_eq!((report.written.len(), report.failed.len()), (0, 1));
}

#[test]
fn progress_counts_up_and_can_cancel() {
    let dir = TempDir::new("cancel");
    let sources: Vec<_> = (0..12).map(|n| dir.picture(&format!("{n}.png"), 6, 4, 255)).collect();
    let seen = Mutex::new(Vec::new());
    let report = run(&sources, &Job::default(), 3, &|done, total| {
        seen.lock().unwrap().push((done, total));
        true
    });
    assert_eq!(report.written.len(), 12);
    assert_eq!(*seen.lock().unwrap(), (1..=12).map(|n| (n, 12)).collect::<Vec<_>>());

    let calls = AtomicUsize::new(0);
    let job = Job { destination: Destination::Subfolder("cut".into()), ..Job::default() };
    let report = run(&sources, &job, 2, &|_, _| {
        calls.fetch_add(1, Ordering::Relaxed);
        false
    });
    let done = report.written.len();
    assert!((1..=2).contains(&done) && calls.into_inner() == done, "{done}");
    assert_eq!(dir.names("cut").len(), done);
    assert_eq!(run(&[], &job, 0, &|_, _| true), Report::default());
}

#[test]
fn ratings_travel_along() {
    let dir = TempDir::new("rating");
    let source = [dir.picture("a.png", 60, 40, 255)];
    let stars = |path: &Path| glint_xmp::read(path).rating;
    let sidecar = dir.path("a.xmp");
    glint_xmp::write(&source[0], glint_xmp::Mark { rating: 4, rejected: false }).unwrap();
    let own = fs::read_to_string(&sidecar).unwrap();
    fs::write(&sidecar, own.replace("xmp:Rating", "xmp:Label=\"Secret\" xmp:Rating")).unwrap();
    for (keep_metadata, folder) in [(true, "kept"), (false, "bare")] {
        let destination = Destination::Subfolder(folder.into());
        let report = go(&source, &Job { format: Format::Jpeg, keep_metadata, destination, ..named("new") });
        assert_eq!(report.written, [dir.path(folder).join("new.jpg")]);
        assert_eq!(stars(&report.written[0]), 4);
        let copied = fs::read_to_string(dir.path(folder).join("new.xmp")).unwrap();
        assert_eq!(copied.contains("Secret"), keep_metadata);
    }
}

#[test]
fn validation() {
    let dir = TempDir::new("validate");
    let sources = [dir.picture("a.jpg", 6, 4, 255), dir.picture("b.JPEG", 6, 4, 255)];
    let ok = |job: &Job| validate(&sources, job).is_ok();
    assert!(ok(&Job::default()) && validate(&[], &Job::default()).is_err());
    for name in ["", "  ", "a/b", "a\\b", "a:b", "a*", "a?", "\"a\"", "<a", "a>", "a|b", "a\tb", "con", "LPT1", "{x}"] {
        assert!(!ok(&named(name)), "{name:?}");
    }
    for name in ["{name}", "ő {n:3} ({w}x{h})", "console", "com10"] {
        assert!(ok(&named(name)), "{name:?}");
    }

    let same = Job { destination: Destination::SameFolder, ..Job::default() };
    for idle in [
        same.clone(),
        Job { conflict: Conflict::Overwrite, ..same.clone() },
        Job { size: Size::Percent(100), ..same.clone() },
        Job { format: Format::Jpeg, ..same.clone() },
    ] {
        assert!(!ok(&idle), "{idle:?}");
    }
    for useful in [
        Job { format: Format::Png, ..same.clone() },
        Job { size: Size::LongSide(5), ..same.clone() },
        Job { keep_metadata: false, ..same.clone() },
        Job { name: "{n}".into(), ..same.clone() },
    ] {
        assert!(ok(&useful), "{useful:?}");
    }

    for size in [Size::LongSide(0), Size::Percent(0), Size::Percent(1001), Size::Within(5, 0)] {
        assert!(!ok(&Job { size, ..Job::default() }), "{size:?}");
    }
    let to = |destination| Job { destination, ..Job::default() };
    for bad in ["", " ", "a/b", "..", "nul", "a.jpg"] {
        assert!(!ok(&to(Destination::Subfolder(bad.into()))), "{bad:?}");
    }
    assert!(ok(&to(Destination::Folder(dir.0.clone()))) && ok(&to(Destination::Folder(dir.path("new/deep")))));
    for bad in [PathBuf::new(), sources[0].clone(), sources[0].join("below")] {
        assert!(!ok(&to(Destination::Folder(bad.clone()))), "{bad:?}");
    }
}

#[test]
fn preview_shows_the_first_name() {
    let sources = ["/photos/IMG_0001.jpg", "/photos/IMG_0002.jpg"].map(PathBuf::from);
    let sep = std::path::MAIN_SEPARATOR;
    let job = named("holiday-{n:3}");
    assert_eq!(preview(&sources, &job), format!("IMG_0001.jpg -> Converted{sep}holiday-001.jpg"));
    let job = Job { destination: Destination::SameFolder, format: Format::WebP, ..job };
    assert_eq!(preview(&sources, &job), "IMG_0001.jpg -> holiday-001.webp");
    let job = Job { destination: Destination::Folder("/out/web".into()), ..job };
    assert_eq!(preview(&sources, &job), format!("IMG_0001.jpg -> web{sep}holiday-001.webp"));
    assert_eq!(preview(&[], &job), "");
}

#[test]
fn quality_matters_only_when_jpegs_are_written() {
    let one = |name: &str, format| writes_jpeg(&[PathBuf::from(name)], &Job { format, ..Job::default() });
    assert!(one("a.png", Format::Jpeg) && one("a.jpg", Format::Keep) && one("a.heic", Format::Keep));
    assert!(!one("a.png", Format::Keep) && !one("a.jpg", Format::Png));
}
