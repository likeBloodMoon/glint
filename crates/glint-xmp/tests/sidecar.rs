use glint_core::GlintError;
use glint_xmp::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("glint-xmp-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Truncating an existing file makes ext4 flush on close, which is slow in loops.
        let _ = fs::remove_file(&path);
        fs::write(&path, bytes).unwrap();
        path
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> =
            fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stars(rating: u8) -> Mark {
    Mark { rating, rejected: false }
}
const REJECTED: Mark = Mark { rating: 0, rejected: true };

fn all_marks() -> Vec<(Mark, &'static str)> {
    vec![
        (REJECTED, "-1"),
        (stars(0), "0"),
        (stars(1), "1"),
        (stars(2), "2"),
        (stars(3), "3"),
        (stars(4), "4"),
        (stars(5), "5"),
    ]
}

/// `@` marks the rating.
const LIGHTROOM: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 7.0-c000 1.000000, 0000/00/00-00:00:00        \">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <rdf:Description rdf:about=\"\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:xmpMM=\"http://ns.adobe.com/xap/1.0/mm/\"
    xmlns:stEvt=\"http://ns.adobe.com/xap/1.0/sType/ResourceEvent#\"
    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"
   xmp:CreatorTool=\"Adobe Photoshop Lightroom Classic 13.0 (Windows)\"
   xmp:Rating=\"@\"
   xmp:Label=\"Rot > Gr\u{fc}n\"
   crs:RawFileName=\"IMG_1.CR2\"
   crs:Exposure2012=\"+0.35\">
   <xmpMM:History>
    <rdf:Seq>
     <rdf:li stEvt:action=\"saved\" stEvt:changed=\"/metadata\"/>
    </rdf:Seq>
   </xmpMM:History>
   <crs:Look>
    <rdf:Description crs:Name=\"Adobe Color\" xmp:Rating=\"1\">
     <crs:Parameters><rdf:Description crs:Version=\"15.4\"/></crs:Parameters>
    </rdf:Description>
   </crs:Look>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end=\"w\"?>";

const DARKTABLE: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"XMP Core 4.4.0-Exiv2\">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <rdf:Description rdf:about=\"\"
    xmlns:exif=\"http://ns.adobe.com/exif/1.0/\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:darktable=\"http://darktable.sf.net/\"
   exif:DateTimeOriginal=\"2024:05:01 10:00:00.000\"
   xmp:Rating=\"@\"
   darktable:xmp_version=\"5\"
   darktable:auto_presets_applied=\"1\">
   <darktable:masks_history>
    <rdf:Seq/>
   </darktable:masks_history>
   <darktable:history>
    <rdf:Seq>
     <rdf:li
      darktable:num=\"0\"
      darktable:operation=\"rawprepare\"
      darktable:params=\"000000000000000000020002000200023c3f\"/>
    </rdf:Seq>
   </darktable:history>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
";

const FASTRAWVIEWER: &str = "\u{feff}<?xpacket begin='' id='W5M0MpCehiHzreSzNTczkc9d'?>\r
<x:xmpmeta xmlns:x='adobe:ns:meta/' x:xmptk='LibRaw'>\r
<!-- <xmp:Rating>2</xmp:Rating> -->\r
<rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'>\r
 <rdf:Description rdf:about='' xmlns:tiff='http://ns.adobe.com/tiff/1.0/'>\r
  <tiff:Orientation>1</tiff:Orientation>\r
 </rdf:Description>\r
 <rdf:Description rdf:about='' xmlns:xap='http://ns.adobe.com/xap/1.0/'>\r
  <xap:Rating> @\r
  </xap:Rating>\r
  <xap:Label>Green</xap:Label>\r
 </rdf:Description>\r
</rdf:RDF>\r
</x:xmpmeta>\r
<?xpacket end='w'?>\r
";

const FIXTURES: [&str; 3] = [LIGHTROOM, DARKTABLE, FASTRAWVIEWER];

#[test]
fn sidecar_paths() {
    let p = |s: &str| sidecar_path(Path::new(s)).to_str().unwrap().to_owned();
    assert_eq!(p("a/IMG_1.CR2"), "a/IMG_1.xmp");
    assert_eq!(p("a/IMG_1.jpg"), "a/IMG_1.xmp");
    assert_eq!(p("a.b/trip.day.1.jpg"), "a.b/trip.day.1.xmp");
    assert_eq!(p("a.b/scan"), "a.b/scan.xmp");
    assert_eq!(p(".hidden"), ".hidden.xmp");
}

#[test]
fn round_trip_and_cleanup() {
    let d = Dir::new();
    let img = d.0.join("IMG_1.CR2");
    assert_eq!((read(&img), read_sidecar(&img)), (Mark::default(), None));
    for (mark, _) in all_marks().into_iter().filter(|(m, _)| *m != Mark::default()) {
        write(&img, mark).unwrap();
        assert_eq!((read(&img), read_sidecar(&img)), (mark, Some(mark)));
        assert_eq!(d.names(), ["IMG_1.xmp"]);
    }
    write(&img, stars(200)).unwrap();
    assert_eq!(read(&img), stars(5));
    write(&img, Mark::default()).unwrap();
    assert!(d.names().is_empty());
    write(&img, Mark::default()).unwrap();
    assert!(d.names().is_empty());
}

#[test]
fn updates_change_only_the_rating() {
    let d = Dir::new();
    let img = d.0.join("IMG_1.CR2");
    for fixture in FIXTURES {
        for (_, from) in all_marks() {
            d.file("IMG_1.xmp", fixture.replace('@', from));
            for (mark, to) in all_marks() {
                write(&img, mark).unwrap();
                assert_eq!(fs::read(sidecar_path(&img)).unwrap(), fixture.replace('@', to).as_bytes());
                assert_eq!(read(&img), mark);
            }
        }
    }
    assert_eq!(d.names(), ["IMG_1.xmp"]);
}

fn edited(before: &str, mark: Mark) -> String {
    let d = Dir::new();
    let sidecar = d.file("a.xmp", before);
    let img = d.0.join("a.jpg");
    write(&img, mark).unwrap();
    assert_eq!(read(&img), mark);
    fs::read_to_string(sidecar).unwrap()
}

#[test]
fn adds_a_missing_rating() {
    let without = LIGHTROOM.replace("\n   xmp:Rating=\"@\"", "");
    let after = edited(&without, stars(4));
    let last = "crs:Exposure2012=\"+0.35\"";
    assert_eq!(after, without.replace(last, &format!("{last}\n   xmp:Rating=\"4\"")));
    assert!(edited(&without, stars(0)).contains("xmp:Rating=\"0\""));
}

const RDF: &str = "xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'";
const XMP: &str = "http://ns.adobe.com/xap/1.0/";

fn rdf(inner: &str) -> String {
    format!("<rdf:RDF {RDF}>{inner}</rdf:RDF>")
}

#[test]
fn declares_the_namespace_when_missing() {
    assert_eq!(
        edited(&rdf("<rdf:Description rdf:about=''/>"), stars(2)),
        rdf(&format!("<rdf:Description rdf:about='' xmlns:xmp=\"{XMP}\" xmp:Rating=\"2\"/>"))
    );
    assert_eq!(
        edited(&rdf("<rdf:Description></rdf:Description>"), REJECTED),
        rdf(&format!("<rdf:Description xmlns:xmp=\"{XMP}\" xmp:Rating=\"-1\"></rdf:Description>"))
    );
    let taken = edited(&rdf("<rdf:Description xmlns:xmp='urn:other' xmp:Rating='9'/>"), stars(2));
    assert!(taken.contains(&format!("xmp:Rating='9' xmlns:xap=\"{XMP}\" xap:Rating=\"2\"/>")), "{taken}");
}

#[test]
fn unusual_spellings() {
    let foo = rdf(&format!("<rdf:Description foo:Rating = '3' xmlns:foo='{XMP}'/>"));
    assert_eq!(edited(&foo, stars(1)), foo.replace("'3'", "'1'"));
    let default_ns = rdf(&format!("<rdf:Description><Rating xmlns='{XMP}'>3</Rating></rdf:Description>"));
    assert_eq!(edited(&default_ns, stars(1)), default_ns.replace(">3<", ">1<"));
    let empty = rdf(&format!("<rdf:Description xmlns:xmp='{XMP}'><xmp:Rating/></rdf:Description>"));
    assert_eq!(edited(&empty, stars(1)), empty.replace("<xmp:Rating/>", "<xmp:Rating>1</xmp:Rating>"));
    let blank = rdf(&format!("<rdf:Description xmlns:xmp='{XMP}' xmp:Rating=''/>"));
    assert_eq!(edited(&blank, stars(1)), blank.replace("Rating=''", "Rating='1'"));
}

#[test]
fn odd_values_are_clamped_or_ignored() {
    let d = Dir::new();
    let img = d.0.join("a.png");
    let cases = [
        ("7", Some(stars(5))),
        ("99999999999999999999999999999999999999999", Some(stars(5))),
        ("1e999", Some(stars(5))),
        ("-99999999999999999999999", Some(REJECTED)),
        ("3.0", Some(stars(3))),
        ("+4", Some(stars(4))),
        ("", None),
        ("NaN", None),
        ("inf", None),
        ("five", None),
    ];
    for (text, want) in cases {
        d.file("a.xmp", LIGHTROOM.replace('@', text));
        assert_eq!(read_sidecar(&img), want, "{text}");
    }
}

#[test]
fn clearing_keeps_foreign_sidecars() {
    let d = Dir::new();
    let img = d.0.join("a.cr2");
    write(&img, stars(3)).unwrap();
    let ours = fs::read_to_string(sidecar_path(&img)).unwrap();
    d.file("a.xmp", ours.replace("Rating=\"3\"", "Rating=\"3\" xmp:Label=\"Red\""));
    write(&img, Mark::default()).unwrap();
    assert_eq!(read_sidecar(&img), Some(stars(0)));
    assert!(fs::read_to_string(sidecar_path(&img)).unwrap().contains("Label=\"Red\""));
}

#[test]
fn refuses_to_rewrite_what_it_cannot_understand() {
    let d = Dir::new();
    let img = d.0.join("a.cr2");
    let utf16: Vec<u8> = LIGHTROOM.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut huge = LIGHTROOM.replace('@', "3").into_bytes();
    huge.resize(4 * 1024 * 1024 + 1, b' ');
    let cut = LIGHTROOM.replace('@', "3").into_bytes();
    let nested = rdf(&format!("<rdf:Description xmlns:xmp='{XMP}'><xmp:Rating><b/></xmp:Rating></rdf:Description>"));
    for bytes in [b"not xml".to_vec(), utf16, huge.clone(), cut[..cut.len() - 60].to_vec(), nested.into_bytes()] {
        let path = d.file("a.xmp", &bytes);
        assert!(matches!(write(&img, stars(2)), Err(GlintError::Invalid(_))));
        assert!(fs::read(path).unwrap() == bytes);
    }
    d.file("a.xmp", huge);
    assert_eq!(read_sidecar(&img), None);
    assert_eq!(d.names(), ["a.xmp"]);
}

fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut v = vec![0xFF, marker];
    v.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    v.extend_from_slice(body);
    v
}

