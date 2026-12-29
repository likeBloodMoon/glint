use crate::natural::{lower, natural_cmp};
use glint_core::{is_supported_path, FileEntry, ImageFormat, Result, SortKey};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};

/// The sorted images being browsed.
#[derive(Clone, Debug)]
pub struct Listing {
    pub dir: PathBuf,
    pub entries: Vec<FileEntry>,
    pub sort: SortKey,
    pub ascending: bool,
}

impl Listing {
    /// A listing with no folder and no files.
    pub fn empty() -> Self {
        Self { dir: PathBuf::new(), entries: Vec::new(), sort: SortKey::default(), ascending: true }
    }

    /// Lists the supported, non-hidden images directly inside `dir`.
    pub fn scan(dir: &Path, sort: SortKey, ascending: bool) -> Result<Self> {
        let dir = std::path::absolute(dir)?;
        let mut entries = Vec::new();
        for item in fs::read_dir(&dir)?.flatten() {
            let name = item.file_name();
            if !is_supported_path(Path::new(&name)) {
                continue;
            }
            let Ok(mut meta) = item.metadata() else { continue };
            if is_hidden(&meta) {
                continue;
            }
            let path = item.path();
            if meta.is_symlink() {
                match fs::metadata(&path) {
                    Ok(target) => meta = target,
                    Err(_) => continue,
                }
            }
            if meta.is_file() {
                entries.push(entry(path, &meta));
            }
        }
        Ok(Self::sorted(dir, entries, sort, ascending))
    }

    /// Lists the folder containing `file` and returns the file's index. The file itself is always included,
    /// even if it is hidden or has an unsupported extension. A folder is scanned with index 0.
    pub fn open_for_file(file: &Path, sort: SortKey, ascending: bool) -> Result<(Self, usize)> {
        let file = std::path::absolute(file)?;
        let meta = fs::metadata(&file)?;
        if meta.is_dir() {
            return Ok((Self::scan(&file, sort, ascending)?, 0));
        }
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        // A readable file in an unlistable folder can still be shown on its own.
        let mut listing = Self::scan(&dir, sort, ascending)
            .unwrap_or_else(|_| Self { dir, entries: Vec::new(), sort, ascending });
        let index = listing.index_of(&file).or_else(|| listing.index_of_short_name(&file));
        let index = index.unwrap_or_else(|| listing.insert(entry(file, &meta)));
        Ok((listing, index))
    }

    /// Builds a listing from explicitly chosen files. Folders, missing files and duplicates are dropped;
    /// unsupported extensions are kept because the user picked them.
    pub fn from_paths(paths: &[PathBuf], sort: SortKey, ascending: bool) -> Self {
        let mut seen = HashSet::with_capacity(paths.len());
        let mut entries = Vec::with_capacity(paths.len());
        for path in paths {
            let Ok(path) = std::path::absolute(path) else { continue };
            let Ok(meta) = fs::metadata(&path) else { continue };
            let key = if cfg!(windows) { path.to_string_lossy().to_lowercase().into() } else { path.clone() };
            if meta.is_file() && seen.insert(key) {
                entries.push(entry(path, &meta));
            }
        }
        let dir = entries.first().and_then(|e| e.path.parent()).map(Path::to_path_buf).unwrap_or_default();
        Self::sorted(dir, entries, sort, ascending)
    }

    /// A listing of files gathered elsewhere (a whole photo library, say), sorted like any other.
    pub fn from_entries(dir: PathBuf, entries: Vec<FileEntry>, sort: SortKey, ascending: bool) -> Self {
        Self::sorted(dir, entries, sort, ascending)
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when there are no files.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The file at `index`.
    pub fn get(&self, index: usize) -> Option<&FileEntry> {
        self.entries.get(index)
    }

    /// Position of `path`, ignoring case on Windows.
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        let find = |p: &Path| self.entries.iter().position(|e| same_path(&e.path, p));
        find(path).or_else(|| if path.is_absolute() { None } else { find(&std::path::absolute(path).ok()?) })
    }

    /// Changes the sort order and returns the new index of the entry that was at `keep`.
    pub fn resort(&mut self, sort: SortKey, ascending: bool, keep: usize) -> usize {
        let kept = self.entries.get(keep).map(|e| e.path.clone());
        self.sort = sort;
        self.ascending = ascending;
        self.entries.sort_unstable_by(|a, b| compare(a, b, sort, ascending));
        kept.and_then(|p| self.entries.iter().position(|e| e.path == p)).unwrap_or(0)
    }

