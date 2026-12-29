//! File operations for Glint: rename, copy, move, recycle, and the Windows shell hand-offs.

use glint_core::{GlintError, ImageFormat, Result};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "fallback.rs")]
mod platform;
#[cfg(any(windows, test))]
mod wide;

/// Longest file name NTFS accepts, in UTF-16 units.
const MAX_NAME_LEN: usize = 255;

/// Checks a bare file name against the Windows naming rules; the error text can be shown to the user.
pub fn validate_filename(name: &str) -> std::result::Result<(), String> {
    if name.trim().is_empty() {
        return Err("The name cannot be empty.".into());
    }
    if let Some(c) = name.chars().find(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')) {
        return Err(format!("The name cannot contain {c}"));
    }
    if name.chars().any(char::is_control) {
        return Err("The name cannot contain control characters.".into());
    }
    if name.ends_with(['.', ' ']) {
        return Err("The name cannot end with a dot or a space.".into());
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    if is_reserved_device(stem) {
        return Err(format!("\"{stem}\" is a name reserved by Windows."));
    }
    if name.encode_utf16().count() > MAX_NAME_LEN {
        return Err(format!("The name is too long (the limit is {MAX_NAME_LEN} characters)."));
    }
    Ok(())
}

fn is_reserved_device(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    // Windows also treats superscript 1-3 as port digits.
    upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
        .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

/// Path for `file_name` in `dir` that is not taken yet: `a.jpg`, then `a (2).jpg`, `a (3).jpg`, ...
pub fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    unique_path_os(dir, OsStr::new(file_name))
}

fn unique_path_os(dir: &Path, file_name: &OsStr) -> PathBuf {
    let first = dir.join(file_name);
    if !is_taken(&first) {
        return first;
    }
    let name = Path::new(file_name);
    let stem = name.file_stem().unwrap_or(file_name);
    let mut n = 2u64;
    loop {
        let mut candidate = stem.to_os_string();
        candidate.push(format!(" ({n})"));
        if let Some(ext) = name.extension() {
            candidate.push(".");
            candidate.push(ext);
        }
        let path = dir.join(candidate);
        if !is_taken(&path) {
            return path;
        }
        n += 1;
    }
}

fn is_taken(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Moves a file to the Recycle Bin; fails rather than deleting permanently when there is none.
pub fn delete_to_recycle_bin(path: &Path) -> Result<()> {
    fs::symlink_metadata(path)?;
    trash::delete(path).map_err(|e| {
        GlintError::other(match e {
            trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
                let reason = description.strip_prefix("windows error: ").unwrap_or(&description);
                format!("Could not move the file to the Recycle Bin: {reason}")
            }
            e => format!("Could not move the file to the Recycle Bin: {e}"),
        })
    })?;
    // The shell has success codes that mean "left alone", which `trash` does not tell apart.
    if is_taken(path) {
        return Err(GlintError::other("Could not move the file to the Recycle Bin: Windows left it in place."));
    }
    Ok(())
}

/// Renames a file within its folder, keeping the extension if `new_name` has none. Never overwrites.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf> {
    validate_filename(new_name).map_err(GlintError::Invalid)?;
    let mut name = OsString::from(new_name);
    if let Some(ext) = path.extension().filter(|_| !has_extension(new_name)) {
        name.push(".");
        name.push(ext);
        validate_filename(&name.to_string_lossy()).map_err(GlintError::Invalid)?;
    }
    fs::symlink_metadata(path)?;
    let target = path.with_file_name(&name);
    if target == path {
        return Ok(target);
    }
    match platform::rename_no_replace(path, &target) {
        Ok(()) => Ok(target),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            Err(GlintError::invalid(format!("\"{}\" already exists in this folder.", name.to_string_lossy())))
        }
        Err(e) => Err(e.into()),
    }
}

/// "Trip 12.05.2024" and "Mr. Smith" have dots but no extension; taking them at face value would drop ".jpg".
fn has_extension(name: &str) -> bool {
    Path::new(name).extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic())
    })
}

/// Copies a file into `dir` under a free name and returns the new path.
pub fn copy_to(path: &Path, dir: &Path) -> Result<PathBuf> {
    let name = source_name(path)?;
    // Creating the target first claims the name, so a file appearing meanwhile is never overwritten.
    let target = loop {
        let target = unique_path_os(dir, name);
        match fs::File::create_new(&target) {
            Ok(_) => break target,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    if let Err(e) = fs::copy(path, &target) {
        let _ = platform::remove_file(&target);
        return Err(e.into());
    }
    Ok(target)
}

/// Moves a file into `dir` under a free name, across volumes if needed. A file already in `dir` stays as it is.
pub fn move_to(path: &Path, dir: &Path) -> Result<PathBuf> {
    let name = source_name(path)?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if parent == dir || matches!((parent.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b) {
        return Ok(path.to_path_buf());
    }
    loop {
        let target = unique_path_os(dir, name);
        match platform::rename_no_replace(path, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == ErrorKind::CrossesDevices => return copy_then_delete(path, dir),
            Err(e) => return Err(e.into()),
        }
    }
}

fn copy_then_delete(path: &Path, dir: &Path) -> Result<PathBuf> {
    let target = copy_to(path, dir)?;
    if let Err(e) = platform::remove_file(path) {
        // Only drop the copy while the original is certainly still there.
        if is_taken(path) {
            let _ = platform::remove_file(&target);
        }
        return Err(e.into());
    }
    Ok(target)
}

fn source_name(path: &Path) -> Result<&OsStr> {
    if !fs::metadata(path)?.is_file() {
        return Err(GlintError::invalid(format!("\"{}\" is not a file.", path.display())));
    }
    path.file_name().ok_or_else(|| GlintError::invalid("The path has no file name."))
}

/// Opens the containing folder with the file selected, without waiting for Explorer.
pub fn show_in_explorer(path: &Path) -> Result<()> {
    platform::show_in_explorer(&existing(path)?)
}

/// Shows the Windows "Open with" picker without blocking the caller.
pub fn open_with_dialog(path: &Path) -> Result<()> {
    platform::open_with_dialog(&existing(path)?)
}

/// Hands the picture to Windows' own print window, without blocking the caller.
pub fn print(path: &Path) -> Result<()> {
    platform::print(&existing(path)?)
}

/// Opens the file with its associated app.
pub fn open_default(path: &Path) -> Result<()> {
    platform::open_default(&existing(path)?)
}

fn existing(path: &Path) -> io::Result<PathBuf> {
    fs::metadata(path)?;
    std::path::absolute(path)
}

/// Opens an http or https address in the default browser; anything else is `Invalid`.
pub fn open_url(url: &str) -> Result<()> {
    if !is_web_url(url) {
        return Err(GlintError::invalid("Only http and https links can be opened."));
    }
    platform::open_url(url)
}

fn is_web_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.is_empty()
        && !rest.starts_with(['/', '?', '#'])
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"')
}

/// Sets the desktop background. Only JPEG, PNG and BMP work; other formats are `Unsupported`.
pub fn set_wallpaper(path: &Path) -> Result<()> {
    let format = ImageFormat::from_path(path);
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Bmp) {
        return Err(GlintError::unsupported(format!("{} files as desktop background", format.name())));
    }
    platform::set_wallpaper(&existing(path)?)
}

#[cfg(test)]
mod tests;
