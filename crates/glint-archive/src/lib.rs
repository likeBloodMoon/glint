//! Unpacks the pictures of a .zip or .cbz archive into a folder the viewer can browse like any other.

mod name;
mod store;
#[cfg(test)]
mod tests;

pub use store::{prune, unpack_dir};

use glint_core::{GlintError, Result};
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::read::ZipFile;
use zip::result::ZipError;
use zip::{ExtraField, ZipArchive};

type Zip = ZipArchive<BufReader<File>>;

const COPY_BUFFER: usize = 128 * 1024;
const READ_BUFFER: usize = 32 * 1024;

/// The pictures of one archive, unpacked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unpacked {
    /// Folder holding the pictures.
    pub dir: PathBuf,
    /// The pictures in reading order.
    pub files: Vec<PathBuf>,
    /// Pictures that could not be unpacked: encrypted, unsupported method, too big or damaged.
    pub skipped: usize,
}

/// What a hostile archive may cost at most.
struct Limits {
    pictures: usize,
    picture_bytes: u64,
    total_bytes: u64,
}

const LIMITS: Limits = Limits { pictures: 20_000, picture_bytes: 512 << 20, total_bytes: 16 << 30 };

/// True for .zip and .cbz (case-insensitive extension). The content is checked when it is opened.
pub fn is_archive(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("cbz"))
}

