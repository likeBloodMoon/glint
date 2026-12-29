mod paths;
mod source;

use crate::cancelled;
use crate::details::read_details;
use crate::library::pairs_in;
use crate::names::{is_media, is_sidecar_name, is_video};
use crate::work::parallel;
use glint_core::{is_supported_path, GlintError, Result};
use source::Source;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use zip::result::ZipError;
use zip::ZipArchive;

type Zip = ZipArchive<Source>;

const COPY_BUFFER: usize = 1 << 20;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const DATE_BATCH: usize = 64;
/// How often a taken name is numbered before the file is given up.
const MAX_COPIES: u32 = 1000;

/// Google products whose names could be mistaken for that of the photos folder.
const OTHER_PRODUCTS: &[&str] = &[
    "account", "chat", "drive", "earth", "finance", "fit", "help", "maps", "meet", "one", "pay", "shopping", "store",
];

/// What an import would do, from the zips' directories alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub parts: usize,
    pub photos: usize,
    pub videos: usize,
    pub other_files: usize,
    /// Size of all files once unpacked.
    pub bytes: u64,
}

/// How far an import is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportProgress {
    pub files_done: usize,
    pub files_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// The folder to hand to [`crate::find_roots`] or [`crate::scan`].
    pub root: PathBuf,
    /// Files unpacked by this run.
    pub files: usize,
    pub already_there: usize,
    pub failed: usize,
    /// Media files that now carry the date they were taken.
    pub dates_set: usize,
}

struct Entry {
    index: usize,
    start: u64,
    size: u64,
    crc: u32,
    /// Path inside the archive, split into folders and file name.
    parts: Vec<String>,
}

impl Entry {
    /// Folder and file name below the photos folder, if the entry is in it.
    fn inside(&self, products: &HashSet<String>) -> Option<&[String]> {
        match self.parts.as_slice() {
            [takeout, product, rest @ ..] if !rest.is_empty() => {
                (is_takeout(takeout) && products.contains(product)).then_some(rest)
            }
            _ => None,
        }
    }
}

struct Part<'a> {
    path: &'a Path,
    zip: Zip,
    entries: Vec<Entry>,
}

/// True when `zip` is (part of) a Takeout export with Google Photos content. Reads only the zip's directory.
pub fn is_export_zip(zip: &Path) -> bool {
    open(zip).is_ok_and(|part| !photo_products(&[part]).is_empty())
}

/// All parts of the same export that sit in the same folder as `zip` (itself included), in order.
pub fn sibling_parts(zip: &Path) -> Vec<PathBuf> {
    let own = zip.file_name().and_then(|n| n.to_str()).and_then(part_name);
    let Some((export, own_number, _)) = own else { return vec![zip.to_path_buf()] };
    let dir = zip.parent().unwrap_or(Path::new(""));
    let listed = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };

    let mut parts = BTreeMap::new();
    for entry in fs::read_dir(listed).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Some((other, number, copy)) = part_name(&name) else { continue };
        if other != export || number == own_number {
            continue;
        }
        let best = parts.entry(number).or_insert_with(|| (copy, name.clone()));
        if (copy, &name) < (best.0, &best.1) {
            *best = (copy, name);
        }
    }
    let mut parts: BTreeMap<_, _> = parts.into_iter().map(|(number, (_, name))| (number, dir.join(name))).collect();
    parts.insert(own_number, zip.to_path_buf());
    parts.into_values().collect()
}

/// Splits `takeout-20261229T101112Z-001 (1).zip` into export, part and the number of a repeated download.
fn part_name(name: &str) -> Option<(String, u32, u32)> {
    let name = name.to_lowercase();
    let stem = name.strip_suffix(".zip")?;
    let (stem, copy) = crate::names::split_number(stem);
    let copy = copy.trim_matches([' ', '(', ')']).parse().unwrap_or(0);
    let (export, number) = stem.rsplit_once('-')?;
    let digits = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    let stamped = export.strip_prefix("takeout-").is_some_and(|rest| !rest.is_empty());
    (digits && stamped).then_some((export.to_owned(), number.parse().ok()?, copy))
}

