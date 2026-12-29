//! Unpacks the pictures of a .zip, .cbz, .7z or .cb7 archive into a folder the viewer can browse like any other.

mod name;
mod sevenz;
mod store;
#[cfg(test)]
mod tests;

pub use store::{prune, unpack_dir};

use glint_core::{GlintError, Result};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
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

/// True for .zip, .cbz, .7z and .cb7 (case-insensitive extension). The content decides how it is opened.
pub fn is_archive(path: &Path) -> bool {
    has_extension(path, &["zip", "cbz", "7z", "cb7"])
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Unpack every picture of `archive` into [`unpack_dir`], or reuse that folder if it is already complete.
///
/// `first` is called once, as soon as the first page is on disk (also when the folder is reused).
/// In a 7z archive that is before all other pages, or, if it shares a solid block with others, after only
/// those that precede it in that block; `progress` may then be called before `first`.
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

    let mut opened = open(archive)?;
    let mut pages = opened.pages();
    if pages.is_empty() {
        return Err(GlintError::unsupported("There are no pictures in this archive"));
    }
    pages.sort_by(|a, b| name::reading_order(&a.parts, &b.parts));
    let excess = pages.len().saturating_sub(limits.pictures);
    pages.truncate(limits.pictures);

    fs::create_dir(&dir)?;
    let mut writer = PageWriter::new(limits, &dir, &pages, first, progress);
    let result = match &mut opened {
        Opened::Zip(zip) => unpack_zip(zip, &mut writer),
        Opened::SevenZ(archive) => archive.unpack(&mut writer),
    };
    let result = result.and_then(|()| writer.finish(excess));
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

enum Opened {
    Zip(Zip),
    SevenZ(Box<sevenz::SevenZ>),
}

impl Opened {
    /// The pictures, in archive order.
    fn pages(&self) -> Vec<Page> {
        match self {
            Self::Zip(zip) => list_pages(zip),
            Self::SevenZ(archive) => archive.pages(),
        }
    }
}

fn open(archive: &Path) -> Result<Opened> {
    let mut file = BufReader::with_capacity(READ_BUFFER, File::open(archive)?);
    if file.fill_buf()?.starts_with(sevenz::SIGNATURE) {
        return Ok(Opened::SevenZ(Box::new(sevenz::SevenZ::open(file)?)));
    }
    ZipArchive::new(file).map(Opened::Zip).map_err(|e| match e {
        ZipError::Io(e) if e.raw_os_error().is_some() => e.into(),
        _ if has_extension(archive, &["7z", "cb7"]) => GlintError::decode(sevenz::DAMAGED),
        _ => GlintError::decode("This archive is damaged or not a zip file"),
    })
}

struct Page {
    index: usize,
    /// Path inside the archive, split into folders and file name.
    parts: Vec<String>,
}

impl Page {
    fn new(index: usize, path: &str) -> Option<Self> {
        let parts = name::split(path);
        name::is_picture(&parts).then_some(Self { index, parts })
    }
}

fn list_pages(zip: &Zip) -> Vec<Page> {
    (0..zip.len())
        .filter_map(|index| {
            let entry = zip.by_index_data(index).ok()?;
            if !entry.is_file() {
                return None;
            }
            Page::new(index, &entry.name().ok()?)
        })
        .collect()
}

fn unpack_zip(zip: &mut Zip, writer: &mut PageWriter<'_>) -> Result<()> {
    for (i, page) in writer.pages.iter().enumerate() {
        match zip.by_index(page.index) {
            Ok(entry) if entry.encrypted() => writer.skip(i)?,
            Ok(mut entry) => writer.write(i, entry.size(), modified(&entry), &mut entry)?,
            Err(ZipError::Io(e)) => writer.settle(i, Outcome::from_read_error(e))?,
            Err(_) => writer.skip(i)?,
        }
    }
    Ok(())
}

enum Outcome {
    Written(PathBuf),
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

/// Puts the pages on disk, in whatever order the archive yields them.
struct PageWriter<'a> {
    limits: &'a Limits,
    dir: &'a Path,
    /// In reading order. The methods take positions in this list.
    pages: &'a [Page],
    names: name::Names,
    /// Bytes that may still be unpacked. Damaged pictures and data that is only read past count too.
    budget: u64,
    buffer: Vec<u8>,
    /// What became of each page, `None` until it was its turn.
    outcomes: Vec<Option<Outcome>>,
    settled: usize,
    announced: bool,
    first: &'a mut dyn FnMut(&Path),
    progress: &'a mut dyn FnMut(usize, usize) -> bool,
    /// Set while `first` or `progress` runs.
    in_callback: bool,
}

impl<'a> PageWriter<'a> {
    fn new(
        limits: &'a Limits,
        dir: &'a Path,
        pages: &'a [Page],
        first: &'a mut dyn FnMut(&Path),
        progress: &'a mut dyn FnMut(usize, usize) -> bool,
    ) -> Self {
        Self {
            limits,
            dir,
            pages,
            names: name::Names::new(dir, pages.len()),
            budget: limits.total_bytes,
            buffer: vec![0; COPY_BUFFER],
            outcomes: pages.iter().map(|_| None).collect(),
            settled: 0,
            announced: false,
            first,
            progress,
            in_callback: false,
        }
    }

    fn fits(&self, size: u64) -> bool {
        size <= self.limits.picture_bytes.min(self.budget)
    }

    fn is_settled(&self, page: usize) -> bool {
        self.outcomes.get(page).is_some_and(Option::is_some)
    }

    fn partial(&self, page: usize) -> PathBuf {
        self.dir.join(self.names.partial(page + 1))
    }

    /// Errors are failures to write and cancellation; anything wrong with the entry skips the page.
    fn write(
        &mut self,
        page: usize,
        size: u64,
        modified: Option<SystemTime>,
        entry: &mut dyn Read,
    ) -> Result<()> {
        if !self.fits(size) {
            return self.skip(page);
        }
        let partial = self.partial(page);
        let mut file = File::create(&partial)?;
        let failure = self.copy(entry, size, &mut file)?;
        if failure.is_none() {
            if let Some(time) = modified {
                let _ = file.set_modified(time);
            }
        }
        drop(file);
        let outcome = match failure {
            Some(outcome) => {
                fs::remove_file(&partial)?;
                outcome
            }
            None => {
                let path = self.dir.join(self.names.page(page + 1, &self.pages[page].parts));
                fs::rename(&partial, &path)?;
                Outcome::Written(path)
            }
        };
        self.settle(page, outcome)
    }

    /// Copies exactly `size` bytes; returns what went wrong with the entry, if anything.
    fn copy(&mut self, entry: &mut dyn Read, size: u64, file: &mut File) -> io::Result<Option<Outcome>> {
        let mut copied = 0;
        loop {
            let n = match entry.read(&mut self.buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Ok(Some(Outcome::from_read_error(e))),
            };
            copied += n as u64;
            self.budget = self.budget.saturating_sub(n as u64);
            if copied > size {
                return Ok(Some(Outcome::Skipped));
            }
            file.write_all(&self.buffer[..n])?;
        }
        Ok((copied != size).then_some(Outcome::Skipped))
    }

    fn skip(&mut self, page: usize) -> Result<()> {
        self.settle(page, Outcome::Skipped)
    }

    fn settle(&mut self, page: usize, outcome: Outcome) -> Result<()> {
        self.outcomes[page] = Some(outcome);
        self.settled += 1;
        self.in_callback = true;
        self.announce();
        let go_on = (self.progress)(self.settled, self.pages.len());
        self.in_callback = false;
        if go_on {
            Ok(())
        } else {
            Err(GlintError::other("cancelled"))
        }
    }

    /// Calls `first` once it is certain which page that is: every page before it was skipped.
    fn announce(&mut self) {
        if self.announced {
            return;
        }
        let unusable = |o: &&Option<Outcome>| matches!(o, Some(Outcome::Skipped | Outcome::Unreadable(_)));
        if let Some(Some(Outcome::Written(path))) = self.outcomes.iter().find(|o| !unusable(o)) {
            self.announced = true;
            (self.first)(path);
        }
    }

    fn finish(self, excess: usize) -> Result<Unpacked> {
        let files = Vec::with_capacity(self.pages.len());
        let mut unpacked = Unpacked { dir: self.dir.to_path_buf(), files, skipped: excess };
        let mut read_error = None;
        for outcome in self.outcomes {
            match outcome {
                Some(Outcome::Written(path)) => {
                    unpacked.files.push(path);
                    continue;
                }
                Some(Outcome::Unreadable(e)) => read_error = Some(e),
                Some(Outcome::Skipped) | None => {}
            }
            unpacked.skipped += 1;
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
