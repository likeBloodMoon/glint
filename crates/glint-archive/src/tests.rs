mod sevenz;

use super::*;
use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("glint-archive-test-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn cache(&self) -> PathBuf {
        self.0.join("cache")
    }

    fn archive(&self, bytes: &[u8]) -> PathBuf {
        let path = self.0.join("book.cbz");
        fs::write(&path, bytes).unwrap();
        path
    }

    /// Everything directly inside the temp folder except the cache.
    fn outside(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        entries.filter(|n| n != "cache" && n != "book.cbz").collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stored() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

fn deflated() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
}

fn zip_with(entries: &[(&str, &[u8])], options: SimpleFileOptions) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Archive whose entries hold their own name.
fn zip_of(names: &[&str]) -> Vec<u8> {
    let entries: Vec<_> = names.iter().map(|n| (*n, n.as_bytes())).collect();
    zip_with(&entries, deflated())
}

const LOCAL: &[u8] = b"PK\x03\x04";
const CENTRAL: &[u8] = b"PK\x01\x02";

/// Offset of the `n`th header with this signature.
fn header(zip: &[u8], signature: &[u8], n: usize) -> usize {
    zip.windows(4).enumerate().filter(|(_, w)| *w == signature).nth(n).unwrap().0
}

/// Overwrite a field of entry `n` in both its local and its central header (which starts 2 bytes later).
fn patch(zip: &mut [u8], n: usize, local_offset: usize, value: &[u8]) {
    for (signature, offset) in [(LOCAL, local_offset), (CENTRAL, local_offset + 2)] {
        let at = header(zip, signature, n) + offset;
        zip[at..at + value.len()].copy_from_slice(value);
    }
}

const FLAGS: usize = 6;
const METHOD: usize = 8;
const UNPACKED_SIZE: usize = 22;

fn simple(archive: &Path, cache: &Path) -> Result<Unpacked> {
    unpack(archive, cache, &mut |_| {}, &mut |_, _| true)
}

fn names(unpacked: &Unpacked) -> Vec<String> {
    unpacked.files.iter().map(|f| f.file_name().unwrap().to_str().unwrap().to_owned()).collect()
}

fn contents(unpacked: &Unpacked) -> Vec<String> {
    unpacked.files.iter().map(|f| fs::read_to_string(f).unwrap()).collect()
}

fn unpacked_folders(cache: &Path) -> usize {
    fs::read_dir(cache).map_or(0, |d| d.flatten().filter(|e| e.path().is_dir()).count())
}

#[test]
fn recognises_archives_by_extension() {
    for name in ["a.zip", "a.CBZ", "dir/b.Zip"] {
        assert!(is_archive(Path::new(name)), "{name}");
    }
    for name in ["a.rar", "zip", "a.zip.png", ".cbz"] {
        assert!(!is_archive(Path::new(name)), "{name}");
    }
}

#[test]
fn pages_come_in_reading_order() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&[
        "Ch 10/page1.jpg",
        "Ch 2/page10.jpg",
        "ch 2/Page9.jpg",
        "Ch 2/extra/a.png",
        "Ch 1/page2.jpg",
        "Ch 1/page10.jpg",
        "Ch 1/page1.jpg",
        "0 cover.png",
    ]));
    let unpacked = simple(&archive, &tmp.cache()).unwrap();
    let expected = [
        "0 cover.png",
        "Ch 1/page1.jpg",
        "Ch 1/page2.jpg",
        "Ch 1/page10.jpg",
        "Ch 2/extra/a.png",
        "ch 2/Page9.jpg",
        "Ch 2/page10.jpg",
        "Ch 10/page1.jpg",
    ];
    assert_eq!(contents(&unpacked), expected);
    assert_eq!(names(&unpacked)[1], "0002 Ch 1 - page1.jpg");
    assert_eq!(unpacked.dir, unpack_dir(&archive, &tmp.cache()));
    assert_eq!(unpacked.skipped, 0);

    let mut sorted = names(&unpacked);
    sorted.reverse();
    sorted.sort_by(|a, b| glint_folder::natural_cmp(a, b));
    assert_eq!(sorted, names(&unpacked));
}

