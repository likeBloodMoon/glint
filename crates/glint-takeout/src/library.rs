use crate::cancelled;
use crate::details::{read_details, Details};
use crate::matcher::match_sidecars;
use crate::names::{is_video, json_body};
use crate::work::parallel;
use glint_core::{is_supported_path, Result};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const REPORT_EVERY: usize = 256;
const JSON_BATCH: usize = 64;
/// Albums are one level deep in an export. A little more is read in case somebody sorted theirs.
const MAX_DEPTH: usize = 4;

/// Names of year folders in the languages known, with `#` for the year.
const YEAR_FOLDERS: &[&str] = &[
    "photos from #", "fotos von #", "fotos aus #", "fotos de #", "fotos del #", "photos de #", "foto da #", "foto dal #",
    "foto del #", "foto's van #", "foto's uit #", "zdjęcia z #", "fotky z roku #", "bilder från #", "foton från #",
    "billeder fra #", "bilder fra #", "фото за # год", "# 年の写真",
];

/// One photo of an export.
#[derive(Clone, Debug, PartialEq)]
pub struct Photo {
    pub path: PathBuf,
    pub size: u64,
    /// From the sidecar; `None` when there is none.
    pub taken: Option<SystemTime>,
    /// The file's own date on disk.
    pub modified: Option<SystemTime>,
    /// Folders (album names) this photo appears in, year folders first, each once.
    pub albums: Vec<String>,
    /// People Google tagged in the photo.
    pub people: Vec<String>,
    pub favorite: bool,
    /// The description the user typed in Google Photos; `None` when empty.
    pub description: Option<String>,
    /// Files with this photo's name, size and date in other folders of the export (its album copies), which
    /// are not listed. They are told apart from the photo by name only: compare them with [`crate::same_file`]
    /// before treating one as the photo.
    pub copies: Vec<PathBuf>,
    /// The unedited originals this edited photo stands in for; they are not listed either.
    pub originals: Vec<PathBuf>,
}

/// A whole export, ready to browse.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    /// The folders that were read (one per extracted part).
    pub roots: Vec<PathBuf>,
    /// Every picture once, oldest first (by `taken`, else `modified`; ties by name).
    pub photos: Vec<Photo>,
    /// Album folder names with their photo counts, year folders first then by name.
    pub albums: Vec<(String, usize)>,
    /// Every person tagged anywhere, with their photo counts, most photos first then by name.
    pub people: Vec<(String, usize)>,
    /// Different videos.
    pub videos: usize,
    /// Copies left out because the same photo was already listed.
    pub duplicates: usize,
}

/// The folder Glint moves rejected pictures into, beside where they were.
const REJECTED: &str = "_Rejected";

struct Dir {
    path: PathBuf,
    /// Relative to the root, empty for the root itself.
    album: String,
    depth: usize,
}

struct MediaFile {
    name: String,
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Default)]
struct Listing {
    media: Vec<MediaFile>,
    json: Vec<(String, PathBuf)>,
    dirs: Vec<Dir>,
}

struct Sidecar {
    name: String,
    path: PathBuf,
    details: Details,
}

/// One album, put together from all parts of the export.
#[derive(Default)]
struct Album {
    media: Vec<MediaFile>,
    json: Vec<Sidecar>,
}

/// Reads the whole export. `progress` gets the number of files seen so far; returning false cancels.
///
/// The same name, size and date in two folders is one photo; a copy whose date is unknown counts as the same
/// too, and what is known about the copies is put together. Originals are left out where their edited copy exists, and so is everything in the trash.
pub fn scan(roots: &[PathBuf], progress: &mut dyn FnMut(usize) -> bool) -> Result<Library> {
    let mut seen = 0;
    let mut tick = |files| {
        seen += files;
        progress(seen)
    };
    let mut library = Library { roots: roots.to_vec(), ..Library::default() };
    let albums = read_albums(roots, &mut tick)?;

    let sizes: Vec<_> = albums.iter().map(|(name, album)| (name.as_str(), album.media.len())).collect();
    let years = year_folders(&sizes);
    let mut order: Vec<_> = albums.iter().map(|(name, album)| (!years.contains(name.as_str()), name, album)).collect();
    order.sort_by_key(|(own, name, _)| (*own, *name));

    let (mut photos, mut videos) = (Unique::default(), Unique::default());
    for (_, name, album) in &order {
        if !tick(0) {
            return Err(cancelled());
        }
        for (file, details, originals) in album.shown() {
            let unique = if is_video(&file.path) { &mut videos } else { &mut photos };
            unique.add(file, details, originals, name);
        }
    }

    let counts = count_names(photos.list.iter().map(|p| &p.albums));
    let count = |(_, name, _): &(bool, &String, &Album)| Some((name.to_string(), *counts.get(name.as_str())?));
    library.albums = order.iter().filter_map(count).collect();
    let people = count_names(photos.list.iter().map(|p| &p.people));
    library.people = people.into_iter().map(|(name, count)| (name.to_owned(), count)).collect();
    library.people.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    library.videos = videos.list.len();
    library.duplicates = photos.duplicates;
    library.photos = photos.list;
    library.photos.sort_by_cached_key(|p| {
        let time = p.taken.or(p.modified);
        (time.is_none(), time, p.path.file_name().map(ToOwned::to_owned), p.path.clone())
    });
    Ok(library)
}

