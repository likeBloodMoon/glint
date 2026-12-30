use super::{at, sidecar, Random, TempDir};
use crate::{find_roots, import, is_export_zip, plan_import, scan, sibling_parts, ImportPlan, ImportReport};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn zip_with(entries: &[(&str, &[u8])], options: SimpleFileOptions) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    zip_with(entries, SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))
}

/// An album split over two parts, with a sidecar away from its photo and other products beside it.
fn two_parts(tmp: &TempDir) -> [PathBuf; 2] {
    let (a, b) = (sidecar("a.jpg", 1000), sidecar("b.jpg", 2000));
    let first = zip_of(&[
        ("Takeout/archive_browser.html", b"<html>"),
        ("Takeout/Google Fotos/Trip/a.jpg", b"photo a"),
        ("Takeout/Google Fotos/Trip/b.jpg", b"photo b"),
        ("Takeout/Google Fotos/Trip/b.jpg.supplemental-metadata.json", b.as_bytes()),
        ("Takeout/Drive/Work/c.jpg", b"not ours"),
        ("Takeout/Keep/note.json", b"{}"),
    ]);
    let second = zip_of(&[
        ("Takeout/Google Fotos/Trip/a.jpg.supplemental-metadata.json", a.as_bytes()),
        ("Takeout/Google Fotos/Trip/clip.mp4", b"movie"),
        ("Takeout/Google Fotos/Trip/metadata.json", b"{\"title\":\"Trip\"}"),
        ("Takeout/Google Fotos/print-orders.json", b"{}"),
    ]);
    [tmp.write("takeout-x-001.zip", &first), tmp.write("takeout-x-002.zip", &second)]
}

fn run(parts: &[PathBuf], dest: &Path) -> ImportReport {
    import(parts, dest, false, &mut |_| true).unwrap()
}