#[test]
fn hostile_names_stay_inside() {
    let tmp = TempDir::new();
    let long = format!("{}/{}.jpg", "d".repeat(300), "ü".repeat(300));
    let archive = tmp.archive(&zip_of(&[
        "../../evil.png",
        "C:\\x.png",
        "/abs.png",
        "..\\..\\back.png",
        "a<b>|?*.png",
        "NUL.png",
        &long,
    ]));
    let unpacked = simple(&archive, &tmp.cache()).unwrap();
    assert_eq!(unpacked.files.len(), 7);
    let on_disk = fs::read_dir(&unpacked.dir).unwrap().count();
    assert_eq!(on_disk, 8, "the pictures and the marker");
    for file in &unpacked.files {
        assert_eq!(file.parent(), Some(&*unpacked.dir));
        assert!(file.is_file());
        assert!(file.to_str().unwrap().chars().count() < 240);
    }
    assert!(tmp.outside().is_empty());
}

#[test]
fn other_files_folders_and_links_are_ignored() {
    let tmp = TempDir::new();
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.add_directory("folder.jpg", stored()).unwrap();
    zip.add_symlink("link.png", "/etc/passwd", stored()).unwrap();
    for name in ["ComicInfo.xml", "Thumbs.db", "__MACOSX/._1.jpg", "._1.jpg", "folder.jpg/1.jpg"] {
        zip.start_file(name, stored()).unwrap();
        zip.write_all(b"x").unwrap();
    }
    let archive = tmp.archive(&zip.finish().unwrap().into_inner());
    let unpacked = simple(&archive, &tmp.cache()).unwrap();
    assert_eq!(names(&unpacked), ["0001 folder.jpg - 1.jpg"]);
    assert_eq!(unpacked.skipped, 0);
}

#[test]
fn first_page_is_announced_once_before_the_rest() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["3.png", "1.png", "2.png"]));
    let announced = RefCell::new(Vec::new());
    let mut calls = Vec::new();
    let unpacked = unpack(
        &archive,
        &tmp.cache(),
        &mut |page| {
            assert_eq!(fs::read(page).unwrap(), b"1.png");
            assert_eq!(fs::read_dir(page.parent().unwrap()).unwrap().count(), 1);
            announced.borrow_mut().push(page.to_path_buf());
        },
        &mut |done, total| {
            assert_eq!(announced.borrow().len(), 1);
            calls.push((done, total));
            true
        },
    )
    .unwrap();
    assert_eq!(announced.into_inner(), [unpacked.files[0].clone()]);
    assert_eq!(calls, [(1, 3), (2, 3), (3, 3)]);
}

#[test]
fn cancel_removes_the_folder() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["1.png", "2.png", "3.png"]));
    let result = unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |done, _| done < 2);
    assert!(matches!(result, Err(GlintError::Other(m)) if m == "cancelled"));
    assert_eq!(unpacked_folders(&tmp.cache()), 0);
    assert_eq!(simple(&archive, &tmp.cache()).unwrap().files.len(), 3);
}

#[test]
fn complete_folder_is_reused_without_the_archive() {
    let tmp = TempDir::new();
    let mut bytes = zip_of(&["1.png", "2.png"]);
    patch(&mut bytes, 1, FLAGS, &[1, 0]);
    let archive = tmp.archive(&bytes);
    let before = simple(&archive, &tmp.cache()).unwrap();
    assert_eq!((before.files.len(), before.skipped), (1, 1));

    let modified = fs::metadata(&archive).unwrap().modified().unwrap();
    fs::write(&archive, vec![0; bytes.len()]).unwrap();
    File::options().write(true).open(&archive).unwrap().set_modified(modified).unwrap();
    let first = RefCell::new(Vec::new());
    let again =
        unpack(&archive, &tmp.cache(), &mut |p| first.borrow_mut().push(p.to_path_buf()), &mut |_, _| false).unwrap();
    assert_eq!(again, before);
    assert_eq!(first.into_inner(), [before.files[0].clone()]);
}