/// Counts what [`import`] would unpack.
pub fn plan_import(parts: &[PathBuf]) -> Result<ImportPlan> {
    let opened = open_all(parts)?;
    let products = photo_products(&opened);
    let mut plan = ImportPlan { parts: parts.len(), ..ImportPlan::default() };
    for entry in opened.iter().flat_map(|p| &p.entries) {
        let Some(name) = entry.inside(&products).and_then(<[_]>::last) else { continue };
        let name = Path::new(name);
        let count = if is_video(name) {
            &mut plan.videos
        } else if is_supported_path(name) {
            &mut plan.photos
        } else {
            &mut plan.other_files
        };
        *count += 1;
        plan.bytes = plan.bytes.saturating_add(entry.size);
    }
    Ok(plan)
}

/// Unpacks the Google Photos part of every zip into `dest/<album folder>/<file>`, merging the parts. Other
/// Google products are left out.
///
/// Never overwrites: a file that exists with the same size is `already_there`, so an interrupted import can
/// simply be run again; beside one with another size the new file gets ` (2)`. With `fix_dates` every media
/// file is given the date it was taken. A damaged entry counts as `failed`; a part that cannot be read is an
/// error. Returning false from `progress` cancels and keeps what was unpacked.
pub fn import(
    parts: &[PathBuf],
    dest: &Path,
    fix_dates: bool,
    progress: &mut dyn FnMut(ImportProgress) -> bool,
) -> Result<ImportReport> {
    let mut opened = open_all(parts)?;
    let products = photo_products(&opened);
    for part in &mut opened {
        part.entries.retain(|e| e.inside(&products).is_some());
        part.entries.sort_by_key(|e| e.start);
    }
    let entries = || opened.iter().flat_map(|p| &p.entries);
    let state = ImportProgress {
        files_total: entries().count(),
        bytes_total: entries().fold(0, |sum: u64, e| sum.saturating_add(e.size)),
        ..ImportProgress::default()
    };
    fs::create_dir_all(dest).map_err(|e| naming(dest, e))?;

    let mut unpacker = Unpacker {
        dest,
        report: ImportReport { root: dest.to_path_buf(), ..ImportReport::default() },
        meter: Meter { progress, state, last: Instant::now() },
        buffer: vec![0; COPY_BUFFER],
        folders: HashMap::new(),
        written: HashMap::new(),
    };
    for mut part in opened {
        for entry in &part.entries {
            let Some(inside) = entry.inside(&products) else { continue };
            unpacker.unpack(part.path, &mut part.zip, entry, inside)?;
        }
    }
    if fix_dates {
        unpacker.fix_dates()?;
    }
    Ok(unpacker.report)
}

fn naming(path: &Path, error: impl std::fmt::Display) -> GlintError {
    GlintError::other(format!("{}: {error}", path.display()))
}

fn is_takeout(name: &str) -> bool {
    name.eq_ignore_ascii_case("takeout")
}

fn open_all(parts: &[PathBuf]) -> Result<Vec<Part<'_>>> {
    parts.iter().map(|p| open(p)).collect()
}

fn open(path: &Path) -> Result<Part<'_>> {
    let source = Source::open(path).map_err(|e| naming(path, e))?;
    let zip = ZipArchive::new(source).map_err(|e| match e {
        ZipError::Io(e) if e.raw_os_error().is_some() => naming(path, e),
        _ => naming(path, "this file is damaged or not a zip file"),
    })?;
    let entries = (0..zip.len()).filter_map(|index| {
        let data = zip.by_index_data(index).ok()?;
        if !data.is_file() {
            return None;
        }
        // Google writes UTF-8, whether or not the entry says so.
        let parts = match std::str::from_utf8(data.name_raw()) {
            Ok(name) => paths::split(name),
            Err(_) => paths::split(&data.name().ok()?),
        };
        Some(Entry { index, start: data.header_start(), size: data.size(), crc: data.crc32(), parts })
    });
    let entries = entries.collect();
    Ok(Part { path, zip, entries })
}