/// Everything below `dir`, as sorted relative paths.
fn tree(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(folder) = open.pop() {
        for path in fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                open.push(path);
            } else {
                found.push(path.strip_prefix(dir).unwrap().to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn recognises_export_zips() {
    let tmp = TempDir::new();
    for part in two_parts(&tmp) {
        assert!(is_export_zip(&part));
    }
    let check = |entries: &[(&str, &[u8])]| is_export_zip(&tmp.write("x.zip", &zip_of(entries)));
    assert!(check(&[("Takeout/Google フォト/Trip/a.jpg", b"")]), "no sidecar in this part");
    assert!(check(&[("Takeout/Zdjęcia/Trip/a.jpg.supplem.json", b"")]), "unknown name");
    assert!(!check(&[("Takeout/Drive/Work/c.jpg", b""), ("Takeout/Google Pay/x/y.png", b"")]));
    assert!(!check(&[("Google Photos/Trip/a.jpg", b""), ("Google Photos/Trip/a.jpg.json", b"")]));
    assert!(!check(&[]));
    assert!(!is_export_zip(&tmp.write("y.zip", b"no zip")));
    assert!(!is_export_zip(&tmp.0.join("missing.zip")));
    assert!(!is_export_zip(&tmp.0));
}

#[test]
fn parts_of_one_export() {
    let tmp = TempDir::new();
    let write = |name: &str| tmp.write(name, b"");
    let old: Vec<_> = (1..=12).map(|n| write(&format!("takeout-20261229T101112Z-{n:03}.zip"))).collect();
    let job: Vec<_> = [2, 9, 10, 1000].map(|n| write(&format!("takeout-20261229T101112Z-3-{n:03}.zip"))).into();
    let copy = write("takeout-20261229T101112Z-002 (1).zip");
    for other in ["takeout-20250101T000000Z-001.zip", "holiday-001.zip", "takeout-20261229T101112Z-004.txt", "takeout.zip"] {
        write(other);
    }
    assert_eq!(sibling_parts(&old[4]), old);
    assert_eq!(sibling_parts(&job[3]), job);
    let mut with_copy = old.clone();
    with_copy[1] = copy.clone();
    assert_eq!(sibling_parts(&copy), with_copy);
    for alone in ["holiday-001.zip", "takeout.zip", "missing.zip"] {
        assert_eq!(sibling_parts(&tmp.0.join(alone)), [tmp.0.join(alone)]);
    }
}

#[test]
fn parts_are_merged() {
    let tmp = TempDir::new();
    let parts = two_parts(&tmp);
    let plan = plan_import(&parts).unwrap();
    let bytes = plan.bytes;
    assert_eq!(plan, ImportPlan { parts: 2, photos: 2, videos: 1, other_files: 4, bytes });

    let dest = tmp.0.join("Photos/Google");
    let mut last = Default::default();
    let mut calls = 0;
    let report = import(&parts, &dest, true, &mut |p| {
        calls += 1;
        last = p;
        true
    });
    let report = report.unwrap();
    assert_eq!(report, ImportReport { root: dest.clone(), files: 7, dates_set: 2, ..Default::default() });
    assert!(calls >= 7);
    assert_eq!((last.files_done, last.files_total, last.bytes_done, last.bytes_total), (7, 7, bytes, bytes));
    let files = [
        "Trip/a.jpg",
        "Trip/a.jpg.supplemental-metadata.json",
        "Trip/b.jpg",
        "Trip/b.jpg.supplemental-metadata.json",
        "Trip/clip.mp4",
        "Trip/metadata.json",
        "print-orders.json",
    ];
    assert_eq!(tree(&dest), files);
    let modified = |name: &str| fs::metadata(dest.join(name)).unwrap().modified().unwrap();
    assert_eq!(modified("Trip/a.jpg"), at(1000), "its sidecar came later");
    assert_eq!(modified("Trip/b.jpg"), at(2000));

    let roots = find_roots(&dest);
    assert_eq!(roots, [dest.clone()]);
    let library = scan(&roots, &mut |_| true).unwrap();
    assert_eq!((library.photos.len(), library.videos), (2, 1));

    let again = run(&parts, &dest);
    assert_eq!((again.files, again.already_there, again.failed), (0, 7, 0));
    assert_eq!(tree(&dest), files);
}

#[test]
fn existing_files_are_kept() {
    let tmp = TempDir::new();
    let parts = two_parts(&tmp);
    let dest = tmp.0.join("out");
    tmp.write("out/Trip/a.jpg", b"something else");
    for (files, already_there) in [(7, 0), (0, 7)] {
        let report = run(&parts, &dest);
        assert_eq!((report.files, report.already_there), (files, already_there));
        assert_eq!(fs::read(dest.join("Trip/a.jpg")).unwrap(), b"something else");
        assert_eq!(fs::read(dest.join("Trip/a (2).jpg")).unwrap(), b"photo a");
        assert_eq!(tree(&dest).len(), 8);
    }
}

#[test]
fn different_files_of_one_size_are_both_kept() {
    let tmp = TempDir::new();
    let zips = [b"one", b"two"].map(|data| zip_of(&[("Takeout/Google Photos/Trip/a.jpg", data)]));
    let parts = [tmp.write("1.zip", &zips[0]), tmp.write("2.zip", &zips[1]), tmp.write("3.zip", &zips[0])];
    let dest = tmp.0.join("out");
    assert_eq!((run(&parts, &dest).files, run(&parts, &dest).already_there), (2, 3));
    assert_eq!(tree(&dest), ["Trip/a (2).jpg", "Trip/a.jpg"]);
}

#[test]
fn nothing_leaves_the_destination() {
    let tmp = TempDir::new();
    let zip = zip_of(&[
        ("Takeout/Google Photos/Trip/a.jpg.json", b"{}"),
        ("Takeout/Google Photos/../../../up.jpg", b"1"),
        ("Takeout/Google Photos/Trip/../../../../up2.jpg", b"2"),
        ("/Takeout/Google Photos/C:/Windows/x.jpg", b"3"),
        ("Takeout\\Google Photos\\..\\..\\y.jpg", b"4"),
        ("Takeout/Google Photos/CON/nul.jpg", b"5"),
        ("Takeout/Google Photos/Trip. /what?.jpg", b"6"),
    ]);
    let parts = [tmp.write("in/evil.zip", &zip)];
    let report = run(&parts, &tmp.0.join("out/deep"));
    assert_eq!((report.files, report.failed), (7, 0));
    let expected = [
        "in/evil.zip",
        "out/deep/C_/Windows/x.jpg",
        "out/deep/Trip/a.jpg.json",
        "out/deep/Trip/up2.jpg",
        "out/deep/Trip__/what_.jpg",
        "out/deep/_CON/_nul.jpg",
        "out/deep/up.jpg",
        "out/deep/y.jpg",
    ];
    assert_eq!(tree(&tmp.0), expected);
}

#[test]
fn a_file_in_the_way_of_a_folder() {
    let tmp = TempDir::new();
    let zip = zip_of(&[
        ("Takeout/Google Photos/Trip", b"file"),
        ("Takeout/Google Photos/Trip/a.jpg", b"a"),
        ("Takeout/Google Photos/Other/a.jpg", b"a"),
    ]);
    let report = run(&[tmp.write("x.zip", &zip)], &tmp.0.join("out"));
    assert_eq!((report.files, report.failed), (2, 1));
}

#[test]
fn cancelling_keeps_whole_files() {
    let tmp = TempDir::new();
    let parts = two_parts(&tmp);
    let dest = tmp.0.join("out");
    assert!(import(&parts, &dest, true, &mut |p| p.files_done < 3).is_err());
    assert_eq!(tree(&dest).len(), 3);
    let report = import(&parts, &dest, true, &mut |_| true).unwrap();
    assert_eq!((report.files, report.already_there, report.dates_set), (4, 3, 2));
}

#[test]
fn damaged_entries_and_missing_parts() {
    let tmp = TempDir::new();
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    // The option also forces the 64-bit fields of files over 4 GB.
    let mut zip = zip_with(
        &[
            ("Takeout/Google Photos/Trip/a.jpg", b"first picture"),
            ("Takeout/Google Photos/Trip/b.jpg", b"second picture"),
        ],
        stored.large_file(true),
    );
    let at = zip.windows(5).position(|w| w == b"first").unwrap();
    zip[at] = b'F';
    let parts = [tmp.write("1.zip", &zip)];
    let report = run(&parts, &tmp.0.join("out"));
    assert_eq!((report.files, report.failed), (1, 1));
    assert_eq!(tree(&tmp.0.join("out")), ["Trip/b.jpg"]);

    for bad in [tmp.0.join("missing-002.zip"), tmp.write("broken-002.zip", b"PK")] {
        let parts = [parts[0].clone(), bad.clone()];
        let name = bad.file_name().unwrap().to_str().unwrap();
        assert!(plan_import(&parts).unwrap_err().to_string().contains(name));
        let error = import(&parts, &tmp.0.join("out"), false, &mut |_| true).unwrap_err();
        assert!(error.to_string().contains(name));
    }
}

#[test]
fn damaged_zips_do_no_harm() {
    let tmp = TempDir::new();
    let parts = two_parts(&tmp);
    let good = fs::read(&parts[0]).unwrap();
    let mut random = Random(5);
    for i in 0..3000 {
        let mut bytes = good.clone();
        random.corrupt(&mut bytes);
        // Some file systems flush a file that is overwritten in place, which is slow.
        let _ = fs::remove_file(tmp.0.join("bad.zip"));
        let zip = tmp.write("bad.zip", &bytes);
        is_export_zip(&zip);
        let _ = plan_import(std::slice::from_ref(&zip));
        let dest = tmp.0.join(format!("out/{}", i % 50));
        let _ = import(&[zip], &dest, i % 10 == 0, &mut |_| true);
    }
    let outside = tree(&tmp.0).into_iter().filter(|p| !p.starts_with("out/"));
    assert_eq!(outside.collect::<Vec<_>>(), ["bad.zip", "takeout-x-001.zip", "takeout-x-002.zip"]);
}