#[test]
fn incomplete_folder_is_unpacked_again() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["1.png", "2.png"]));
    let dir = unpack_dir(&archive, &tmp.cache());
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("0001.part"), b"half").unwrap();
    let unpacked = simple(&archive, &tmp.cache()).unwrap();
    assert!(!dir.join("0001.part").exists());

    fs::remove_file(&unpacked.files[1]).unwrap();
    assert_eq!(contents(&simple(&archive, &tmp.cache()).unwrap()), ["1.png", "2.png"]);
}

#[test]
fn changed_archive_gets_a_new_folder() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["1.png"]));
    let old = simple(&archive, &tmp.cache()).unwrap();
    tmp.archive(&zip_of(&["1.png", "2.png"]));
    let new = simple(&archive, &tmp.cache()).unwrap();
    assert_ne!(old.dir, new.dir);
    assert_eq!(new.files.len(), 2);

    let file = File::options().write(true).open(&archive).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    assert_ne!(unpack_dir(&archive, &tmp.cache()), new.dir);
}

#[test]
fn bad_entries_are_skipped_and_counted() {
    let tmp = TempDir::new();
    let body = [7u8; 5000];
    let entries: Vec<(String, &[u8])> = (1..=7).map(|i| (format!("{i}.png"), &body[..])).collect();
    let entries: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (n.as_str(), *d)).collect();
    let mut bytes = zip_with(&entries, stored());

    let data_of = |zip: &[u8], n| header(zip, LOCAL, n) + 30 + "1.png".len();
    let flipped = data_of(&bytes, 0) + 100;
    bytes[flipped] ^= 1;
    patch(&mut bytes, 1, FLAGS, &[1, 0]);
    patch(&mut bytes, 2, METHOD, &[12, 0]);
    patch(&mut bytes, 3, UNPACKED_SIZE, &4999u32.to_le_bytes());
    patch(&mut bytes, 4, UNPACKED_SIZE, &5001u32.to_le_bytes());
    // Deflate method over bytes that are not a deflate stream.
    patch(&mut bytes, 5, METHOD, &[8, 0]);

    let unpacked = simple(&tmp.archive(&bytes), &tmp.cache()).unwrap();
    assert_eq!(names(&unpacked), ["0007 7.png"]);
    assert_eq!(unpacked.skipped, 6);
    assert_eq!(fs::read_dir(&unpacked.dir).unwrap().count(), 2, "no partial files left");
}

#[test]
fn truncated_data_is_skipped() {
    let tmp = TempDir::new();
    let mut bytes = zip_with(&[("1.png", b"fine"), ("2.png", &[9; 4000])], stored());
    // The last entry claims more data than the file has.
    let sizes = 0x00ff_ffffu32.to_le_bytes();
    patch(&mut bytes, 1, UNPACKED_SIZE, &sizes);
    patch(&mut bytes, 1, UNPACKED_SIZE - 4, &sizes);
    let unpacked = simple(&tmp.archive(&bytes), &tmp.cache()).unwrap();
    assert_eq!((unpacked.files.len(), unpacked.skipped), (1, 1));
}

#[test]
fn nothing_usable_is_an_error() {
    let tmp = TempDir::new();
    let mut bytes = zip_of(&["1.png"]);
    patch(&mut bytes, 0, FLAGS, &[1, 0]);
    let result = simple(&tmp.archive(&bytes), &tmp.cache());
    assert!(matches!(result, Err(GlintError::Unsupported(m)) if m.contains("encrypted")));
    assert_eq!(unpacked_folders(&tmp.cache()), 0);
}

