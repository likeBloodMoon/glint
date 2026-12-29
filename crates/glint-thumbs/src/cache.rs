use crate::portable::portable_dir;
use glint_core::{GlintError, ImageData, Result};
use image::codecs::qoi::QoiEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageFormat};
use std::ffi::OsString;
use std::fs::{self, DirEntry};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const THUMB_EXT: &str = "thumb";
const TEMP_EXT: &str = "tmp";

/// File layout: FNV-1a 64 of the rest, source mtime nanoseconds (u32), QOI data. Integers little-endian.
const CHECKSUM_LEN: usize = 8;
const NANOS_LEN: usize = 4;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

/// On-disk thumbnail cache, safe to share between threads and processes.
#[derive(Clone, Debug)]
pub struct ThumbCache {
    dir: PathBuf,
}

struct Slot {
    key: String,
    nanos: [u8; NANOS_LEN],
}

impl Slot {
    fn for_source(path: &Path, max_side: u32) -> std::io::Result<Self> {
        let meta = fs::metadata(path)?;
        let mtime = meta.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default();
        Ok(Self {
            key: ThumbCache::key(path, meta.len(), mtime.as_secs(), max_side),
            nanos: mtime.subsec_nanos().to_le_bytes(),
        })
    }
}

impl ThumbCache {
    /// Cache stored in `dir`, which is created on the first `put`.
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Thumbnail folder: `GlintData/thumbs` next to the executable in portable mode, else the per-user cache.
    pub fn default_dir() -> PathBuf {
        thumbs_dir(portable_dir(), |name| std::env::var_os(name))
    }

    /// Stable 16-hex-digit FNV-1a 64 hash naming a thumbnail.
    pub fn key(path: &Path, size: u64, mtime_secs: u64, max_side: u32) -> String {
        let mut h = fnv1a(FNV_OFFSET, path.as_os_str().as_encoded_bytes());
        h = fnv1a(h, &[0]);
        h = fnv1a(h, &size.to_le_bytes());
        h = fnv1a(h, &mtime_secs.to_le_bytes());
        h = fnv1a(h, &max_side.to_le_bytes());
        format!("{h:016x}")
    }

    /// Cached thumbnail for `path`, or `None` if missing, stale or corrupt.
    pub fn get(&self, path: &Path, max_side: u32) -> Option<ImageData> {
        let slot = Slot::for_source(path, max_side).ok()?;
        let file = fs::read(self.file(&slot.key)).ok()?;
        let (checksum, body) = file.split_first_chunk::<CHECKSUM_LEN>()?;
        let (nanos, qoi) = body.split_first_chunk::<NANOS_LEN>()?;
        if *nanos != slot.nanos || u64::from_le_bytes(*checksum) != fnv1a(FNV_OFFSET, body) {
            return None;
        }
        let img = image::load_from_memory_with_format(qoi, ImageFormat::Qoi).ok()?.into_rgba8();
        let (width, height) = img.dimensions();
        ImageData::from_rgba(width, height, img.into_raw()).ok()
    }

    /// Store `thumb` for the current version of `path`, atomically.
    pub fn put(&self, path: &Path, max_side: u32, thumb: &ImageData) -> Result<()> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

        let (width, height) = thumb.size();
        if thumb.is_empty() || width as u128 * height as u128 * 4 != thumb.pixels.len() as u128 {
            return Err(GlintError::invalid("cannot cache an empty or malformed thumbnail"));
        }
        let slot = Slot::for_source(path, max_side)?;

        let mut file = vec![0; CHECKSUM_LEN];
        file.extend_from_slice(&slot.nanos);
        QoiEncoder::new(&mut file)
            .write_image(&thumb.pixels, width, height, ExtendedColorType::Rgba8)
            .map_err(|e| GlintError::other(format!("could not encode thumbnail: {e}")))?;
        let checksum = fnv1a(FNV_OFFSET, &file[CHECKSUM_LEN..]);
        file[..CHECKSUM_LEN].copy_from_slice(&checksum.to_le_bytes());

