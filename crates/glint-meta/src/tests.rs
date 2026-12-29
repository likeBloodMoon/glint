use super::*;
use exif::experimental::Writer;
use exif::{Rational, SRational};

fn field(tag: Tag, value: Value) -> Field {
    Field { tag, ifd_num: In::PRIMARY, value }
}

fn ascii(tag: Tag, s: &str) -> Field {
    field(tag, Value::Ascii(vec![s.as_bytes().to_vec()]))
}

fn ratio(tag: Tag, parts: &[(u32, u32)]) -> Field {
    field(tag, Value::Rational(parts.iter().map(|&(num, denom)| Rational { num, denom }).collect()))
}

fn short(tag: Tag, v: u16) -> Field {
    field(tag, Value::Short(vec![v]))
}

fn tiff(fields: &[Field], little_endian: bool) -> Vec<u8> {
    let mut writer = Writer::new();
    fields.iter().for_each(|f| writer.push_field(f));
    let mut out = Cursor::new(Vec::new());
    writer.write(&mut out, little_endian).unwrap();
    out.into_inner()
}

fn read(fields: &[Field]) -> Metadata {
    read_metadata_bytes(&tiff(fields, true))
}

fn sample() -> Vec<Field> {
    vec![
        ascii(Tag::Make, "Canon\0\0 "),
        ascii(Tag::Model, "Canon Canon EOS R6  "),
        ascii(Tag::Software, "  \0"),
        short(Tag::Orientation, 6),
        ascii(Tag::DateTimeOriginal, "2026:03:16 14:02:11"),
        ascii(Tag::LensModel, "RF35mm F1.8"),
        ratio(Tag::ExposureTime, &[(10, 2500)]),
        ratio(Tag::FNumber, &[(28, 10)]),
        short(Tag::PhotographicSensitivity, 400),
        ratio(Tag::FocalLength, &[(35, 1)]),
        short(Tag::FocalLengthIn35mmFilm, 52),
        short(Tag::Flash, 0x10),
        field(Tag::ExposureBiasValue, Value::SRational(vec![SRational { num: -2, denom: 3 }])),
        ascii(Tag::GPSLatitudeRef, "S"),
        ratio(Tag::GPSLatitude, &[(47, 1), (36, 1), (264, 10)]),
        ascii(Tag::GPSLongitudeRef, "W"),
        ratio(Tag::GPSLongitude, &[(13, 1), (46968, 1000), (0, 0)]),
        field(Tag::GPSAltitudeRef, Value::Byte(vec![1])),
        ratio(Tag::GPSAltitude, &[(7124, 10)]),
    ]
}

fn check_sample(m: &Metadata) {
    assert_eq!(m.camera_make.as_deref(), Some("Canon"));
    assert_eq!(m.camera_model.as_deref(), Some("EOS R6"));
    assert_eq!(m.lens.as_deref(), Some("RF35mm F1.8"));
    assert_eq!(m.software, None);
    assert_eq!(m.orientation, Orientation::Rotate90);
    assert_eq!(m.taken.as_deref(), Some("2026-03-16 14:02:11"));
    assert_eq!(m.exposure_time.as_deref(), Some("1/250 s"));
    assert_eq!((m.f_number, m.iso), (Some(2.8), Some(400)));
    assert_eq!((m.focal_length_mm, m.focal_length_35mm), (Some(35.0), Some(52)));
    assert_eq!(m.flash, Some(false));
    assert!((m.exposure_bias.unwrap() + 0.6667).abs() < 1e-3);
    let (lat, lon) = m.gps.unwrap();
    assert!((lat + 47.607333).abs() < 1e-5 && (lon + 13.7828).abs() < 1e-5, "{lat} {lon}");
    assert_eq!(m.altitude_m, Some(-712.4));
    assert!(m.all.contains(&("Make".into(), "Canon".into())));
    assert!(!m.all.iter().any(|(name, _)| name == "Software"));
}

fn jpeg(tiff: &[u8]) -> Vec<u8> {
    let mut out = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xe1".to_vec();
    out.extend_from_slice(&(tiff.len() as u16 + 8).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out.extend_from_slice(b"\xff\xda\0\x02scan\xff\xd9");
    out
}

fn png(tiff: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IDAT", &[7u8; 5000][..]), (b"eXIf", tiff), (b"IEND", &[])] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0; 4]);
    }
    out
}