    /// The index after `current`; `None` when there is nowhere else to go.
    pub fn next_index(&self, current: usize, wrap: bool) -> Option<usize> {
        let len = self.len();
        match current.saturating_add(1) {
            next if next < len => Some(next),
            _ if wrap && len > 1 => Some(0),
            _ => None,
        }
    }

    /// The index before `current`; `None` when there is nowhere else to go.
    pub fn prev_index(&self, current: usize, wrap: bool) -> Option<usize> {
        let len = self.len();
        match current.min(len) {
            0 if wrap && len > 1 => Some(len - 1),
            0 => None,
            i => Some(i - 1),
        }
    }

    /// Drops an entry and returns the index to show afterwards, `None` if the listing is now empty.
    pub fn remove(&mut self, index: usize) -> Option<usize> {
        if index < self.len() {
            self.entries.remove(index);
        }
        self.len().checked_sub(1).map(|last| index.min(last))
    }

    /// Points an entry at `new_path`, moves it to its sorted place and returns its new index.
    /// Any other entry that already had that path is dropped, since the rename replaced it.
    pub fn rename(&mut self, index: usize, new_path: PathBuf) -> usize {
        if index >= self.len() {
            return self.len().saturating_sub(1);
        }
        let old = self.entries.remove(index);
        self.entries.retain(|e| !same_path(&e.path, &new_path));
        self.insert(FileEntry {
            name: display_name(&new_path),
            format: ImageFormat::from_path(&new_path),
            path: new_path,
            ..old
        })
    }

    /// Indices around `current` in preload order: +1, -1, +2, -2, ... without repeats.
    pub fn neighbors(&self, current: usize, radius: usize, wrap: bool) -> Vec<usize> {
        let len = self.len();
        if len < 2 {
            return Vec::new();
        }
        let current = current.min(len - 1);
        let reach = radius.min(if wrap { len / 2 } else { len - 1 });
        let mut out = Vec::with_capacity(reach * 2);
        for d in 1..=reach {
            if wrap {
                let (after, before) = ((current + d) % len, (current + len - d) % len);
                out.push(after);
                if before != after {
                    out.push(before);
                }
            } else {
                if current + d < len {
                    out.push(current + d);
                }
                if d <= current {
                    out.push(current - d);
                }
            }
        }
        out
    }

    fn sorted(dir: PathBuf, mut entries: Vec<FileEntry>, sort: SortKey, ascending: bool) -> Self {
        entries.sort_unstable_by(|a, b| compare(a, b, sort, ascending));
        Self { dir, entries, sort, ascending }
    }

    fn insert(&mut self, entry: FileEntry) -> usize {
        let index = self.entries.partition_point(|e| compare(e, &entry, self.sort, self.ascending).is_lt());
        self.entries.insert(index, entry);
        index
    }

    /// Windows may hand us an 8.3 name such as `IMG_12~1.JPG`; look the file up by its long name.
    fn index_of_short_name(&self, file: &Path) -> Option<usize> {
        if !cfg!(windows) || !file.to_string_lossy().contains('~') {
            return None;
        }
        let long = fs::canonicalize(file).ok()?;
        self.index_of(&self.dir.join(long.file_name()?))
    }
}

fn entry(path: PathBuf, meta: &Metadata) -> FileEntry {
    FileEntry {
        name: display_name(&path),
        size: meta.len(),
        modified: meta.modified().ok(),
        format: ImageFormat::from_path(&path),
        path,
    }
}

fn display_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[cfg(windows)]
fn is_hidden(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

#[cfg(not(windows))]
fn is_hidden(_: &Metadata) -> bool {
    false
}

/// `ascending` flips the chosen key only: ties always run in ascending natural name order.
fn compare(a: &FileEntry, b: &FileEntry, sort: SortKey, ascending: bool) -> Ordering {
    let by_name = || natural_cmp(&a.name, &b.name);
    let key = match sort {
        SortKey::Name => by_name(),
        SortKey::Modified => a.modified.cmp(&b.modified),
        SortKey::Size => a.size.cmp(&b.size),
        SortKey::Type => extension(a).cmp(extension(b)),
    };
    let key = if ascending { key } else { key.reverse() };
    key.then_with(by_name).then_with(|| a.path.cmp(&b.path))
}

fn extension(e: &FileEntry) -> impl Iterator<Item = u8> + '_ {
    let ext = e.path.extension().map(OsStr::as_encoded_bytes).unwrap_or_default();
    ext.iter().map(u8::to_ascii_lowercase)
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(windows) && same_path_ignoring_case(a, b))
}

