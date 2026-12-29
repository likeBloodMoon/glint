use crate::details::read_details;
use crate::names::{is_media, json_body};
use std::fs::{self, DirEntry};
use std::path::{Path, PathBuf};

/// Limits that keep ordinary folders cheap.
const MAX_ENTRIES: usize = 4096;
const MAX_PARTS: usize = 256;
const PART_ENTRIES: usize = 256;
const MAX_ALBUMS: usize = 64;
const ALBUM_ENTRIES: usize = 512;
/// Albums with media but no .json after which the search ends.
const BARE_ALBUMS: usize = 16;
const JSON_TRIES: usize = 3;
const MAX_DEPTH: usize = 3;

/// From a path the user opened to the Google Photos folders it stands for, or empty.
///
/// Accepts the photos folder, the "Takeout" folder, a folder of extracted parts and the destination of an
/// import. What a folder holds decides, not its localised name. A folder that has pictures directly in it is
/// an ordinary one.
pub fn find_roots(path: &Path) -> Vec<PathBuf> {
    let Some(children) = subfolders(path, MAX_ENTRIES) else { return Vec::new() };
    if children.is_empty() {
        return Vec::new();
    }
    let candidates = nested(path, &children);
    let (mut roots, others): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|c| is_photos_folder(c));
    if roots.is_empty() {
        return sole_folder(path, children);
    }
    // A part can hold nothing but pictures whose sidecars are in the next one.
    let same_name = |c: &PathBuf| roots.iter().any(|r| r.file_name() == c.file_name());
    let bare: Vec<_> = others.into_iter().filter(same_name).collect();
    roots.extend(bare);
    roots.sort();
    roots
}

/// Folders below `path` that could be the photos folder of an extracted part.
fn nested(path: &Path, children: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut parts: Vec<_> = children.iter().collect();
    parts.sort_by_key(|c| (!name(c).starts_with("takeout"), *c));
    if name(path) == "takeout" {
        found.extend(children.iter().cloned());
    }
    for part in parts.into_iter().take(MAX_PARTS) {
        if name(part).starts_with("google") {
            found.push(part.clone());
        }
        for inner in subfolders(part, PART_ENTRIES).unwrap_or_default() {
            if name(part) == "takeout" || name(&inner).starts_with("google") {
                found.push(inner);
            } else if name(&inner) == "takeout" {
                found.extend(subfolders(&inner, PART_ENTRIES).unwrap_or_default());
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// `path` itself, or the photos folder at the end of a chain of folders that hold only one folder each.
fn sole_folder(path: &Path, mut children: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut dir = path.to_path_buf();
    for _ in 0..=MAX_DEPTH {
        if any_album(&children) {
            return vec![dir];
        }
        match <[PathBuf; 1]>::try_from(children) {
            Ok([only]) => dir = only,
            Err(_) => break,
        }
        children = subfolders(&dir, MAX_ENTRIES).unwrap_or_default();
    }
    Vec::new()
}

fn is_photos_folder(dir: &Path) -> bool {
    subfolders(dir, MAX_ENTRIES).is_some_and(|albums| any_album(&albums))
}

/// True when one of these folders holds sidecars of photos.
fn any_album(folders: &[PathBuf]) -> bool {
    let mut folders: Vec<_> = folders.iter().collect();
    // Year folders are the likeliest.
    let has_year = |p: &Path| name(p).bytes().filter(u8::is_ascii_digit).count() == 4;
    folders.sort_by_key(|p| (!has_year(p), *p));
    let mut bare = 0;
    for folder in folders.into_iter().take(MAX_ALBUMS) {
        match has_sidecars(folder) {
            Some(true) => return true,
            Some(false) => bare += 1,
            None => {}
        }
        if bare == BARE_ALBUMS {
            break;
        }
    }
    false
}

/// `None` for a folder without media.
fn has_sidecars(dir: &Path) -> Option<bool> {
    let (mut media, mut tries) = (false, 0);
    for entry in fs::read_dir(dir).ok()?.flatten().take(ALBUM_ENTRIES) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if is_media(name) {
            media = true;
        } else if json_body(name).is_some() && tries < JSON_TRIES && !name.eq_ignore_ascii_case("metadata.json") {
            tries += 1;
            if read_details(&entry.path()).is_ok() {
                return Some(true);
            }
        }
    }
    media.then_some(false)
}

/// The folders in `dir`, sorted; `None` if it has media files of its own or cannot be read.
fn subfolders(dir: &Path, limit: usize) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    let is_dir = |e: &DirEntry| e.file_type().is_ok_and(|t| t.is_dir());
    for entry in fs::read_dir(dir).ok()?.flatten().take(limit) {
        if is_dir(&entry) {
            found.push(entry.path());
        } else if entry.file_name().to_str().is_some_and(is_media) {
            return None;
        }
    }
    found.sort();
    Some(found)
}

fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}
