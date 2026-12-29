//! Clipboard access: images, text and (on Windows) files.

use arboard::Clipboard;
use glint_core::{GlintError, ImageData, Result};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

#[cfg(windows)]
mod win;

/// Put an image on the clipboard.
pub fn copy_image(img: &ImageData) -> Result<()> {
    let (width, height) = (img.width as usize, img.height as usize);
    let expected = width.checked_mul(height).and_then(|n| n.checked_mul(4));
    if img.is_empty() || expected != Some(img.pixels.len()) {
        return Err(GlintError::invalid("there is no valid image to copy"));
    }
    let data = arboard::ImageData { width, height, bytes: Cow::Borrowed(&img.pixels) };
    open()?.set_image(data).map_err(|e| describe("copy the image", e))
}

/// Read an image from the clipboard; `Ok(None)` when it holds none.
pub fn paste_image() -> Result<Option<ImageData>> {
    let data = match open()?.get_image() {
        Ok(data) => data,
        Err(arboard::Error::ContentNotAvailable) => return Ok(None),
        Err(e) => return Err(describe("paste the image", e)),
    };
    let too_large = |_| GlintError::invalid("the clipboard image is too large");
    let width = u32::try_from(data.width).map_err(too_large)?;
    let height = u32::try_from(data.height).map_err(too_large)?;
    let mut img = ImageData::from_rgba(width, height, data.bytes.into_owned())?;
    show_if_invisible(&mut img);
    Ok((!img.is_empty()).then_some(img))
}

/// Screenshots and older apps leave the alpha byte at 0, which would paste as nothing at all.
fn show_if_invisible(img: &mut ImageData) {
    let pixels = || img.pixels.chunks_exact(4);
    if pixels().all(|p| p[3] == 0) && pixels().any(|p| p[..3] != [0; 3]) {
        img.pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
}

/// Put text on the clipboard.
pub fn copy_text(text: &str) -> Result<()> {
    open()?.set_text(text).map_err(|e| describe("copy the text", e))
}

/// Put the file itself on the clipboard, so pasting in Explorer copies it. Elsewhere the path is copied as text.
pub fn copy_file(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    std::fs::metadata(&path)?;
    #[cfg(windows)]
    return win::copy_files(&[&without_verbatim_prefix(&path)]);
    #[cfg(not(windows))]
    copy_text(&path.to_string_lossy())
}

/// Files on the clipboard; empty when there are none, on error, and on platforms other than Windows.
pub fn pasted_file_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    return win::file_paths();
    #[cfg(not(windows))]
    Vec::new()
}

/// Size of the Win32 `DROPFILES` header, and so the offset of the file list.
const DROPFILES_LEN: u32 = 20;

/// `CF_HDROP` payload: a `DROPFILES` header, then NUL-terminated UTF-16LE paths closed by one more NUL.
pub fn build_dropfiles(paths: &[&Path]) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        DROPFILES_LEN as usize + paths.iter().map(|p| (p.as_os_str().len() + 1) * 2).sum::<usize>() + 4,
    );
    out.extend_from_slice(&DROPFILES_LEN.to_le_bytes()); // pFiles
    out.extend_from_slice(&[0; 12]); // pt.x, pt.y, fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for path in paths {
        push_utf16(&mut out, path);
        out.extend_from_slice(&[0, 0]);
    }
    if paths.is_empty() {
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

#[cfg(windows)]
fn push_utf16(out: &mut Vec<u8>, path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    out.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
}

#[cfg(not(windows))]
fn push_utf16(out: &mut Vec<u8>, path: &Path) {
    out.extend(path.to_string_lossy().encode_utf16().flat_map(u16::to_le_bytes));
}

/// Many apps reject `\\?\` paths, which `fs::canonicalize` produces, so hand them the plain form.
#[cfg(any(windows, test))]
fn without_verbatim_prefix(path: &Path) -> Cow<'_, Path> {
    let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) else {
        return Cow::Borrowed(path);
    };
    if let Some(share) = rest.strip_prefix(r"UNC\") {
        Cow::Owned(PathBuf::from(format!(r"\\{share}")))
    } else if rest.as_bytes().get(1) == Some(&b':') {
        Cow::Borrowed(Path::new(rest))
    } else {
        Cow::Borrowed(path)
    }
}

fn open() -> Result<Clipboard> {
    Clipboard::new().map_err(|e| describe("open the clipboard", e))
}