        fs::create_dir_all(&self.dir)?;
        let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = self.dir.join(format!("{}-{}-{serial}.{TEMP_EXT}", slot.key, std::process::id()));
        let written = fs::write(&temp, &file).and_then(|()| fs::rename(&temp, self.file(&slot.key)));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        Ok(written?)
    }

    /// Delete thumbnails written at least `age` ago; returns how many files went. Files in use are skipped.
    pub fn purge_older_than(&self, age: Duration) -> Result<usize> {
        let now = SystemTime::now();
        let mut removed = 0;
        for entry in self.entries()? {
            let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else { continue };
            let old = now.duration_since(modified).unwrap_or_default() >= age;
            if old && fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Total size of the cached files.
    pub fn size_bytes(&self) -> u64 {
        self.entries().map_or(0, |files| files.filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
    }

    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.{THUMB_EXT}"))
    }

    /// Files this cache wrote; anything else in the folder is left alone.
    fn entries(&self) -> Result<impl Iterator<Item = DirEntry>> {
        let dir = match fs::read_dir(&self.dir) {
            Ok(dir) => Some(dir),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(dir
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| is_cache_file(&e.path()) && e.file_type().is_ok_and(|t| t.is_file())))
    }
}

fn is_cache_file(path: &Path) -> bool {
    let part = |s: Option<&std::ffi::OsStr>| s.and_then(|s| s.to_str()).unwrap_or_default().to_owned();
    let (stem, ext) = (part(path.file_stem()), part(path.extension()));
    let key = match ext.as_str() {
        THUMB_EXT => stem.as_str(),
        TEMP_EXT => stem.split('-').next().unwrap_or_default(),
        _ => return false,
    };
    key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

fn thumbs_dir(portable: Option<&Path>, var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    portable.map_or_else(|| default_dir_from(var), |root| root.join("thumbs"))
}

fn default_dir_from(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let base = |name| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(local) = base("LOCALAPPDATA") {
        return local.join("Glint").join("thumbs");
    }
    base("XDG_CACHE_HOME")
        .or_else(|| base("HOME").map(|home| home.join(".cache")))
        .unwrap_or_else(std::env::temp_dir)
        .join("glint")
        .join("thumbs")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        source: PathBuf,
        cache: ThumbCache,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("glint-thumbs-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let source = root.join("photo.png");
            fs::write(&source, b"source").unwrap();
            let cache = ThumbCache::new(root.join("nested").join("cache"));
            Self { root, source, cache }
        }

        fn thumb_file(&self) -> PathBuf {
            self.cache.file(&Slot::for_source(&self.source, 64).unwrap().key)
        }

        fn set_mtime(&self, path: &Path, time: SystemTime) {
            fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn sample() -> ImageData {
        let mut img = ImageData::new(48, 31);
        for y in 0..31 {
            for x in 0..48 {
                img.set_pixel(x, y, [(x * 5) as u8, (y * 8) as u8, (x * y) as u8, (255 - x) as u8]);
            }
        }
        img
    }

    #[test]
    fn key_is_stable() {
        let key = |p: &str, size, mtime, side| ThumbCache::key(Path::new(p), size, mtime, side);
        assert_eq!(key("/photos/cat.jpg", 123_456, 1_700_000_000, 256), "4f49f7f0c8fcedcc");
        let base = key("a", 1, 2, 3);
        for other in [key("b", 1, 2, 3), key("a", 9, 2, 3), key("a", 1, 9, 3), key("a", 1, 2, 9)] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn round_trip() {
        let f = Fixture::new("round-trip");
        assert_eq!(f.cache.get(&f.source, 64), None);
        assert!(!f.cache.dir.exists());
        assert_eq!(f.cache.size_bytes(), 0);

        let thumb = sample();
        f.cache.put(&f.source, 64, &thumb).unwrap();
        f.cache.put(&f.source, 64, &thumb).unwrap();
        assert_eq!(f.cache.get(&f.source, 64), Some(thumb));
        assert_eq!(f.cache.get(&f.source, 128), None);
        assert_eq!(fs::read_dir(&f.cache.dir).unwrap().count(), 1);
        assert_eq!(f.cache.size_bytes(), fs::metadata(f.thumb_file()).unwrap().len());
    }

    #[test]
    fn stale_after_source_changes() {
        let f = Fixture::new("stale");
        let time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        f.set_mtime(&f.source, time);
        f.cache.put(&f.source, 64, &sample()).unwrap();
        assert!(f.cache.get(&f.source, 64).is_some());

        f.set_mtime(&f.source, time + Duration::from_secs(1));
        assert_eq!(f.cache.get(&f.source, 64), None);
        f.set_mtime(&f.source, time + Duration::from_millis(5));
        assert_eq!(f.cache.get(&f.source, 64), None);

        fs::write(&f.source, b"longer source").unwrap();
        f.set_mtime(&f.source, time);
        assert_eq!(f.cache.get(&f.source, 64), None);
        fs::remove_file(&f.source).unwrap();
        assert_eq!(f.cache.get(&f.source, 64), None);
    }

    #[test]
    fn corrupt_file_is_a_miss() {
        let f = Fixture::new("corrupt");
        f.cache.put(&f.source, 64, &sample()).unwrap();
        let good = fs::read(f.thumb_file()).unwrap();
        let mut flipped = good.clone();
        flipped[good.len() / 2] ^= 0x10;
        for bad in [&b""[..], b"junk", &good[..good.len() / 2], &flipped] {
            fs::write(f.thumb_file(), bad).unwrap();
            assert_eq!(f.cache.get(&f.source, 64), None);
        }
    }

    #[test]
    fn put_reports_errors() {
        let f = Fixture::new("errors");
        assert!(f.cache.put(&f.root.join("missing.png"), 64, &sample()).is_err());
        assert!(f.cache.put(&f.source, 64, &ImageData::new(0, 0)).is_err());
        let broken = ImageData { width: 9, height: 9, pixels: vec![0; 4] };
        assert!(f.cache.put(&f.source, 64, &broken).is_err());
        let blocked = ThumbCache::new(f.source.clone());
        assert!(blocked.put(&f.source, 64, &sample()).is_err());
    }

    #[test]
    fn purge_removes_only_old_cache_files() {
        let f = Fixture::new("purge");
        let day = Duration::from_secs(86_400);
        assert_eq!(f.cache.purge_older_than(day).unwrap(), 0);

        f.cache.put(&f.source, 64, &sample()).unwrap();
        f.set_mtime(&f.thumb_file(), SystemTime::now() - 3 * day);
        f.cache.put(&f.source, 128, &sample()).unwrap();
        let foreign = f.cache.dir.join("notes.txt");
        fs::write(&foreign, b"keep").unwrap();
        f.set_mtime(&foreign, SystemTime::now() - 3 * day);

        assert_eq!(f.cache.purge_older_than(day).unwrap(), 1);
        assert_eq!(f.cache.get(&f.source, 64), None);
        assert!(f.cache.get(&f.source, 128).is_some());
        assert_eq!(f.cache.purge_older_than(Duration::ZERO).unwrap(), 1);
        assert!(foreign.exists());
    }

    #[test]
    fn portable_mode_moves_the_cache() {
        let local = std::env::temp_dir().join("l");
        let var = |name: &str| (name == "LOCALAPPDATA").then(|| local.clone().into_os_string());
        assert_eq!(thumbs_dir(Some(Path::new("GlintData")), var), Path::new("GlintData").join("thumbs"));
        assert_eq!(thumbs_dir(None, var), local.join("Glint").join("thumbs"));
        assert_eq!(portable_dir(), None);
        assert_eq!(ThumbCache::default_dir(), default_dir_from(|name| std::env::var_os(name)));
    }

    #[test]
    fn default_dir_fallbacks() {
        let root = std::env::temp_dir();
        let dir = |vars: &[(&str, PathBuf)]| {
            default_dir_from(|name| vars.iter().find(|v| v.0 == name).map(|v| v.1.clone().into_os_string()))
        };
        let (local, xdg, home) = (root.join("l"), root.join("x"), root.join("h"));
        let all = [("LOCALAPPDATA", local.clone()), ("XDG_CACHE_HOME", xdg.clone()), ("HOME", home.clone())];
        assert_eq!(dir(&all), local.join("Glint").join("thumbs"));
        assert_eq!(dir(&all[1..]), xdg.join("glint").join("thumbs"));
        assert_eq!(dir(&all[2..]), home.join(".cache").join("glint").join("thumbs"));
        assert_eq!(dir(&[]), root.join("glint").join("thumbs"));
        assert_eq!(dir(&[("XDG_CACHE_HOME", PathBuf::new())]), root.join("glint").join("thumbs"));
    }
}
