use super::{at, sidecar, TempDir};
use crate::{find_roots, scan, Library};
use std::path::PathBuf;

fn names(library: &Library) -> Vec<&str> {
    library.photos.iter().map(|p| p.path.file_name().unwrap().to_str().unwrap()).collect()
}

fn read(roots: &[PathBuf]) -> Library {
    scan(roots, &mut |_| true).unwrap()
}

#[test]
fn roots_of_every_layout() {
    let tmp = TempDir::new();
    let photos = |part: &str| tmp.0.join(format!("all/{part}/Takeout/Google Fotók"));
    tmp.photo("all/takeout-1-001/Takeout/Google Fotók/Fotók 2023/a.jpg", b"a", 5);
    tmp.write("all/takeout-1-002/Takeout/Google Fotók/Trip/b.jpg", b"b");
    tmp.write("all/takeout-1-001/Takeout/Drive/Stuff/c.jpg", b"c");
    tmp.write("all/takeout-1-001/Takeout/archive_browser.html", b"");

    let (one, two) = (photos("takeout-1-001"), photos("takeout-1-002"));
    assert_eq!(find_roots(&tmp.0.join("all")), [one.clone(), two]);
    assert_eq!(find_roots(&tmp.0.join("all/takeout-1-001")), [one.clone()]);
    assert_eq!(find_roots(&tmp.0.join("all/takeout-1-001/Takeout")), [one.clone()]);
    assert_eq!(find_roots(&one), [one.clone()]);
    assert!(find_roots(&one.join("Fotók 2023")).is_empty());
    assert!(find_roots(&one.join("Fotók 2023/a.jpg")).is_empty());
    assert!(find_roots(&tmp.0.join("all/takeout-1-001/Takeout/Drive")).is_empty());

    tmp.photo("Imported/Trip/a.jpg", b"a", 5);
    assert_eq!(find_roots(&tmp.0.join("Imported")), [tmp.0.join("Imported")]);
    tmp.photo("Renamed/x/y/Trip/a.jpg", b"a", 5);
    assert_eq!(find_roots(&tmp.0.join("Renamed")), [tmp.0.join("Renamed/x/y")]);
}

#[test]
fn ordinary_folders_are_no_exports() {
    let tmp = TempDir::new();
    tmp.write("Pictures/2023/a.jpg", b"a");
    tmp.write("Pictures/2023/a.json", b"{}");
    tmp.write("Pictures/Trip/b.jpg", b"b");
    tmp.write("Pictures/empty/readme.txt", b"");
    assert!(find_roots(&tmp.0.join("Pictures")).is_empty());
    assert!(find_roots(&tmp.0.join("Pictures/2023")).is_empty());
    assert!(find_roots(&tmp.0.join("missing")).is_empty());

    // An import among other folders does not hide them, and neither does one among loose pictures.
    tmp.photo("Pictures/Import/Album/a.jpg", b"a", 5);
    assert!(find_roots(&tmp.0.join("Pictures")).is_empty());
    tmp.photo("Mixed/Album/a.jpg", b"a", 5);
    tmp.write("Mixed/b.jpg", b"b");
    assert!(find_roots(&tmp.0.join("Mixed")).is_empty());
}