fn describe(action: &str, err: arboard::Error) -> GlintError {
    use arboard::Error::*;
    let reason = match err {
        ClipboardOccupied => "another app is using the clipboard",
        ClipboardNotSupported => "the clipboard is not available on this system",
        ConversionFailure => "the data is in a format that could not be converted",
        ContentNotAvailable => "the clipboard is empty",
        _ => "the system clipboard reported an error",
    };
    GlintError::other(format!("could not {action}: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(bytes: &[u8]) -> Vec<u16> {
        bytes[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
    }

    fn assert_header(bytes: &[u8]) {
        assert_eq!(bytes[..4], [20, 0, 0, 0]);
        assert_eq!(bytes[4..16], [0; 12]);
        assert_eq!(bytes[16..20], [1, 0, 0, 0]);
        assert_eq!(bytes.len() % 2, 0);
    }

    #[test]
    fn dropfiles_one_path() {
        let bytes = build_dropfiles(&[Path::new(r"C:\a.png")]);
        assert_header(&bytes);
        assert_eq!(bytes[20..24], [b'C', 0, b':', 0]);
        assert_eq!(list(&bytes), "C:\\a.png\0\0".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn dropfiles_two_paths_non_ascii() {
        let bytes = build_dropfiles(&[Path::new(r"C:\Bačka\űrhajó 🚀.jpg"), Path::new(r"D:\b.png")]);
        assert_header(&bytes);
        let expected: Vec<u16> = "C:\\Bačka\\űrhajó 🚀.jpg\0D:\\b.png\0\0".encode_utf16().collect();
        assert_eq!(list(&bytes), expected);
    }

    #[test]
    fn dropfiles_empty_list_is_still_terminated() {
        let bytes = build_dropfiles(&[]);
        assert_header(&bytes);
        assert_eq!(list(&bytes), [0, 0]);
    }

    #[test]
    fn verbatim_prefix_is_removed_only_when_safe() {
        let plain = |s: &str| without_verbatim_prefix(Path::new(s)).to_string_lossy().into_owned();
        assert_eq!(plain(r"\\?\C:\a.png"), r"C:\a.png");
        assert_eq!(plain(r"\\?\UNC\nas\pics\a.png"), r"\\nas\pics\a.png");
        assert_eq!(plain(r"\\?\Volume{1}\a.png"), r"\\?\Volume{1}\a.png");
        assert_eq!(plain(r"C:\a.png"), r"C:\a.png");
        assert_eq!(plain(r"\\?\"), r"\\?\");
    }

    #[test]
    fn invalid_images_are_rejected() {
        assert!(matches!(copy_image(&ImageData::new(0, 5)), Err(GlintError::Invalid(_))));
        let short = ImageData { width: 2, height: 2, pixels: vec![0; 3] };
        assert!(matches!(copy_image(&short), Err(GlintError::Invalid(_))));
    }

    #[test]
    fn unset_alpha_is_made_opaque() {
        let fixed = |pixels: &[u8]| {
            let mut img = ImageData::from_rgba(2, 1, pixels.to_vec()).unwrap();
            show_if_invisible(&mut img);
            img.pixels
        };
        assert_eq!(fixed(&[1, 2, 3, 0, 0, 0, 0, 0]), [1, 2, 3, 255, 0, 0, 0, 255]);
        for kept in [[1, 2, 3, 0, 4, 5, 6, 1], [0; 8], [9; 8]] {
            assert_eq!(fixed(&kept), kept);
        }
    }

    #[test]
    fn missing_file_is_an_error() {
        let path = std::env::temp_dir().join("glint-clipboard-no-such-file.png");
        assert!(matches!(copy_file(&path), Err(GlintError::Io(_))));
        assert!(copy_file(Path::new("")).is_err());
    }

    // Skipped on Windows, where it would replace the real clipboard contents.
    #[cfg(not(windows))]
    #[test]
    fn calls_never_panic() {
        let _ = copy_image(&ImageData::filled(2, 2, [1, 2, 3, 255]));
        let _ = paste_image();
        let _ = copy_text("glint");
        let _ = copy_file(&std::env::temp_dir());
        assert!(pasted_file_paths().is_empty());
    }

    #[test]
    fn errors_are_readable() {
        let e = describe("copy the image", arboard::Error::ClipboardOccupied);
        assert_eq!(e.to_string(), "could not copy the image: another app is using the clipboard");
    }
}
