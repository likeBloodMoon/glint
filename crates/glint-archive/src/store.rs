use crate::Unpacked;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Lists the unpacked files. Written last, so a folder without it is incomplete; its age is the last use.
const MARKER: &str = "complete";
const MARKER_VERSION: &str = "glint-archive 1";
const KEY_LEN: usize = 16;

fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Where the pictures of `archive` are (or will be) unpacked. A changed archive maps to a new folder.
pub fn unpack_dir(archive: &Path, cache_root: &Path) -> PathBuf {
    let path = std::path::absolute(archive).unwrap_or_else(|_| archive.to_path_buf());
    let meta = fs::metadata(&path).ok();
    let size = meta.as_ref().map_or(0, |m| m.len());
    let modified = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |t| t.as_nanos());

    let mut h = fnv1a(0xcbf2_9ce4_8422_2325, path.as_os_str().as_encoded_bytes());
    h = fnv1a(h, &[0]);
    h = fnv1a(h, &size.to_le_bytes());
    h = fnv1a(h, &modified.to_le_bytes());
    cache_root.join(format!("{h:0KEY_LEN$x}"))
}

fn is_key(name: &str) -> bool {
    name.len() == KEY_LEN && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn lock_file(dir: &Path) -> Option<File> {
    File::options().create(true).truncate(false).write(true).open(dir.with_extension("lock")).ok()
}

/// Wait until nobody else is unpacking into or deleting `dir`. Held until dropped. `None` where the file
/// system has no locks.
pub fn lock(dir: &Path) -> Option<File> {
    let file = lock_file(dir)?;
    file.lock().ok()?;
    Some(file)
}

/// Mark the folder complete.
pub fn save(unpacked: &Unpacked) -> std::io::Result<()> {
    let mut text = format!("{MARKER_VERSION}\n{}\n", unpacked.skipped);
    for name in unpacked.files.iter().filter_map(|f| f.file_name()) {
        text.push_str(&name.to_string_lossy());
        text.push('\n');
    }
    let partial = unpacked.dir.join("complete.part");
    fs::write(&partial, text)?;
    fs::rename(partial, unpacked.dir.join(MARKER))
}

/// The earlier unpacking in `dir`, if it is complete and all its files are still there.
pub fn load(dir: &Path) -> Option<Unpacked> {
    let marker = dir.join(MARKER);
    let text = fs::read_to_string(&marker).ok()?;
    let mut lines = text.lines();
    if lines.next()? != MARKER_VERSION {
        return None;
    }
    let skipped = lines.next()?.parse().ok()?;
    let files = lines
        .map(|name| {
            let path = dir.join(name);
            (path.parent() == Some(dir) && path.is_file()).then_some(path)
        })
        .collect::<Option<Vec<_>>>()?;
    if files.is_empty() {
        return None;
    }
    if let Ok(file) = File::options().write(true).open(&marker) {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(Unpacked { dir: dir.to_path_buf(), files, skipped })
}

struct Folder {
    path: PathBuf,
    last_used: SystemTime,
    bytes: u64,
}

impl Folder {
    fn read(path: PathBuf) -> Option<Self> {
        let used = fs::metadata(path.join(MARKER)).or_else(|_| fs::metadata(&path)).ok()?;
        let files = fs::read_dir(&path).ok()?.flatten().filter_map(|e| e.metadata().ok());
        let bytes = files.filter(|m| m.is_file()).map(|m| m.len()).sum();
        Some(Self { last_used: used.modified().ok()?, bytes, path })
    }
}

/// Delete unpacked folders last used more than `max_age` ago, then the oldest ones until the rest fits in
/// `max_bytes`. Returns the bytes freed. Folders still being unpacked and anything not made by [`unpack`]
/// are left alone.
///
/// [`unpack`]: crate::unpack
pub fn prune(cache_root: &Path, max_age: Duration, max_bytes: u64) -> u64 {
    let Ok(entries) = fs::read_dir(cache_root) else { return 0 };
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let (Some(name), Ok(kind)) = (name.to_str(), entry.file_type()) else { continue };
        // A link is neither a folder nor a file here, so nothing behind one is touched.
        if kind.is_dir() && is_key(name) {
            folders.extend(Folder::read(entry.path()));
        } else if kind.is_file() && name.strip_suffix(".lock").is_some_and(is_key) {
            let dir = entry.path().with_extension("");
            if !dir.exists() {
                remove(&dir);
            }
        }
    }
    folders.sort_by_key(|f| f.last_used);

    let now = SystemTime::now();
    let total: u64 = folders.iter().map(|f| f.bytes).sum();
    let mut freed = 0;
    for folder in &folders {
        let expired = now.duration_since(folder.last_used).is_ok_and(|age| age > max_age);
        if (expired || total - freed > max_bytes) && remove(&folder.path) {
            freed += folder.bytes;
        }
    }
    freed
}

/// Remove an unpacked folder and its lock file, unless it is in use.
fn remove(dir: &Path) -> bool {
    let lock = lock_file(dir);
    if let Some(Err(TryLockError::WouldBlock)) = lock.as_ref().map(File::try_lock) {
        return false;
    }
    let removed = fs::remove_dir_all(dir).is_ok();
    drop(lock);
    if !dir.exists() {
        let _ = fs::remove_file(dir.with_extension("lock"));
    }
    removed
}