fn webp(tiff: &[u8]) -> Vec<u8> {
    let payload = [b"Exif\0\0", tiff].concat();
    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    for (kind, data) in [(b"VP8 ", &[7u8; 4999][..]), (b"EXIF", &payload)] {
        out.extend_from_slice(kind);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

#[test]
fn reads_all_containers_in_both_byte_orders() {
    for little_endian in [true, false] {
        let t = tiff(&sample(), little_endian);
        for bytes in [t.clone(), jpeg(&t), png(&t), webp(&t)] {
            check_sample(&read_metadata_bytes(&bytes));
        }
    }
}

#[test]
fn reads_files() {
    let dir = std::env::temp_dir().join(format!("glint-meta-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let with = dir.join("a.jpg");
    let without = dir.join("b.png");
    std::fs::write(&with, jpeg(&tiff(&sample(), true))).unwrap();
    std::fs::write(&without, b"").unwrap();
    let results = (read_metadata(&with), read_metadata(&without), read_metadata(&dir.join("missing.jpg")));
    std::fs::remove_dir_all(&dir).unwrap();
    check_sample(&results.0.unwrap());
    assert_eq!(results.1.unwrap(), Metadata::default());
    assert!(results.2.is_err());
}

/// A reader that counts bytes and pretends to be a huge file of zeros after `head`.
struct Huge {
    head: Vec<u8>,
    pos: u64,
    read: std::rc::Rc<std::cell::Cell<usize>>,
}

impl std::io::Read for Huge {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = self.head.get(self.pos as usize + i).copied().unwrap_or(0);
        }
        self.pos += buf.len() as u64;
        self.read.set(self.read.get() + buf.len());
        Ok(buf.len())
    }
}

impl std::io::Seek for Huge {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            std::io::SeekFrom::Start(p) => p,
            std::io::SeekFrom::Current(d) => self.pos.wrapping_add_signed(d),
            std::io::SeekFrom::End(_) => return Err(std::io::ErrorKind::Unsupported.into()),
        };
        Ok(self.pos)
    }
}

#[test]
fn big_files_are_not_read_whole() {
    let t = tiff(&sample(), true);
    for head in [t.clone(), jpeg(&t), png(&t), webp(&t)] {
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let huge = Huge { head, pos: 0, read: read.clone() };
        check_sample(&parse(container::extract_tiff(huge, 40 << 20).unwrap().unwrap()));
        assert!(read.get() < 256 * 1024, "read {} bytes", read.get());
    }
}

#[test]
fn garbage_gives_default() {
    let cases: [&[u8]; 8] = [
        b"",
        b"hello world, not an image",
        b"\xff\xd8\xff\xd9",
        b"\xff\xd8\xff\xe1\0\0Exif\0\0II*\0",
        b"II*\0\xff\xff\xff\xff",
        b"MM\0*\0\0\0\x08",
        b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIDAT",
        b"RIFF\0\0\0\0WEBPVP8 \xff\xff\xff\xff",
    ];
    for bytes in cases {
        assert_eq!(read_metadata_bytes(bytes), Metadata::default(), "{bytes:?}");
    }
}

#[test]
fn damaged_exif_never_panics() {
    let good = jpeg(&tiff(&sample(), false));
    for cut in 0..good.len() {
        read_metadata_bytes(&good[..cut]);
    }
    for i in 0..good.len() {
        for v in [0, 1, 0x7f, 0xff] {
            let mut bad = good.clone();
            bad[i] = v;
            summary_rows(&read_metadata_bytes(&bad));
        }
    }
}

#[test]
fn self_referencing_ifds_terminate() {
    let mut t = b"II*\0\x08\0\0\0\x01\0".to_vec();
    t.extend_from_slice(b"\x69\x87\x04\0\x01\0\0\0\x08\0\0\0");
    t.extend_from_slice(b"\x08\0\0\0");
    let m = read_metadata_bytes(&t);
    assert!(m.all.len() <= 1);
    assert_eq!(Metadata { all: Vec::new(), ..m }, Metadata::default());
}

#[test]
fn one_broken_value_keeps_the_rest() {
    let mut t = b"II*\0\x08\0\0\0\x02\0".to_vec();
    t.extend_from_slice(b"\x0f\x01\x02\0\x40\0\0\0\xff\xff\0\0");
    t.extend_from_slice(b"\x12\x01\x03\0\x01\0\0\0\x03\0\0\0");
    t.extend_from_slice(&[0; 4]);
    let m = read_metadata_bytes(&t);
    assert_eq!((m.camera_make, m.orientation), (None, Orientation::Rotate180));
}

#[test]
fn implausible_values_are_dropped() {
    let m = read(&[
        ascii(Tag::DateTimeOriginal, "0000:00:00 00:00:00"),
        ascii(Tag::LensModel, "----"),
        ratio(Tag::ExposureTime, &[(1, 0)]),
        ratio(Tag::FNumber, &[(0, 0)]),
        short(Tag::FocalLengthIn35mmFilm, 0),
        ascii(Tag::GPSLatitudeRef, "N"),
        ratio(Tag::GPSLatitude, &[(95, 1), (0, 1), (0, 1)]),
        ascii(Tag::GPSLongitudeRef, "E"),
        ratio(Tag::GPSLongitude, &[(13, 1), (0, 1), (0, 1)]),
    ]);
    assert_eq!(Metadata { all: Vec::new(), ..m }, Metadata::default());
}

