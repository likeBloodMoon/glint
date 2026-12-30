use super::{at, sidecar, Random, TempDir};
use std::fs;
use crate::details::parse;
use crate::{details_for, read_details, sidecar_for, Details};

#[test]
fn full_sidecar() {
    let details = parse(
        br#"{"title":"IMG_1.jpg","description":"On the lake","imageViews":"3",
        "creationTime":{"timestamp":"1672531200","formatted":"x"},
        "photoTakenTime":{"timestamp":"1672444800","formatted":"x"},
        "geoData":{"latitude":47.6,"longitude":13.7,"altitude":0.0,"latitudeSpan":0.0,"longitudeSpan":0.0},
        "geoDataExif":{"latitude":1.0,"longitude":2.0},
        "people":[{"name":"Anna"},{"name":""},{"nick":"x"},{"name":"B\u00e9la"}],
        "url":"https://photos.google.com/photo/x","favorited":true,"archived":true,"trashed":true,
        "googlePhotosOrigin":{"mobileUpload":{}},"new":[[]]}"#,
    );
    let expected = Details {
        taken: Some(at(1_672_444_800)),
        title: Some("IMG_1.jpg".into()),
        description: Some("On the lake".into()),
        people: vec!["Anna".into(), "Béla".into()],
        location: Some((47.6, 13.7)),
        favorite: true,
        archived: true,
        trashed: true,
    };
    assert_eq!(details.unwrap(), expected);
}

fn taken(json: &str) -> Option<u64> {
    let time = parse(json.as_bytes()).unwrap().taken?;
    Some(time.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs())
}