fn jpeg(segments: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8];
    v.extend(segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
    v.extend(segment(0xE2, &[7; 40_000]));
    v.extend(segments.concat());
    v.extend(segment(0xDA, &[0; 10]));
    v.extend([0; 100]);
    v.extend([0xFF, 0xD9]);
    v
}

fn xmp_segment(rating: &str) -> Vec<u8> {
    segment(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", LIGHTROOM.replace('@', rating).as_bytes()].concat())
}

fn exif_segment(big: bool, tags: &[(u16, u16)]) -> Vec<u8> {
    let s = |v: u16| if big { v.to_be_bytes() } else { v.to_le_bytes() };
    let l = |v: u32| if big { v.to_be_bytes() } else { v.to_le_bytes() };
    let mut b = b"Exif\0\0".to_vec();
    b.extend(if big { b"MM" } else { b"II" });
    b.extend(s(42));
    b.extend(l(8));
    b.extend(s(tags.len() as u16));
    for &(tag, value) in tags {
        b.extend(s(tag));
        b.extend(s(3));
        b.extend(l(1));
        b.extend(s(value));
        b.extend(s(0));
    }
    b.extend(l(0));
    segment(0xE1, &b)
}

#[test]
fn embedded_ratings() {
    let d = Dir::new();
    let check = |segments: &[Vec<u8>], want: Mark| {
        assert_eq!(read(&d.file("a.jpg", jpeg(segments))), want);
    };
    check(&[], Mark::default());
    check(&[xmp_segment("4")], stars(4));
    check(&[xmp_segment("-1")], REJECTED);
    for big in [false, true] {
        check(&[exif_segment(big, &[(0x0112, 1), (0x4746, 3), (0x4749, 99)])], stars(3));
        for (percent, want) in [(0, 0), (1, 1), (25, 2), (50, 3), (75, 4), (99, 5)] {
            check(&[exif_segment(big, &[(0x4749, percent)])], stars(want));
        }
    }
    check(&[exif_segment(false, &[(0x4746, 2)]), xmp_segment("4")], stars(4));
    check(&[exif_segment(false, &[(0x4746, 2)]), xmp_segment("")], stars(2));
    let far: Vec<_> = (0..9).map(|_| segment(0xE2, &[0; 65_000])).chain([xmp_segment("4")]).collect();
    check(&far, Mark::default());
}

#[test]
fn sidecar_wins_and_clearing_sticks() {
    let d = Dir::new();
    let bytes = jpeg(&[xmp_segment("4")]);
    let img = d.file("a.jpg", &bytes);
    for mark in [stars(2), REJECTED, stars(0), stars(1), stars(0)] {
        write(&img, mark).unwrap();
        assert_eq!(read(&img), mark);
    }
    fs::remove_file(sidecar_path(&img)).unwrap();
    write(&img, stars(0)).unwrap();
    assert_eq!(read(&img), stars(0));
    assert!(fs::read(&img).unwrap() == bytes);
}

#[test]
fn following_a_picture() {
    let d = Dir::new();
    let (a, b, c) = (d.0.join("a.jpg"), d.0.join("b.jpg"), d.0.join("sub/c.jpg"));
    fs::create_dir(d.0.join("sub")).unwrap();
    follow_rename(&a, &b).unwrap();
    follow_copy(&a, &b).unwrap();
    remove(&a).unwrap();
    assert_eq!(d.names(), ["sub"]);

    write(&a, stars(3)).unwrap();
    follow_rename(&a, &b).unwrap();
    assert_eq!((read_sidecar(&a), read_sidecar(&b)), (None, Some(stars(3))));
    follow_copy(&b, &c).unwrap();
    assert_eq!((read_sidecar(&b), read_sidecar(&c)), (Some(stars(3)), Some(stars(3))));
    follow_rename(&b, &d.0.join("b.png")).unwrap();
    follow_copy(&b, &d.0.join("b.png")).unwrap();
    assert_eq!(read_sidecar(&b), Some(stars(3)));
    remove(&b).unwrap();
    assert_eq!(d.names(), ["sub"]);
}

#[test]
fn raw_and_jpeg_share_a_sidecar() {
    let d = Dir::new();
    let raw = d.file("a.CR2", "raw");
    let jpg = d.0.join("a.jpg");
    write(&raw, stars(3)).unwrap();
    assert_eq!(read(&jpg), stars(3));
    remove(&jpg).unwrap();
    assert_eq!(read(&raw), stars(3));

    let moved_jpg = d.file("out/a.jpg", "jpg");
    follow_rename(&jpg, &moved_jpg).unwrap();
    assert_eq!((read(&raw), read(&moved_jpg)), (stars(3), stars(3)));

    let moved_raw = d.0.join("out/a.CR2");
    fs::rename(&raw, &moved_raw).unwrap();
    follow_rename(&raw, &moved_raw).unwrap();
    assert_eq!((read_sidecar(&raw), read(&moved_raw)), (None, stars(3)));
}

#[test]
fn never_replaces_the_sidecar_of_another_picture() {
    let d = Dir::new();
    let jpg = d.file("a.jpg", "jpg");
    write(&jpg, stars(1)).unwrap();
    d.file("out/a.cr2", "raw");
    let other = d.file("out/a.xmp", LIGHTROOM.replace('@', "5"));
    let to = d.0.join("out/a.jpg");
    follow_copy(&jpg, &to).unwrap();
    fs::rename(&jpg, &to).unwrap();
    follow_rename(&jpg, &to).unwrap();
    assert_eq!(fs::read_to_string(other).unwrap(), LIGHTROOM.replace('@', "5"));
    assert_eq!(read_sidecar(&jpg), Some(stars(1)));
}

#[test]
fn hostile_input_never_panics() {
    let d = Dir::new();
    let img = d.0.join("a.cr2");
    let sidecar = sidecar_path(&img);
    for fixture in FIXTURES {
        let full = fixture.replace('@', "3");
        for end in 0..full.len() {
            let cut = &full.as_bytes()[..end];
            d.file("a.xmp", cut);
            read(&img);
            if write(&img, stars(5)).is_err() {
                assert!(fs::read(&sidecar).unwrap() == cut);
            } else {
                assert_eq!(read(&img), stars(5));
            }
        }
    }
    let deep = rdf("<rdf:Description><a>").replace("<a>", &"<a>".repeat(100_000));
    let bindings = "<a xmlns:b='c' ".to_owned() + &"xmlns:q='r' ".repeat(100_000) + ">";
    for text in ["<", "</", "<a", "<a b", "<a b=", "<a b='", "<a b='<'>", "</a>", "<!", "<!--", "<?", "< >", "<:>", "<=>", &deep, &bindings] {
        d.file("a.xmp", text);
        assert_eq!(read(&img), Mark::default());
        assert!(write(&img, stars(5)).is_err(), "{}", &text[..text.len().min(20)]);
    }

    let whole = jpeg(&[exif_segment(true, &[(0x4746, 3)]), xmp_segment("4")]);
    let small = [&whole[..2], &whole[40_024..]].concat();
    for end in 0..small.len() {
        read(&d.file("j.jpg", &small[..end]));
    }
    for i in 0..60.min(small.len()) {
        let mut bad = small.clone();
        bad[i] = 0xFF;
        read(&d.file("j.jpg", bad));
    }
}