#[test]
fn limits_hold() {
    let tmp = TempDir::new();
    let zeros = [0u8; 300_000];
    let run = |limits: Limits, bytes: &[u8]| {
        let _ = fs::remove_dir_all(tmp.cache());
        unpack_within(&limits, &tmp.archive(bytes), &tmp.cache(), &mut |_| {}, &mut |_, _| true).unwrap()
    };
    let entries: [(&str, &[u8]); 4] = [("1.png", b"a"), ("2.png", &zeros), ("3.png", b"bc"), ("4.png", b"d")];
    let bytes = zip_with(&entries, deflated());

    let count = run(Limits { pictures: 3, ..LIMITS }, &bytes);
    assert_eq!((names(&count).len(), count.skipped), (3, 1));

    let size = run(Limits { picture_bytes: 299_999, ..LIMITS }, &bytes);
    assert_eq!(names(&size), ["0001 1.png", "0003 3.png", "0004 4.png"]);
    assert_eq!(size.skipped, 1);

    let total = run(Limits { total_bytes: 300_002, ..LIMITS }, &bytes);
    assert_eq!(names(&total), ["0001 1.png", "0002 2.png", "0004 4.png"]);

    // A bomb that claims to be tiny.
    let mut bomb = bytes;
    patch(&mut bomb, 1, UNPACKED_SIZE, &[10, 0, 0, 0]);
    let bomb = run(LIMITS, &bomb);
    assert_eq!((names(&bomb).len(), bomb.skipped), (3, 1));
}

#[test]
fn unusable_archives_are_plain_errors() {
    let tmp = TempDir::new();
    let empty = simple(&tmp.archive(&zip_of(&["readme.txt"])), &tmp.cache());
    assert!(matches!(empty, Err(GlintError::Unsupported(m)) if m == "There are no pictures in this archive"));

    let good = zip_of(&["1.png"]);
    let mut broken_directory = good.clone();
    let at = header(&good, CENTRAL, 0);
    broken_directory[at..at + 4].fill(0);
    for bytes in [&b"not a zip at all"[..], b"", &good[..good.len() - 30], &broken_directory] {
        let result = simple(&tmp.archive(bytes), &tmp.cache());
        assert!(matches!(result, Err(GlintError::Decode(m)) if m == "This archive is damaged or not a zip file"));
    }
    assert!(matches!(simple(&tmp.0.join("missing.zip"), &tmp.cache()), Err(GlintError::Io(_))));
    assert_eq!(unpacked_folders(&tmp.cache()), 0);
}

#[test]
fn write_failure_is_an_io_error() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["1.png", "2.png"]));
    let dir = unpack_dir(&archive, &tmp.cache());
    let result = unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |_, _| {
        fs::remove_dir_all(&dir).unwrap();
        true
    });
    assert!(matches!(result, Err(GlintError::Io(_))));
    assert!(!dir.exists());
}

#[test]
fn stored_times_are_kept() {
    let tmp = TempDir::new();
    let time = |y, mo, d, h, mi, s| stored().last_modified_time(DateTime::from_date_and_time(y, mo, d, h, mi, s).unwrap());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("1.png", time(2024, 2, 29, 12, 30, 58)).unwrap();
    zip.start_file("2.png", time(1980, 1, 1, 0, 0, 0)).unwrap();
    zip.start_file("3.png", time(2100, 3, 1, 0, 0, 0)).unwrap();
    let unpacked = simple(&tmp.archive(&zip.finish().unwrap().into_inner()), &tmp.cache()).unwrap();
    let secs = |i: usize| {
        let modified = fs::metadata(&unpacked.files[i]).unwrap().modified().unwrap();
        modified.duration_since(UNIX_EPOCH).unwrap().as_secs()
    };
    assert_eq!([secs(0), secs(1), secs(2)], [1_709_209_858, 315_532_800, 4_107_542_400]);
}

#[test]
fn simultaneous_unpacking_is_shared() {
    let tmp = TempDir::new();
    let many: Vec<String> = (0..200).map(|i| format!("{i}.png")).collect();
    let archive = tmp.archive(&zip_of(&many.iter().map(String::as_str).collect::<Vec<_>>()));
    let cache = tmp.cache();
    std::thread::scope(|s| {
        let runs: Vec<_> = (0..4).map(|_| s.spawn(|| simple(&archive, &cache).unwrap())).collect();
        for run in runs {
            assert_eq!(contents(&run.join().unwrap()), many);
        }
    });
}

