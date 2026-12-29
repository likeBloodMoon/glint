use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const INTERVAL: Duration = Duration::from_secs(1);
/// How long a check may hold up the caller. Local disks answer well within it; slow ones are read on a later poll.
const PATIENCE: Duration = Duration::from_millis(5);

/// Detects files being added to, removed from or renamed in a folder by polling its modification time.
#[derive(Debug)]
pub struct Watcher {
    dir: PathBuf,
    stamp: Option<Stamp>,
    pending: Option<Receiver<Option<Stamp>>>,
    checked: Instant,
    patience: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    modified: SystemTime,
    names: u64,
}

impl Watcher {
    /// Starts watching `dir` from its current state.
    pub fn new(dir: &Path) -> Self {
        Self::with_patience(dir, PATIENCE)
    }

    fn with_patience(dir: &Path, patience: Duration) -> Self {
        let mut watcher =
            Self { dir: dir.to_path_buf(), stamp: None, pending: check(dir), checked: Instant::now(), patience };
        watcher.collect(patience);
        watcher
    }

    /// True if the folder changed since the last `true`. Touches the disk at most once per second, on another
    /// thread. A folder that cannot be reached counts as unchanged until it is back.
    pub fn poll(&mut self) -> bool {
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> bool {
        if self.pending.is_some() {
            return self.collect(Duration::ZERO);
        }
        if now.saturating_duration_since(self.checked) < INTERVAL {
            return false;
        }
        self.checked = now;
        self.pending = check(&self.dir);
        self.collect(self.patience)
    }

    fn collect(&mut self, wait: Duration) -> bool {
        let Some(pending) = &self.pending else { return false };
        let current = match pending.recv_timeout(wait) {
            Err(RecvTimeoutError::Timeout) => return false,
            Ok(stamp) => stamp,
            Err(RecvTimeoutError::Disconnected) => None,
        };
        self.pending = None;
        let Some(current) = current else { return false };
        self.stamp.replace(current).is_some_and(|old| old != current)
    }
}

/// Stats `dir` on its own thread: a disconnected network share can take half a minute to answer.
fn check(dir: &Path) -> Option<Receiver<Option<Stamp>>> {
    let (sender, receiver) = channel();
    let dir = dir.to_path_buf();
    let work = move || {
        let _ = sender.send(stamp(&dir));
    };
    std::thread::Builder::new().name("folder-check".into()).spawn(work).ok().map(|_| receiver)
}

fn stamp(dir: &Path) -> Option<Stamp> {
    let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok()?;
    Some(Stamp { modified, names: if is_coarse(modified) { hash_names(dir)? } else { 0 } })
}

/// FAT and exFAT (memory cards, USB sticks) do not touch a folder's time when its contents change, so there the
/// names have to be compared. They store multiples of 10 ms; NTFS times practically never land on one.
fn is_coarse(time: SystemTime) -> bool {
    let offset = time.duration_since(UNIX_EPOCH).unwrap_or_else(|e| e.duration());
    offset.subsec_nanos() % 10_000_000 == 0
}

fn hash_names(dir: &Path) -> Option<u64> {
    let hash = |name: std::ffi::OsString| {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        hasher.finish()
    };
    Some(std::fs::read_dir(dir).ok()?.flatten().fold(0, |sum: u64, e| sum.wrapping_add(hash(e.file_name()))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn patient(dir: &Path) -> Watcher {
        Watcher::with_patience(dir, Duration::from_secs(30))
    }

    #[test]
    fn detects_changes_once_and_is_rate_limited() {
        let dir = TempDir::new("watch");
        let mut w = patient(&dir.0);
        let t = w.checked;
        assert!(!w.poll_at(t + INTERVAL));

        std::thread::sleep(Duration::from_millis(30));
        dir.file("new.png", 1);
        assert!(!w.poll_at(t + INTERVAL + INTERVAL / 2));
        assert!(w.poll_at(t + INTERVAL * 2));
        assert!(!w.poll_at(t + INTERVAL * 3));
    }

    #[test]
    fn unreachable_folder_is_unchanged_until_it_is_back() {
        let dir = TempDir::new("watch-gone");
        let mut w = patient(&dir.0);
        let t = w.checked;
        std::fs::remove_dir_all(&dir.0).unwrap();
        assert!(!w.poll_at(t + INTERVAL));
        std::thread::sleep(Duration::from_millis(30));
        std::fs::create_dir(&dir.0).unwrap();
        assert!(w.poll_at(t + INTERVAL * 2));
        assert!(!w.poll_at(t + INTERVAL * 3));
    }

    #[cfg(unix)]
    #[test]
    fn names_are_compared_when_the_folder_time_stands_still() {
        let dir = TempDir::new("watch-fat");
        let fat_time = || {
            let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            std::fs::File::open(&dir.0).unwrap().set_modified(time).unwrap();
        };
        dir.file("a.png", 1);
        fat_time();
        let mut w = patient(&dir.0);
        let t = w.checked;
        assert!(!w.poll_at(t + INTERVAL));
        std::fs::rename(dir.0.join("a.png"), dir.0.join("b.png")).unwrap();
        fat_time();
        assert!(w.poll_at(t + INTERVAL * 2));
        assert!(!w.poll_at(t + INTERVAL * 3));
    }

    #[test]
    fn slow_checks_do_not_block_and_are_collected_later() {
        let dir = TempDir::new("watch-slow");
        let mut w = patient(&dir.0);
        let (sender, receiver) = channel();
        w.pending = Some(receiver);
        let t = w.checked + INTERVAL * 9;
        assert!(!w.poll_at(t));
        sender.send(Some(Stamp { modified: UNIX_EPOCH, names: 7 })).unwrap();
        assert!(w.poll_at(t));
    }

    #[test]
    fn coarse_times() {
        for (nanos, coarse) in [(0, true), (10_000_000, true), (1_234_500, false), (999_999_900, false)] {
            assert_eq!(is_coarse(UNIX_EPOCH + Duration::new(1_700_000_000, nanos)), coarse);
        }
    }

    #[test]
    fn missing_folder_never_changes() {
        let mut w = patient(Path::new(""));
        let t = w.checked;
        assert!(!w.poll());
        assert!(!w.poll_at(t + INTERVAL));
    }
}