/// Unpack every picture of `archive` into [`unpack_dir`], or reuse that folder if it is already complete.
///
/// `first` is called once, as soon as the first page is on disk (also when the folder is reused).
/// `progress(done, total)` is called after each picture; returning false cancels and removes the folder.
/// Blocks while another thread or process is unpacking the same archive.
pub fn unpack(
    archive: &Path,
    cache_root: &Path,
    first: &mut dyn FnMut(&Path),
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Unpacked> {
    unpack_within(&LIMITS, archive, cache_root, first, progress)
}

fn unpack_within(
    limits: &Limits,
    archive: &Path,
    cache_root: &Path,
    first: &mut dyn FnMut(&Path),
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Unpacked> {
    fs::metadata(archive)?;
    let dir = unpack_dir(archive, cache_root);
    fs::create_dir_all(cache_root)?;
    let _lock = store::lock(&dir);

    if let Some(unpacked) = store::load(&dir) {
        if let Some(page) = unpacked.files.first() {
            first(page);
        }
        return Ok(unpacked);
    }
    match fs::remove_dir_all(&dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }

    let mut zip = open(archive)?;
    let mut pages = list_pages(&zip);
    if pages.is_empty() {
        return Err(GlintError::unsupported("There are no pictures in this archive"));
    }
    let excess = pages.len().saturating_sub(limits.pictures);
    pages.truncate(limits.pictures);

    fs::create_dir(&dir)?;
    let result = unpack_pages(limits, &mut zip, &pages, excess, &dir, first, progress);
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

fn open(archive: &Path) -> Result<Zip> {
    let file = BufReader::with_capacity(READ_BUFFER, File::open(archive)?);
    ZipArchive::new(file).map_err(|e| match e {
        ZipError::Io(e) if e.raw_os_error().is_some() => e.into(),
        _ => GlintError::decode("This archive is damaged or not a zip file"),
    })
}

struct Page {
    index: usize,
    /// Path inside the archive, split into folders and file name.
    parts: Vec<String>,
}

fn list_pages(zip: &Zip) -> Vec<Page> {
    let mut pages: Vec<Page> = (0..zip.len())
        .filter_map(|index| {
            let entry = zip.by_index_data(index).ok()?;
            if !entry.is_file() {
                return None;
            }
            let parts = name::split(&entry.name().ok()?);
            name::is_picture(&parts).then_some(Page { index, parts })
        })
        .collect();
    pages.sort_by(|a, b| name::reading_order(&a.parts, &b.parts));
    pages
}

fn unpack_pages(
    limits: &Limits,
    zip: &mut Zip,
    pages: &[Page],
    excess: usize,
    dir: &Path,
    first: &mut dyn FnMut(&Path),
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Unpacked> {
    let mut unpacked = Unpacked { dir: dir.to_path_buf(), files: Vec::with_capacity(pages.len()), skipped: excess };
    let mut writer = PageWriter { limits, budget: limits.total_bytes, buffer: vec![0; COPY_BUFFER] };
    let names = name::Names::new(dir, pages.len());
    let mut read_error = None;

    for (i, page) in pages.iter().enumerate() {
        let path = dir.join(names.page(i + 1, &page.parts));
        match writer.write(zip, page.index, &dir.join(names.partial(i + 1)), &path)? {
            Outcome::Written => {
                if unpacked.files.is_empty() {
                    first(&path);
                }
                unpacked.files.push(path);
            }
            Outcome::Skipped => unpacked.skipped += 1,
            Outcome::Unreadable(e) => {
                unpacked.skipped += 1;
                read_error = Some(e);
            }
        }
        if !progress(i + 1, pages.len()) {
            return Err(GlintError::other("cancelled"));
        }
    }

    match read_error {
        Some(e) if unpacked.files.is_empty() => return Err(e.into()),
        _ if unpacked.files.is_empty() => {
            return Err(GlintError::unsupported("The pictures in this archive are encrypted or damaged"));
        }
        // The drive may work again next time, so the folder is not marked complete.
        Some(_) => {}
        None => store::save(&unpacked)?,
    }
    Ok(unpacked)
}

enum Outcome {
    Written,
    Skipped,
    /// The archive itself could not be read, for example because its drive was unplugged.
    Unreadable(io::Error),
}

impl Outcome {
    fn from_read_error(e: io::Error) -> Self {
        if e.raw_os_error().is_some() {
            Self::Unreadable(e)
        } else {
            Self::Skipped
        }
    }
}

struct PageWriter<'a> {
    limits: &'a Limits,
    /// Bytes this archive may still write. Pictures that turn out damaged count too.
    budget: u64,
    buffer: Vec<u8>,
}

impl PageWriter<'_> {
    /// Errors are failures to write; anything wrong with the entry is an `Outcome`.
    fn write(&mut self, zip: &mut Zip, index: usize, partial: &Path, path: &Path) -> Result<Outcome> {
        let mut entry = match zip.by_index(index) {
            Ok(entry) => entry,
            Err(ZipError::Io(e)) => return Ok(Outcome::from_read_error(e)),
            Err(_) => return Ok(Outcome::Skipped),
        };
        if entry.encrypted() || entry.size() > self.limits.picture_bytes.min(self.budget) {
            return Ok(Outcome::Skipped);
        }

        let mut file = File::create(partial)?;
        let outcome = self.copy(&mut entry, &mut file)?;
        if let Outcome::Written = outcome {
            if let Some(time) = modified(&entry) {
                let _ = file.set_modified(time);
            }
            drop(file);
            fs::rename(partial, path)?;
        } else {
            drop(file);
            fs::remove_file(partial)?;
        }
        Ok(outcome)
    }

    fn copy(&mut self, entry: &mut ZipFile<'_, BufReader<File>>, file: &mut File) -> io::Result<Outcome> {
        let size = entry.size();
        let mut copied = 0;
        loop {
            let n = match entry.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Ok(Outcome::from_read_error(e)),
            };
            copied += n as u64;
            self.budget = self.budget.saturating_sub(n as u64);
            if copied > size {
                return Ok(Outcome::Skipped);
            }
            file.write_all(&self.buffer[..n])?;
        }
        Ok(if copied == size { Outcome::Written } else { Outcome::Skipped })
    }
}

/// Modification time of an entry: the exact UTC one if stored, else the MS-DOS one, whose time zone is not
/// recorded and is taken as UTC.
fn modified(entry: &ZipFile<'_, BufReader<File>>) -> Option<SystemTime> {
    let exact = entry.extra_data_fields().find_map(|field| match field {
        ExtraField::ExtendedTimestamp(t) => t.mod_time(),
        _ => None,
    });
    let secs = match exact {
        Some(secs) => secs as u64,
        None => {
            let t = entry.last_modified().filter(|t| t.is_valid())?;
            let days = days_since_1970(t.year() as u64, t.month() as u64, t.day() as u64);
            days * 86_400 + t.hour() as u64 * 3600 + t.minute() as u64 * 60 + t.second() as u64
        }
    };
    UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

/// Gregorian calendar, for years from 1970 on. Counts from March so that leap days come last.
fn days_since_1970(year: u64, month: u64, day: u64) -> u64 {
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + day - 1 - 719_468
}