/// The localised names of the photos folder, going by what it holds: albums with sidecars. A part without
/// any sidecar is recognised by name.
fn photo_products(parts: &[Part]) -> HashSet<String> {
    let (mut sure, mut likely) = (HashSet::new(), HashSet::new());
    for entry in parts.iter().flat_map(|p| &p.entries) {
        let [takeout, product, _, file] = entry.parts.as_slice() else { continue };
        if !is_takeout(takeout) || sure.contains(product) {
            continue;
        }
        if is_sidecar_name(file) {
            sure.insert(product.clone());
        } else if !likely.contains(product) && sounds_like_photos(product) && is_media(file) {
            likely.insert(product.clone());
        }
    }
    // Copies of an export can be in Drive as well.
    if sure.iter().any(|p| sounds_like_photos(p)) {
        sure.retain(|p| sounds_like_photos(p));
    }
    if sure.is_empty() {
        likely
    } else {
        sure
    }
}

/// `Google Photos` in any language: Google and one more word.
fn sounds_like_photos(product: &str) -> bool {
    let name = product.to_lowercase();
    let rest = name.replacen("google", "", 1);
    let rest = rest.trim();
    rest.len() < name.trim().len() && !rest.contains(char::is_whitespace) && !OTHER_PRODUCTS.contains(&rest)
}

struct Meter<'a> {
    progress: &'a mut dyn FnMut(ImportProgress) -> bool,
    state: ImportProgress,
    last: Instant,
}

impl Meter<'_> {
    fn report(&mut self) -> Result<()> {
        self.last = Instant::now();
        if (self.progress)(self.state) {
            Ok(())
        } else {
            Err(cancelled())
        }
    }

    fn report_if_due(&mut self) -> Result<()> {
        if self.last.elapsed() >= PROGRESS_EVERY {
            self.report()
        } else {
            Ok(())
        }
    }
}

enum Place {
    Free(PathBuf),
    Taken(PathBuf),
    Nowhere,
}

struct Unpacker<'a> {
    dest: &'a Path,
    report: ImportReport,
    meter: Meter<'a>,
    buffer: Vec<u8>,
    /// Folders that exist, with the media files this import is about.
    folders: HashMap<PathBuf, HashSet<String>>,
    /// Size and checksum of what this run put (or found) where, by lower-case path.
    written: HashMap<String, (u64, u32)>,
}