#[test]
fn copies_edits_trash_and_videos() {
    let tmp = TempDir::new();
    tmp.photo("Fotos von 2022/old.jpg", b"old", 100);
    tmp.photo("Fotos von 2023/a.jpg", b"aaa", 500);
    tmp.photo("Fotos von 2023/b.jpg", b"b", 400);
    tmp.write("Fotos von 2023/b-bearbeitet.jpg", b"better");
    tmp.photo("Fotos von 2023/gone.jpg", b"x", 450);
    let trashed = sidecar("gone.jpg", 450).replace("{\"title", "{\"trashed\":true,\"title");
    tmp.write("Fotos von 2023/gone.jpg.supplemental-metadata.json", trashed.as_bytes());
    tmp.write("Fotos von 2023/lost.jpg", b"no sidecar");
    tmp.photo("Fotos von 2023/clip.mp4", b"movie", 460);
    tmp.write("Fotos von 2023/metadata.json", br#"{"title":"Fotos von 2023","access":"protected"}"#);
    tmp.write("Fotos von 2023/notes.txt", b"");

    tmp.photo("Berge 2023/a.jpg", b"aaa", 500);
    tmp.photo("Berge 2023/clip.mp4", b"movie", 460);
    tmp.photo("Alps/a.jpg", b"aaa", 500);
    tmp.photo("Alps/b.jpg", b"different", 401);
    tmp.write("shared_album_comments.json", b"{}");
    // Rejected pictures sit in a folder of their own and stay out of the library.
    tmp.write("Alps/_Rejected/blurred.jpg", b"rejected");
    tmp.write("Fotos von 2023/_Rejected/a.jpg", b"aaa");

    let library = read(std::slice::from_ref(&tmp.0));
    assert_eq!(names(&library), ["old.jpg", "b-bearbeitet.jpg", "b.jpg", "a.jpg", "lost.jpg"]);
    let a = &library.photos[3];
    assert_eq!(a.path, tmp.0.join("Fotos von 2023/a.jpg"));
    assert_eq!(a.albums, ["Fotos von 2023", "Alps", "Berge 2023"]);
    assert_eq!((a.size, a.taken), (3, Some(at(500))));
    // The album copies are not listed, but the photo knows where they are.
    let mut copies = a.copies.clone();
    copies.sort();
    assert_eq!(copies, [tmp.0.join("Alps/a.jpg"), tmp.0.join("Berge 2023/a.jpg")]);
    assert!(library.photos[4].copies.is_empty());
    assert_eq!(library.photos[1].taken, Some(at(400)));
    assert_eq!(library.photos[4].taken, None);
    assert!(library.photos[4].modified.is_some());
    let albums = [("Fotos von 2022", 1), ("Fotos von 2023", 3), ("Alps", 2), ("Berge 2023", 1)];
    assert_eq!(library.albums, albums.map(|(name, count)| (name.to_owned(), count)));
    assert_eq!((library.videos, library.duplicates), (1, 2));
}

/// A sidecar with people, a description and the favourite mark.
fn tagged(title: &str, taken: u64, people: &[&str], description: &str, favorite: bool) -> String {
    let people: Vec<_> = people.iter().map(|p| format!(r#"{{"name":"{p}"}}"#)).collect();
    let extra = format!(
        r#"{{"people":[{}],"description":"{description}","favorited":{favorite},"title"#,
        people.join(",")
    );
    sidecar(title, taken).replacen("{\"title", &extra, 1)
}

#[test]
fn people_favourites_and_descriptions() {
    let tmp = TempDir::new();
    let photo = |path: &str, bytes: &[u8], json: String| {
        tmp.write(path, bytes);
        tmp.write(&format!("{path}.json"), json.as_bytes());
    };
    photo("Photos from 2023/a.jpg", b"a", tagged("a.jpg", 1, &["Béla", "Anna", "Béla"], " ", false));
    photo("Alps/a.jpg", b"a", tagged("a.jpg", 1, &["Cili", "Anna"], "On the lake", true));
    photo("Beach/a.jpg", b"a", tagged("a.jpg", 1, &[], "Too late", false));
    photo("Photos from 2023/b.jpg", b"b", tagged("b.jpg", 2, &["Cili", "Anna"], "Edited", true));
    tmp.write("Photos from 2023/b-edited.jpg", b"better");
    // The copy without a sidecar comes first and learns from the other one.
    tmp.write("Photos from 2023/c.jpg", b"c");
    photo("Alps/c.jpg", b"c", tagged("c.jpg", 3, &["Dora"], "", true));
    tmp.write("Photos from 2023/lost.jpg", b"lost");
    let trashed = tagged("gone.jpg", 4, &["Emil"], "", false).replacen('{', "{\"trashed\":true,", 1);
    photo("Photos from 2023/gone.jpg", b"gone", trashed);
    photo("Photos from 2023/clip.mp4", b"clip", tagged("clip.mp4", 5, &["Emil"], "", false));

    let library = read(std::slice::from_ref(&tmp.0));
    assert_eq!(names(&library), ["a.jpg", "b-edited.jpg", "c.jpg", "lost.jpg"]);
    // An edited photo knows the original it stands in for; the others stand in for nothing.
    assert_eq!(library.photos[1].originals, [tmp.0.join("Photos from 2023/b.jpg")]);
    assert!(library.photos[0].originals.is_empty() && library.photos[2].originals.is_empty());
    let known = |i: usize| {
        let p = &library.photos[i];
        (p.people.iter().map(String::as_str).collect::<Vec<_>>(), p.favorite, p.description.as_deref())
    };
    assert_eq!(known(0), (vec!["Béla", "Anna", "Cili"], true, Some("On the lake")));
    assert_eq!(known(1), (vec!["Cili", "Anna"], true, Some("Edited")));
    assert_eq!(known(2), (vec!["Dora"], true, None));
    assert_eq!(known(3), (vec![], false, None));
    assert_eq!(library.photos[2].taken, Some(at(3)));
    let people = [("Anna", 2), ("Cili", 2), ("Béla", 1), ("Dora", 1)];
    assert_eq!(library.people, people.map(|(name, count)| (name.to_owned(), count)));
}

#[test]
fn an_album_in_two_parts() {
    let tmp = TempDir::new();
    let roots = ["1", "2"].map(|part| tmp.0.join(format!("takeout-{part}/Takeout/Google Photos")));
    tmp.write("takeout-1/Takeout/Google Photos/Trip/a.jpg", b"a");
    tmp.write("takeout-2/Takeout/Google Photos/Trip/a.jpg.json", sidecar("a.jpg", 7).as_bytes());
    tmp.photo("takeout-2/Takeout/Google Photos/Trip/b.jpg", b"b", 6);
    tmp.write("takeout-1/Takeout/Google Photos/Trip/b-edited.jpg", b"bb");
    assert_eq!(find_roots(&tmp.0), roots);
    let library = read(&roots);
    assert_eq!(names(&library), ["b-edited.jpg", "a.jpg"]);
    assert_eq!(library.photos[1].taken, Some(at(7)));
    assert_eq!(library.albums, [("Trip".to_owned(), 2)]);
    assert_eq!(library.roots, roots);
}

#[test]
fn scanning_can_be_cancelled() {
    let tmp = TempDir::new();
    tmp.photo("Trip/a.jpg", b"a", 5);
    assert!(scan(std::slice::from_ref(&tmp.0), &mut |_| false).is_err());
    assert!(scan(&[tmp.0.join("missing")], &mut |_| true).is_err());
    assert_eq!(read(&[]), Library::default());
}

/// `cargo test --release -p glint-takeout -- --ignored --nocapture` times a big export.
#[test]
#[ignore = "takes a while"]
fn big_export() {
    let tmp = TempDir::new();
    for i in 0..20_000 {
        tmp.photo(&format!("Photos from {}/IMG_{i:05}.jpg", 2010 + i % 10), &[0; 64], 1_500_000_000 + i);
    }
    let start = std::time::Instant::now();
    let library = read(std::slice::from_ref(&tmp.0));
    println!("{} photos in {:?}", library.photos.len(), start.elapsed());
    assert_eq!(library.photos.len(), 20_000);
}
