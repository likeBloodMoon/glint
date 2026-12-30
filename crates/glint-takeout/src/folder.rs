use crate::details::{read_details, Details};
use crate::matcher::{match_sidecars, Kin};
use crate::names::{is_media, json_body};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// The coarsest file system clock in use (FAT). A folder that changed this recently may change again
/// without its modified time showing it.
const CLOCK_STEP: Duration = Duration::from_secs(2);

static CACHE: Cache = Cache::new();

/// The sidecar that belongs to `media`, by every naming rule of the export. Looks only in the media file's folder.
pub fn sidecar_for(media: &Path) -> Option<PathBuf> {
    CACHE.sidecar_for(media)
}

/// Gives the details file `sidecar` the name that goes with the renamed picture `new`, in its own folder, and
/// returns where it is now. Without this a renamed picture loses its date, people and place. With `shared`
/// the file is copied instead of moved, for a details file that another picture still needs (an edited
/// photo and its original have one between them).
pub fn rename_sidecar(sidecar: &Path, new: &Path, shared: bool) -> std::io::Result<PathBuf> {
    let mut name = new.file_name().unwrap_or_default().to_os_string();
    name.push(".supplemental-metadata.json");
    let to = sidecar.with_file_name(name);
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a details file with that name is already there"));
    }
    if shared {
        fs::copy(sidecar, &to)?;
    } else {
        fs::rename(sidecar, &to)?;
    }
    Ok(to)
}

/// Whether two files hold the same bytes. Album copies are found by name, size and date; this is the check
/// to make before one of them is deleted, moved or renamed as "the same photo".
pub fn same_file(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let open = |path: &Path| fs::File::open(path).ok().and_then(|file| Some((file.metadata().ok()?.len(), file)));
    let (Some((len_a, mut a)), Some((len_b, mut b))) = (open(a), open(b)) else { return false };
    if len_a != len_b {
        return false;
    }
    let (mut left, mut right) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let Ok(n) = a.read(&mut left) else { return false };
        if n == 0 {
            return true;
        }
        if b.read_exact(&mut right[..n]).is_err() || left[..n] != right[..n] {
            return false;
        }
    }
}

/// [`sidecar_for`] and [`read_details`]. Folders without any .json cost one directory read, once.
pub fn details_for(media: &Path) -> Option<Details> {
    read_details(&sidecar_for(media)?).ok()
}

/// The names of one folder that matter here.
#[derive(Default)]
struct Listing {
    /// Lower-case and real names, sorted.
    media: Vec<(String, String)>,
    json: Vec<(String, String)>,
}

impl Listing {
    fn read(dir: &Path) -> Self {
        let mut listing = Self::default();
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let list = if json_body(&name).is_some() {
                &mut listing.json
            } else if is_media(&name) {
                &mut listing.media
            } else {
                continue;
            };
            list.push((name.to_lowercase(), name));
        }
        if listing.json.is_empty() {
            return Self::default();
        }
        listing.media.sort_unstable();
        listing.json.sort_unstable();
        listing
    }

    fn sidecar(&self, dir: &Path, media: &str) -> Option<PathBuf> {
        if self.json.is_empty() {
            return None;
        }
        let kin = Kin::of(&media.to_lowercase());
        let json = related(&self.json, &kin);
        let mut names = related(&self.media, &kin);
        let position = names.iter().position(|n| *n == media).unwrap_or_else(|| {
            names.push(media);
            names.len() - 1
        });
        let mut title = |i: usize| read_details(&dir.join(json.get(i)?)).ok()?.title;
        let found = match_sidecars(&names, &json, &mut title).get(position)?.json?;
        Some(dir.join(json.get(found)?))
    }
}

fn related<'a>(names: &'a [(String, String)], kin: &Kin) -> Vec<&'a str> {
    let from = names.partition_point(|(folded, _)| folded.as_str() < kin.prefix());
    names[from..]
        .iter()
        .take_while(|(folded, _)| folded.starts_with(kin.prefix()))
        .filter(|(folded, _)| kin.includes(folded))
        .map(|(_, name)| name.as_str())
        .collect()
}

struct Entry {
    dir: PathBuf,
    modified: SystemTime,
    listing: Arc<Listing>,
}

/// Remembers the folder that was asked about last.
struct Cache {
    last: Mutex<Option<Entry>>,
    #[cfg(test)]
    reads: std::sync::atomic::AtomicUsize,
}

impl Cache {
    const fn new() -> Self {
        Self {
            last: Mutex::new(None),
            #[cfg(test)]
            reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn sidecar_for(&self, media: &Path) -> Option<PathBuf> {
        let name = media.file_name()?.to_str()?;
        let dir = media.parent()?;
        let listing = self.listing(if dir.as_os_str().is_empty() { Path::new(".") } else { dir })?;
        listing.sidecar(dir, name)
    }

    fn listing(&self, dir: &Path) -> Option<Arc<Listing>> {
        let modified = fs::metadata(dir).ok()?.modified().ok();
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = last.as_ref().filter(|e| Some(e.modified) == modified && e.dir == dir) {
            return Some(entry.listing.clone());
        }
        #[cfg(test)]
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let now = SystemTime::now();
        let listing = Arc::new(Listing::read(dir));
        let settled = modified.filter(|m| now.duration_since(*m).is_ok_and(|age| age > CLOCK_STEP));
        *last = settled.map(|modified| Entry { dir: dir.to_path_buf(), modified, listing: listing.clone() });
        Some(listing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    #[cfg(unix)]
    fn set_age(dir: &Path, seconds: u64) {
        fs::File::open(dir).unwrap().set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_folder_is_read_once_until_it_changes() {
        use crate::tests::sidecar;
        use std::sync::atomic::Ordering;

        let tmp = TempDir::new();
        tmp.write("a.jpg", b"a");
        tmp.write("b.jpg", b"b");
        set_age(&tmp.0, 1000);
        let cache = Cache::new();
        for name in ["a.jpg", "b.jpg", "a.jpg"] {
            assert_eq!(cache.sidecar_for(&tmp.0.join(name)), None);
        }
        assert_eq!(cache.reads.load(Ordering::Relaxed), 1);

        tmp.write("a.jpg.json", sidecar("a.jpg", 5).as_bytes());
        for _ in 0..3 {
            assert_eq!(cache.sidecar_for(&tmp.0.join("a.jpg")), Some(tmp.0.join("a.jpg.json")));
        }
        set_age(&tmp.0, 500);
        let before = cache.reads.load(Ordering::Relaxed);
        for _ in 0..3 {
            assert!(cache.sidecar_for(&tmp.0.join("a.jpg")).is_some());
            assert!(cache.sidecar_for(&tmp.0.join("b.jpg")).is_none());
        }
        assert_eq!(cache.reads.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn folders_without_json_keep_nothing() {
        let tmp = TempDir::new();
        tmp.write("a.jpg", b"a");
        assert!(Listing::read(&tmp.0).media.is_empty());
        assert_eq!(details_for(&tmp.0.join("a.jpg")), None);
        assert_eq!(details_for(&tmp.0.join("missing/a.jpg")), None);
        assert_eq!(details_for(Path::new("")), None);
        assert_eq!(details_for(Path::new("/")), None);
    }
}