impl Unpacker<'_> {
    fn unpack(&mut self, archive: &Path, zip: &mut Zip, entry: &Entry, inside: &[String]) -> Result<()> {
        let bytes_after = self.meter.state.bytes_done.saturating_add(entry.size);
        let [folders @ .., file] = inside else { return Ok(()) };
        let dir = folders.iter().fold(self.dest.to_path_buf(), |dir, f| dir.join(paths::clean(f)));
        let place = if self.make_dir(&dir)? { self.place(&dir, &paths::clean(file), entry) } else { Place::Nowhere };
        let path = match place {
            Place::Free(path) => {
                let written = self.write(archive, zip, entry, &path)?;
                if written {
                    self.report.files += 1;
                }
                written.then_some(path)
            }
            Place::Taken(path) => {
                self.report.already_there += 1;
                Some(path)
            }
            Place::Nowhere => None,
        };
        match path {
            Some(path) => self.remember(dir, &path, entry),
            None => self.report.failed += 1,
        }
        self.meter.state.files_done += 1;
        self.meter.state.bytes_done = bytes_after;
        self.meter.report()
    }

    /// False if a file is in the way.
    fn make_dir(&mut self, dir: &Path) -> Result<bool> {
        if self.folders.contains_key(dir) {
            return Ok(true);
        }
        match fs::create_dir_all(dir) {
            Ok(()) => {
                self.folders.insert(dir.to_path_buf(), HashSet::new());
                Ok(true)
            }
            Err(e) if is_about_name(e.kind()) => Ok(false),
            Err(e) => Err(naming(dir, e)),
        }
    }

    fn place(&self, dir: &Path, name: &str, entry: &Entry) -> Place {
        for copy in 1..=MAX_COPIES {
            let path = dir.join(paths::numbered(name, copy));
            if let Some(same) = self.written.get(&key(&path)) {
                if *same == (entry.size, entry.crc) {
                    return Place::Taken(path);
                }
                continue;
            }
            match fs::metadata(&path) {
                Ok(m) if m.is_file() && m.len() == entry.size => return Place::Taken(path),
                Ok(_) => {}
                Err(_) => return Place::Free(path),
            }
        }
        Place::Nowhere
    }

    fn remember(&mut self, dir: PathBuf, path: &Path, entry: &Entry) {
        self.written.insert(key(path), (entry.size, entry.crc));
        if let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|n| is_media(n)) {
            self.folders.entry(dir).or_default().insert(name.to_owned());
        }
    }

    /// False if the entry is damaged. Errors are failures to read the archive or to write, and cancellation.
    fn write(&mut self, archive: &Path, zip: &mut Zip, entry: &Entry, path: &Path) -> Result<bool> {
        let mut data = match zip.by_index(entry.index) {
            Ok(data) if !data.encrypted() => data,
            Err(ZipError::Io(e)) if e.raw_os_error().is_some() => return Err(naming(archive, e)),
            _ => return Ok(false),
        };
        // An unfinished file must never look like a finished one.
        let partial = paths::partial(path);
        let mut file = match File::create(&partial) {
            Ok(file) => file,
            Err(e) if is_about_name(e.kind()) => return Ok(false),
            Err(e) => return Err(naming(path, e)),
        };
        let copied = self.copy(archive, &mut data, entry.size, &mut file, path);
        drop(file);
        let finished = match copied {
            Ok(true) => fs::rename(&partial, path).map(|()| true).map_err(|e| naming(path, e)),
            other => other,
        };
        if !matches!(finished, Ok(true)) {
            let _ = fs::remove_file(&partial);
        }
        finished
    }

    fn copy(&mut self, archive: &Path, data: &mut dyn Read, size: u64, file: &mut File, path: &Path) -> Result<bool> {
        let start = self.meter.state.bytes_done;
        let mut copied = 0;
        loop {
            let n = match data.read(&mut self.buffer) {
                Ok(0) => return Ok(copied == size),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.raw_os_error().is_some() => return Err(naming(archive, e)),
                Err(_) => return Ok(false),
            };
            copied += n as u64;
            if copied > size {
                return Ok(false);
            }
            file.write_all(&self.buffer[..n]).map_err(|e| naming(path, e))?;
            self.meter.state.bytes_done = start.saturating_add(copied);
            self.meter.report_if_due()?;
        }
    }

    fn fix_dates(&mut self) -> Result<()> {
        let folders: Vec<_> = std::mem::take(&mut self.folders).into_iter().collect();
        let meter = &mut self.meter;
        let mut tick = |_| meter.report_if_due().is_ok();
        let pairs = parallel(&folders, |(dir, wanted), _| pairs_in(dir, wanted), &mut tick).ok_or_else(cancelled)?;
        let pairs = pairs.concat();
        let batches: Vec<_> = pairs.chunks(DATE_BATCH).collect();
        let count = |batch: &&[(PathBuf, PathBuf)], report: &dyn Fn(usize)| {
            let set = batch.iter().filter(|(media, sidecar)| set_date(media, sidecar).is_some()).count();
            report(batch.len());
            set
        };
        self.report.dates_set = parallel(&batches, count, &mut tick).ok_or_else(cancelled)?.iter().sum();
        Ok(())
    }
}

fn set_date(media: &Path, sidecar: &Path) -> Option<()> {
    let taken = read_details(sidecar).ok()?.taken?;
    if fs::metadata(media).and_then(|m| m.modified()).is_ok_and(|m| m == taken) {
        return Some(());
    }
    OpenOptions::new().write(true).open(media).ok()?.set_modified(taken).ok()
}

/// The file system refuses this one name; others may still work.
fn is_about_name(kind: ErrorKind) -> bool {
    use ErrorKind::{AlreadyExists, InvalidFilename, InvalidInput, IsADirectory, NotADirectory};
    matches!(kind, AlreadyExists | InvalidFilename | InvalidInput | IsADirectory | NotADirectory)
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}