/// Unpack a one-picture archive of `bytes` bytes, last used `age` seconds ago.
fn cached(tmp: &TempDir, name: &str, bytes: usize, age: u64) -> PathBuf {
    let archive = tmp.0.join(name);
    fs::write(&archive, zip_with(&[("1.png", &vec![1; bytes])], stored())).unwrap();
    let dir = simple(&archive, &tmp.cache()).unwrap().dir;
    let marker = File::options().write(true).open(dir.join("complete")).unwrap();
    marker.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
    dir
}

#[test]
fn prune_by_age_and_by_size() {
    let tmp = TempDir::new();
    let old = cached(&tmp, "a.zip", 1000, 500);
    let middle = cached(&tmp, "b.zip", 10_000, 200);
    let recent = cached(&tmp, "c.zip", 1000, 10);
    let hour = Duration::from_secs(3600);

    assert_eq!(prune(&tmp.cache(), hour, u64::MAX), 0);
    assert!((1000..1100).contains(&prune(&tmp.cache(), Duration::from_secs(300), u64::MAX)));
    assert!(!old.exists() && middle.exists() && recent.exists());

    assert!((10_000..10_100).contains(&prune(&tmp.cache(), hour, 5000)));
    assert!(!middle.exists() && recent.exists());

    prune(&tmp.cache(), hour, 0);
    assert_eq!(fs::read_dir(tmp.cache()).unwrap().count(), 0, "lock files go too");
    assert_eq!(prune(&tmp.0.join("missing"), hour, 0), 0);
}

#[test]
fn reuse_keeps_a_folder_young() {
    let tmp = TempDir::new();
    let dir = cached(&tmp, "a.zip", 10, 5000);
    simple(&tmp.0.join("a.zip"), &tmp.cache()).unwrap();
    assert_eq!(prune(&tmp.cache(), Duration::from_secs(1000), u64::MAX), 0);
    assert!(dir.exists());
}

#[test]
fn prune_leaves_everything_else_alone() {
    let tmp = TempDir::new();
    let precious = tmp.0.join("0123456789abcdef");
    fs::create_dir_all(&precious).unwrap();
    fs::write(precious.join("photo.jpg"), b"x").unwrap();
    let cache = tmp.cache();
    fs::create_dir_all(cache.join("holiday")).unwrap();
    fs::write(cache.join("holiday/photo.jpg"), b"x").unwrap();
    fs::write(cache.join("notes.lock"), b"x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&precious, cache.join("fedcba9876543210")).unwrap();

    assert_eq!(prune(&cache, Duration::ZERO, 0), 0);
    assert!(precious.join("photo.jpg").exists());
    assert!(cache.join("holiday/photo.jpg").exists());
    assert!(cache.join("notes.lock").exists());
}

#[test]
fn prune_spares_a_folder_being_unpacked() {
    let tmp = TempDir::new();
    let archive = tmp.archive(&zip_of(&["1.png", "2.png"]));
    let freed = Cell::new(0);
    let unpacked = unpack(&archive, &tmp.cache(), &mut |_| {}, &mut |_, _| {
        freed.set(freed.get() + prune(&tmp.cache(), Duration::ZERO, 0));
        true
    })
    .unwrap();
    assert_eq!(freed.get(), 0);
    assert_eq!(contents(&unpacked), ["1.png", "2.png"]);
}

#[test]
fn thousands_of_small_pictures_unpack_quickly() {
    let tmp = TempDir::new();
    let body: Vec<u8> = (0..20_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let many: Vec<String> = (0..2000).map(|i| format!("Vol {}/page{i}.jpg", i / 200)).collect();
    let entries: Vec<(&str, &[u8])> = many.iter().map(|n| (n.as_str(), &body[..])).collect();
    let archive = tmp.archive(&zip_with(&entries, stored()));

    let start = Instant::now();
    let first = Cell::new(None);
    let unpacked =
        unpack(&archive, &tmp.cache(), &mut |_| first.set(Some(start.elapsed())), &mut |_, _| true).unwrap();
    let all = start.elapsed();
    let start = Instant::now();
    simple(&archive, &tmp.cache()).unwrap();
    println!("2000 pictures: first {:?}, all {all:?}, reuse {:?}", first.get().unwrap(), start.elapsed());
    assert_eq!(unpacked.files.len(), 2000);
    assert!(all < Duration::from_secs(20));
}