/// In how many of the lists each name is. A list holds a name only once.
fn count_names<'a>(lists: impl Iterator<Item = &'a Vec<String>>) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for name in lists.flatten() {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    counts
}

fn read_albums(roots: &[PathBuf], tick: &mut dyn FnMut(usize) -> bool) -> Result<BTreeMap<String, Album>> {
    let mut albums: BTreeMap<String, Album> = BTreeMap::new();
    let mut json = Vec::new();
    let root = |path: &PathBuf| Dir { path: path.clone(), album: String::new(), depth: 0 };
    for root in roots {
        fs::read_dir(root)?;
    }
    let mut level: Vec<_> = roots.iter().map(root).collect();
    while !level.is_empty() {
        let listings = parallel(&level, read_dir, tick).ok_or_else(cancelled)?;
        let mut next = Vec::new();
        for (dir, listing) in level.into_iter().zip(listings) {
            next.extend(listing.dirs);
            json.extend(listing.json.into_iter().map(|(name, path)| (dir.album.clone(), name, path)));
            if !listing.media.is_empty() {
                albums.entry(dir.album).or_default().media.extend(listing.media);
            }
        }
        level = next;
    }

    json.retain(|(album, ..)| albums.contains_key(album));
    let batches: Vec<_> = json.chunks(JSON_BATCH).collect();
    let parsed = parallel(&batches, |batch, report| {
        let parsed: Vec<_> = batch.iter().map(|(_, _, path)| read_details(path).ok()).collect();
        report(batch.len());
        parsed
    }, tick);
    let parsed = parsed.ok_or_else(cancelled)?.into_iter().flatten();
    for ((album, name, path), details) in json.into_iter().zip(parsed) {
        if let (Some(album), Some(details)) = (albums.get_mut(&album), details) {
            album.json.push(Sidecar { name, path, details });
        }
    }
    Ok(albums)
}

fn read_dir(dir: &Dir, report: &dyn Fn(usize)) -> Listing {
    let mut listing = Listing::default();
    let mut unreported = 0;
    for entry in fs::read_dir(&dir.path).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if kind.is_dir() {
            // Pictures the user rejected were moved there to be out of the way: they are not in the library.
            if dir.depth < MAX_DEPTH && name != REJECTED {
                let album = if dir.album.is_empty() { name } else { format!("{}/{name}", dir.album) };
                listing.dirs.push(Dir { path, album, depth: dir.depth + 1 });
            }
        } else if json_body(&name).is_some() {
            listing.json.push((name, path));
        } else if is_supported_path(&path) || is_video(&path) {
            let Ok(metadata) = entry.metadata() else { continue };
            listing.media.push(MediaFile { name, path, size: metadata.len(), modified: metadata.modified().ok() });
            unreported += 1;
            if unreported == REPORT_EVERY {
                report(std::mem::take(&mut unreported));
            }
        }
    }
    report(unreported);
    listing
}

impl Album {
    /// The files to list with what their sidecars say, by name.
    fn shown(&self) -> Vec<(&MediaFile, Option<&Details>, Vec<PathBuf>)> {
        let mut names: Vec<_> = self.media.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        // Overlapping parts hold the same sidecar twice.
        let mut json: Vec<_> = self.json.iter().collect();
        json.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
        let copies = json.clone();
        json.dedup_by(|a, b| a.name == b.name);
        let json_names: Vec<_> = json.iter().map(|j| j.name.as_str()).collect();
        let matches = match_sidecars(&names, &json_names, &mut |i| json.get(i)?.details.title.clone());
        let replaced: HashSet<_> = matches.iter().filter_map(|m| m.edit_of).collect();

        let mut files: Vec<_> = self.media.iter().collect();
        files.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
        let mut shown = Vec::with_capacity(files.len());
        for file in files {
            let Ok(position) = names.binary_search(&file.name.as_str()) else { continue };
            if replaced.contains(&position) {
                continue;
            }
            let sidecar = matches[position].json.map(|j| json[j]).map(|first| {
                let from = copies.partition_point(|c| c.name < first.name);
                let same_name = copies[from..].iter().take_while(|c| c.name == first.name);
                same_name.copied().find(|c| c.path.parent() == file.path.parent()).unwrap_or(first)
            });
            let details = sidecar.map(|s| &s.details);
            if !details.is_some_and(|d| d.trashed) {
                // The original an edited photo replaces lies beside it under its own name.
                let original = matches[position].edit_of.map(|at| names[at]);
                let beside = |m: &&MediaFile| Some(m.name.as_str()) == original && m.path.parent() == file.path.parent();
                shown.push((file, details, self.media.iter().filter(beside).map(|m| m.path.clone()).collect()));
            }
        }
        shown
    }
}

#[derive(Default)]
struct Unique<'a> {
    list: Vec<Photo>,
    known: HashMap<(&'a str, u64), Vec<usize>>,
    duplicates: usize,
}