/// Compares from the file name backwards, so siblings differ on the first step.
fn same_path_ignoring_case(a: &Path, b: &Path) -> bool {
    let (mut a, mut b) = (a.components().rev(), b.components().rev());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                let (x, y) = (x.as_os_str().to_string_lossy(), y.as_os_str().to_string_lossy());
                if !x.chars().map(lower).eq(y.chars().map(lower)) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::time::{Duration, SystemTime};

    fn names(l: &Listing) -> Vec<&str> {
        l.entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn fake(files: &[(&str, u64, u64)]) -> Listing {
        let entries = files
            .iter()
            .map(|&(name, size, secs)| FileEntry {
                path: Path::new("/pics").join(name),
                name: name.into(),
                size,
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
                format: ImageFormat::from_path(Path::new(name)),
            })
            .collect();
        Listing::sorted("/pics".into(), entries, SortKey::Name, true)
    }

    fn numbered(n: usize) -> Listing {
        let names: Vec<_> = (0..n).map(|i| format!("{i}.png")).collect();
        fake(&names.iter().map(|n| (n.as_str(), 1, 1)).collect::<Vec<_>>())
    }

    #[test]
    fn scan_keeps_only_images_in_natural_order() {
        let t = TempDir::new("scan");
        for f in ["img10.png", "IMG2.JPG", "img1.webp", "notes.txt", "noext"] {
            t.file(f, 3);
        }
        fs::create_dir(t.0.join("folder.png")).unwrap();
        let l = Listing::scan(&t.0, SortKey::Name, true).unwrap();
        assert_eq!(names(&l), ["img1.webp", "IMG2.JPG", "img10.png"]);
        assert_eq!(l.dir, t.0);
        assert_eq!((l.entries[1].size, l.entries[1].format), (3, ImageFormat::Jpeg));
        assert!(l.entries[1].modified.is_some());
        assert!(Listing::scan(&t.0.join("missing"), SortKey::Name, true).is_err());
    }

    #[test]
    fn open_for_file_finds_or_inserts() {
        let t = TempDir::new("open");
        t.file("a1.png", 1);
        let b = t.file("a10.png", 1);
        let odd = t.file("a2.dat", 1);
        let (l, i) = Listing::open_for_file(&b, SortKey::Name, true).unwrap();
        assert_eq!((l.len(), i), (2, 1));
        let (l, i) = Listing::open_for_file(&odd, SortKey::Name, true).unwrap();
        assert_eq!((names(&l), i), (vec!["a1.png", "a2.dat", "a10.png"], 1));
        let (l, i) = Listing::open_for_file(&t.0, SortKey::Name, false).unwrap();
        assert_eq!((names(&l), i), (vec!["a10.png", "a1.png"], 0));
        assert!(Listing::open_for_file(&t.0.join("gone.png"), SortKey::Name, true).is_err());
    }

    #[test]
    fn from_paths_drops_folders_missing_and_duplicates() {
        let t = TempDir::new("paths");
        let (b, a) = (t.file("b.png", 1), t.file("a.bin", 1));
        let l = Listing::from_paths(&[b.clone(), a, b, t.0.clone(), t.0.join("gone.png")], SortKey::Name, true);
        assert_eq!(names(&l), ["a.bin", "b.png"]);
        assert_eq!(l.dir, t.0);
        assert!(Listing::from_paths(&[], SortKey::Name, true).is_empty());
    }

    #[test]
    fn every_sort_key_both_ways() {
        let mut l = fake(&[("c10.png", 5, 30), ("c2.PNG", 5, 10), ("a.jpg", 9, 20), ("b.gif", 1, 20)]);
        let mut check = |key, asc, want: [&str; 4]| {
            l.resort(key, asc, 0);
            assert_eq!(names(&l), want, "{key:?} ascending={asc}");
        };
        check(SortKey::Name, true, ["a.jpg", "b.gif", "c2.PNG", "c10.png"]);
        check(SortKey::Name, false, ["c10.png", "c2.PNG", "b.gif", "a.jpg"]);
        check(SortKey::Size, true, ["b.gif", "c2.PNG", "c10.png", "a.jpg"]);
        check(SortKey::Size, false, ["a.jpg", "c2.PNG", "c10.png", "b.gif"]);
        check(SortKey::Modified, true, ["c2.PNG", "a.jpg", "b.gif", "c10.png"]);
        check(SortKey::Modified, false, ["c10.png", "a.jpg", "b.gif", "c2.PNG"]);
        check(SortKey::Type, true, ["b.gif", "a.jpg", "c2.PNG", "c10.png"]);
        check(SortKey::Type, false, ["c2.PNG", "c10.png", "a.jpg", "b.gif"]);
    }

    #[test]
    fn resort_follows_the_kept_entry() {
        let mut l = fake(&[("a.png", 3, 1), ("b.png", 1, 2), ("c.png", 2, 3)]);
        assert_eq!(l.resort(SortKey::Size, true, 0), 2);
        assert_eq!(l.entries[2].name, "a.png");
        assert_eq!(l.resort(SortKey::Name, true, 99), 0);
        assert_eq!(Listing::empty().resort(SortKey::Size, false, 0), 0);
    }

    #[test]
    fn navigation() {
        let l = numbered(3);
        assert_eq!(l.next_index(0, false), Some(1));
        assert_eq!(l.next_index(2, false), None);
        assert_eq!(l.next_index(2, true), Some(0));
        assert_eq!(l.prev_index(2, false), Some(1));
        assert_eq!(l.prev_index(0, false), None);
        assert_eq!(l.prev_index(0, true), Some(2));
        assert_eq!(l.prev_index(usize::MAX, false), Some(2));
        assert_eq!(l.next_index(usize::MAX, true), Some(0));
        for l in [numbered(1), Listing::empty()] {
            assert_eq!((l.next_index(0, true), l.prev_index(0, true)), (None, None));
        }
    }

    #[test]
    fn remove_picks_what_to_show_next() {
        let mut l = numbered(3);
        assert_eq!(l.remove(1), Some(1));
        assert_eq!(names(&l), ["0.png", "2.png"]);
        assert_eq!(l.remove(1), Some(0));
        assert_eq!(l.remove(7), Some(0));
        assert_eq!(l.len(), 1);
        assert_eq!(l.remove(0), None);
        assert_eq!(l.remove(0), None);
    }

    #[test]
    fn rename_moves_the_entry() {
        let mut l = fake(&[("a.png", 7, 1), ("b.png", 1, 1), ("c.png", 1, 1)]);
        assert_eq!(l.rename(0, "/pics/z.jpg".into()), 2);
        assert_eq!(names(&l), ["b.png", "c.png", "z.jpg"]);
        assert_eq!((l.entries[2].size, l.entries[2].format), (7, ImageFormat::Jpeg));
        assert_eq!(l.index_of(Path::new("/pics/z.jpg")), Some(2));
        assert_eq!(l.rename(2, "/pics/b.png".into()), 0);
        assert_eq!(names(&l), ["b.png", "c.png"]);
        assert_eq!(l.rename(9, "/pics/x.png".into()), 1);
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn neighbors_in_preload_order() {
        let l = numbered(6);
        assert_eq!(l.neighbors(2, 2, false), [3, 1, 4, 0]);
        assert_eq!(l.neighbors(0, 2, false), [1, 2]);
        assert_eq!(l.neighbors(0, 2, true), [1, 5, 2, 4]);
        assert_eq!(l.neighbors(0, 50, true), [1, 5, 2, 4, 3]);
        assert_eq!(l.neighbors(5, usize::MAX, false), [4, 3, 2, 1, 0]);
        assert_eq!(numbered(2).neighbors(0, 3, true), [1]);
        assert!(numbered(1).neighbors(0, 3, true).is_empty());
        assert!(Listing::empty().neighbors(0, 3, true).is_empty());
    }

    #[test]
    fn case_insensitive_paths() {
        let eq = |a: &str, b: &str| same_path_ignoring_case(Path::new(a), Path::new(b));
        assert!(eq("/Pics/Ä.PNG", "/pics/ä.png"));
        assert!(!eq("/pics/a.png", "/other/a.png"));
        assert!(!eq("pics/a.png", "/pics/a.png"));
    }
}