#[test]
fn zero_position_is_no_fix() {
    let zero = [(0, 1), (0, 1), (0, 1)];
    let m = read(&[
        ascii(Tag::GPSLatitudeRef, "N"),
        ratio(Tag::GPSLatitude, &zero),
        ascii(Tag::GPSLongitudeRef, "E"),
        ratio(Tag::GPSLongitude, &zero),
    ]);
    assert_eq!(m.gps, None);
}

#[test]
fn falls_back_to_secondary_tags() {
    let m = read(&[
        ascii(Tag::DateTime, "2020:01:02 03:04:05"),
        field(Tag::ShutterSpeedValue, Value::SRational(vec![SRational { num: 7966, denom: 1000 }])),
        ratio(Tag::ApertureValue, &[(4, 1)]),
        short(Tag::PhotographicSensitivity, 65535),
        field(Tag::RecommendedExposureIndex, Value::Long(vec![102400])),
    ]);
    assert_eq!(m.taken.as_deref(), Some("2020-01-02 03:04:05"));
    assert_eq!(m.exposure_time.as_deref(), Some("1/250 s"));
    assert_eq!((m.f_number, m.iso), (Some(4.0), Some(102400)));
}

#[test]
fn make_is_stripped_only_as_a_whole_word() {
    let strip = |model: &str, make| strip_make(model.to_owned(), Some(make));
    assert_eq!(strip("CANON EOS R6", "Canon").as_deref(), Some("EOS R6"));
    assert_eq!(strip("Canonet", "Canon").as_deref(), Some("Canonet"));
    assert_eq!(strip("Canon", "Canon"), None);
    assert_eq!(strip("é", "a").as_deref(), Some("é"));
    assert_eq!(strip_make("X".into(), None).as_deref(), Some("X"));
}

#[test]
fn raw_list_summarises_blobs_and_decodes_comments() {
    let m = read(&[
        field(Tag::MakerNote, Value::Undefined(vec![1; 500], 0)),
        field(Tag::UserComment, Value::Undefined(b"ASCII\0\0\0Loser\0\0".to_vec(), 0)),
        short(Tag(exif::Context::Tiff, 0xfde8), 5),
    ]);
    let get = |name: &str| m.all.iter().find(|r| r.0 == name).map(|r| r.1.as_str());
    assert_eq!(get("MakerNote"), Some("(500 bytes)"));
    assert_eq!(get("UserComment"), Some("Loser"));
    assert_eq!(get("Tag 0xFDE8"), Some("5"));
}

#[test]
fn exposure_time_formats() {
    let f = |s| format::exposure_time(s);
    for (seconds, want) in
        [(0.004, "1/250 s"), (0.000125, "1/8000 s"), (0.5, "1/2 s"), (0.4, "0.4 s"), (1.0, "1 s"), (2.5, "2.5 s"), (30.0, "30 s")]
    {
        assert_eq!(f(seconds).as_deref(), Some(want));
    }
    assert_eq!(f(0.0), None);
    assert_eq!(f(f64::NAN), None);
}

#[test]
fn gps_formats() {
    assert_eq!(format_gps(47.607333, 13.782806), "47°36'26.4\"N 13°46'58.1\"E");
    assert_eq!(format_gps(-33.5, -70.25), "33°30'0.0\"S 70°15'0.0\"W");
    assert_eq!(format_gps(9.99999999, 0.0), "10°0'0.0\"N 0°0'0.0\"E");
    assert_eq!(
        maps_url(47.6, -13.78),
        "https://www.openstreetmap.org/?mlat=47.600000&mlon=-13.780000#map=15/47.600000/-13.780000"
    );
}

#[test]
fn summary_is_ordered_and_sparse() {
    assert!(summary_rows(&Metadata::default()).is_empty());
    let rows = summary_rows(&Metadata { exposure_bias: None, ..read(&sample()) });
    let rows: Vec<_> = rows.iter().map(|(l, v)| (l.as_str(), v.as_str())).collect();
    assert_eq!(
        rows,
        [
            ("Camera", "Canon EOS R6"),
            ("Lens", "RF35mm F1.8"),
            ("Taken", "2026-03-16 14:02:11"),
            ("Exposure", "1/250 s  f/2.8  ISO 400"),
            ("Focal length", "35 mm (52 mm eq.)"),
            ("Flash", "Did not fire"),
            ("Location", "47°36'26.4\"S 13°46'58.1\"W"),
            ("Altitude", "-712 m"),
        ]
    );
}

#[test]
fn summary_details() {
    let one = |m: Metadata| summary_rows(&m).remove(0).1;
    let nikon = Metadata {
        camera_make: Some("NIKON CORPORATION".into()),
        camera_model: Some("NIKON D750".into()),
        ..Default::default()
    };
    assert_eq!(one(nikon), "NIKON D750");
    assert_eq!(one(Metadata { exposure_bias: Some(0.667), ..Default::default() }), "+0.7 EV");
    assert_eq!(one(Metadata { f_number: Some(0.95), ..Default::default() }), "f/0.95");
    assert_eq!(one(Metadata { altitude_m: Some(-0.2), ..Default::default() }), "0 m");
}