impl<'a> Unique<'a> {
    fn add(&mut self, file: &'a MediaFile, details: Option<&Details>, originals: Vec<PathBuf>, album: &str) {
        let taken = details.and_then(|d| d.taken);
        let known = self.known.entry((&file.name, file.size)).or_default();
        let list = &mut self.list;
        let same = |&&i: &&usize| list[i].taken == taken || list[i].taken.is_none() || taken.is_none();
        let exact = known.iter().find(|&&i| list[i].taken == taken);
        let known_as = exact.or_else(|| known.iter().find(same)).copied();
        let i = known_as.unwrap_or(list.len());
        if let Some(known_as) = known_as {
            self.duplicates += 1;
            list[known_as].copies.push(file.path.clone());
        } else {
            known.push(i);
            list.push(Photo {
                path: file.path.clone(),
                size: file.size,
                taken,
                modified: file.modified,
                albums: Vec::new(),
                people: Vec::new(),
                favorite: false,
                description: None,
                copies: Vec::new(),
                originals: Vec::new(),
            });
        }

        let photo = &mut list[i];
        photo.originals.extend(originals);
        if !album.is_empty() {
            add_name(&mut photo.albums, album);
        }
        if let Some(details) = details {
            photo.taken = photo.taken.or(taken);
            photo.favorite |= details.favorite;
            for person in &details.people {
                add_name(&mut photo.people, person);
            }
            if photo.description.is_none() {
                photo.description.clone_from(&details.description);
            }
        }
    }
}

fn add_name(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|n| n == name) {
        names.push(name.to_owned());
    }
}

/// The name with `#` for its only number, if that is a year.
fn year_template(name: &str) -> Option<String> {
    let is_digit = |c: char| c.is_ascii_digit();
    let from = name.find(is_digit)?;
    let rest = &name[from..];
    let digits = &rest[..rest.find(|c| !is_digit(c)).unwrap_or(rest.len())];
    let after = &rest[digits.len()..];
    let year = digits.len() == 4 && digits.parse().is_ok_and(|y: u32| (1800..=2100).contains(&y));
    (year && !after.contains(is_digit)).then(|| format!("{}#{after}", &name[..from]).to_lowercase())
}

/// Picks out the folders Google made for each year, given all folders and how many files they hold.
///
/// In a language that is not known here, it is the naming pattern that covers most files: the year folders
/// hold every photo, while `Italy 2023` holds only some.
fn year_folders<'a>(albums: &[(&'a str, usize)]) -> HashSet<&'a str> {
    let named: Vec<_> = albums.iter().filter_map(|&(name, files)| Some((name, files, year_template(name)?))).collect();
    let known = |template: &str| YEAR_FOLDERS.contains(&template.replace('’', "'").as_str());
    if named.iter().any(|(_, _, t)| known(t)) {
        return named.iter().filter(|(_, _, t)| known(t)).map(|(name, ..)| *name).collect();
    }
    let mut totals: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (_, files, template) in &named {
        let total = totals.entry(template).or_default();
        *total = (total.0 + files, total.1 + 1);
    }
    let best = totals.iter().max_by_key(|(template, total)| (**total, Reverse(**template))).map(|(t, _)| *t);
    named.iter().filter(|(_, _, t)| Some(t.as_str()) == best).map(|(name, ..)| *name).collect()
}

/// For every media file of `dir` that is in `wanted`: its path and that of its sidecar.
pub fn pairs_in(dir: &Path, wanted: &HashSet<String>) -> Vec<(PathBuf, PathBuf)> {
    let dir = Dir { path: dir.to_path_buf(), album: String::new(), depth: MAX_DEPTH };
    let mut listing = read_dir(&dir, &|_| {});
    listing.json.sort();
    let media: Vec<_> = listing.media.iter().map(|m| m.name.as_str()).collect();
    let json: Vec<_> = listing.json.iter().map(|(name, _)| name.as_str()).collect();
    let mut title = |i: usize| read_details(&listing.json.get(i)?.1).ok()?.title;
    let matches = match_sidecars(&media, &json, &mut title);
    let files = listing.media.iter().zip(matches).filter(|(file, _)| wanted.contains(&file.name));
    files.filter_map(|(file, m)| Some((file.path.clone(), listing.json.get(m.json?)?.1.clone()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn years(albums: &[(&'static str, usize)]) -> Vec<&'static str> {
        let mut found: Vec<_> = year_folders(albums).into_iter().collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn year_folders_are_told_from_albums() {
        assert_eq!(years(&[("Photos from 2022", 1), ("Italy 2023", 50), ("Trip", 9)]), ["Photos from 2022"]);
        assert_eq!(years(&[("Fotos von 2022", 5), ("Fotos von 2023", 5), ("Urlaub 2023", 5)]).len(), 2);
        assert_eq!(years(&[("X 2022 y", 5), ("X 2023 y", 5), ("Urlaub 2023", 7)]), ["X 2022 y", "X 2023 y"]);
        assert!(years(&[("Trip", 5), ("IMG 20230101", 2), ("Day 5 of 2023", 2)]).is_empty());
    }
}