#[test]
fn dates() {
    assert_eq!(taken(r#"{"photoTakenTime":{"timestamp":5}}"#), Some(5));
    assert_eq!(taken(r#"{"photoTakenTime":{"timestamp":" 5 "}}"#), Some(5));
    assert_eq!(taken(r#"{"photoTakenTime":{"timestamp":5.9}}"#), Some(5));
    let upload = r#""creationTime":{"timestamp":"9"},"title":"a""#;
    assert_eq!(taken(&format!("{{{upload}}}")), Some(9));
    for useless in [r#""x""#, "null", "[]", "{}", r#""0""#, r#""99999999999999999999999""#] {
        assert_eq!(taken(&format!(r#"{{"photoTakenTime":{{"timestamp":{useless}}},{upload}}}"#)), Some(9), "{useless}");
    }
    for odd in [r#""-86400""#, "-1", "1e300", "-1e300", "9223372036854775807", "18446744073709551615", "4102444800"] {
        assert_eq!(taken(&format!(r#"{{"photoTakenTime":{{"timestamp":{odd}}},{upload}}}"#)), None, "{odd}");
    }
}

#[test]
fn places() {
    let location = |geo: &str, exif: &str| {
        parse(format!(r#"{{"photoTakenTime":{{}},"geoData":{geo},"geoDataExif":{exif}}}"#).as_bytes()).unwrap().location
    };
    let none = r#"{"latitude":0.0,"longitude":0.0}"#;
    let here = r#"{"latitude":"47.6","longitude":-13}"#;
    assert_eq!(location(here, none), Some((47.6, -13.0)));
    assert_eq!(location(none, here), Some((47.6, -13.0)));
    assert_eq!(location(r#"{"latitude":0.0,"longitude":9.5}"#, none), Some((0.0, 9.5)));
    for bad in [none, "null", "7", "[]", r#"{"latitude":1}"#, r#"{"latitude":91,"longitude":0}"#] {
        assert_eq!(location(bad, none), None, "{bad}");
    }
    assert_eq!(location(r#"{"latitude":"NaN","longitude":"inf"}"#, none), None);
}

#[test]
fn wrong_types_are_ignored() {
    let json = br#"{"title":7,"description":" ","photoTakenTime":3,"creationTime":[],"geoData":"x","people":{"name":1},
        "favorited":"true","archived":1,"trashed":null}"#;
    assert_eq!(parse(json).unwrap(), Details { favorite: true, ..Details::default() });
    assert_eq!(parse(br#"{"title":"IMG_1.jpg"}"#).unwrap().title.as_deref(), Some("IMG_1.jpg"));
    assert!(parse(b"\xef\xbb\xbf{\"photoTakenTime\":{}}").is_ok());
}

#[test]
fn other_json_is_refused() {
    let deep = "[".repeat(200_000);
    for json in [
        r#"{"title":"Trip","description":"","access":"protected","date":{"timestamp":"5"},"geoData":{"latitude":1.0}}"#,
        r#"{"albumData":{"title":"Trip"}}"#,
        r#"{"title":"Trip"}"#,
        "{}",
        "[]",
        "",
        "null",
        r#"{"photoTakenTime":"#,
        &format!(r#"{{"photoTakenTime":{deep}"#),
    ] {
        assert!(parse(json.as_bytes()).is_err(), "{}", &json[..json.len().min(60)]);
    }
}

#[test]
fn damaged_sidecars_do_no_harm() {
    let good = br#"{"title":"a.jpg","photoTakenTime":{"timestamp":"1672444800"},"geoData":{"latitude":47.6,"longitude":1e3},
        "people":[{"name":"Anna"}],"trashed":true}"#;
    let mut random = Random(1);
    for _ in 0..5000 {
        let mut bytes = good.to_vec();
        random.corrupt(&mut bytes);
        let _ = parse(&bytes);
    }
}

#[test]
fn found_on_disk() {
    let tmp = TempDir::new();
    let long = "Screenshot_20230101-101112_Some very long application name";
    let files = ["IMG_1.jpg", "IMG_1(1).jpg", "IMG_1-edited.jpg", &format!("{long} A.png"), &format!("{long} B.png")];
    let paths = files.map(|f| tmp.write(f, b"x"));
    tmp.write("IMG_1.jpg.supplemental-metadata.json", sidecar("IMG_1.jpg", 1).as_bytes());
    tmp.write("IMG_1.jpg.supplemental-metadata(1).json", sidecar("IMG_1.jpg", 2).as_bytes());
    tmp.write(&format!("{}.json", &long[..46]), sidecar(files[4], 5).as_bytes());
    tmp.write(&format!("{}(1).json", &long[..46]), sidecar(files[3], 4).as_bytes());
    tmp.write("metadata.json", br#"{"title":"Trip","access":""}"#);
    let taken = paths.map(|p| details_for(&p).unwrap().taken.unwrap());
    assert_eq!(taken, [1, 2, 1, 4, 5].map(at));

    let other = tmp.write("notes.png", b"x");
    let json = tmp.write("notes.json", br#"{"cells":[]}"#);
    assert_eq!(sidecar_for(&other), Some(json.clone()));
    assert!(read_details(&json).is_err());
    assert_eq!(details_for(&other), None);
    assert!(read_details(&tmp.0).is_err());
}

#[test]
fn a_renamed_picture_keeps_its_details() {
    let dir = TempDir::new();
    dir.photo("Photos from 2024/IMG_0001.jpg", b"one", 1_700_000_000);
    let old = dir.0.join("Photos from 2024/IMG_0001.jpg");
    // An export cuts long names short; the renamed picture gets a full one.
    let cut = dir.write("Photos from 2024/IMG_0002.jpg.supplemental-metad.json", sidecar("IMG_0002.jpg", 1_600_000_000).as_bytes());
    let second = dir.write("Photos from 2024/IMG_0002.jpg", b"two");

    for (picture, sidecar, new_name) in [
        (old, None, "lavender.jpg"),
        (second, Some(cut), "a much longer name than the export would ever keep whole.jpg"),
    ] {
        let found = crate::sidecar_for(&picture).expect("has a details file");
        assert!(sidecar.is_none_or(|s| s == found));
        let before = crate::read_details(&found).unwrap();
        let renamed = picture.with_file_name(new_name);
        fs::rename(&picture, &renamed).unwrap();
        let now = crate::rename_sidecar(&found, &renamed, false).unwrap();
        assert!(!found.exists());
        assert_eq!(crate::sidecar_for(&renamed), Some(now.clone()), "{new_name}");
        assert_eq!(crate::read_details(&now).unwrap(), before);
        // A second details file is never written over.
        fs::write(&found, b"{}").unwrap();
        assert!(crate::rename_sidecar(&found, &renamed, false).is_err());
        assert!(found.exists() && now.exists());
        fs::remove_file(&found).unwrap();
    }
}

#[test]
fn a_shared_details_file_is_copied_and_only_equal_files_are_the_same() {
    let dir = TempDir::new();
    let shared = dir.write("Photos from 2024/IMG_7.jpg.supplemental-metadata.json", sidecar("IMG_7.jpg", 1_600_000_000).as_bytes());
    let renamed = dir.write("Photos from 2024/aurora.jpg", b"edited");
    let now = crate::rename_sidecar(&shared, &renamed, true).unwrap();
    assert!(shared.exists() && now.exists());
    assert_eq!(crate::read_details(&now).unwrap(), crate::read_details(&shared).unwrap());

    // Two scans of the same size are not the same picture; a copy is.
    let big = |fill: u8| vec![fill; 200_000];
    let (red, blue, copy) = (dir.write("Trip A/scan.bmp", &big(1)), dir.write("Trip B/scan.bmp", &big(2)), dir.write("Trip C/scan.bmp", &big(1)));
    let mut late = big(1);
    late[199_999] = 9;
    let differs_at_the_end = dir.write("Trip D/scan.bmp", &late);
    assert!(crate::same_file(&red, &copy) && crate::same_file(&red, &red));
    assert!(!crate::same_file(&red, &blue) && !crate::same_file(&red, &differs_at_the_end));
    assert!(!crate::same_file(&red, &dir.0.join("missing.bmp")));
}
