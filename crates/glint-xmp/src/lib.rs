//! Star ratings in XMP sidecar files, plus ratings already embedded in JPEGs.

mod jpeg;
mod xml;

use glint_core::{GlintError, ImageFormat, Result, SUPPORTED_EXTENSIONS};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_SIDECAR: u64 = 4 * 1024 * 1024;

/// Camera formats Glint does not open but whose sidecars must survive when a same-named JPEG goes away.
const OTHER_RAW_EXTENSIONS: &[&str] =
    &["3fr", "crw", "dcr", "erf", "fff", "iiq", "kdc", "mef", "mos", "mrw", "raw", "rwl", "srf", "x3f"];

/// What the user marked a picture with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    /// 0 to 5 stars.
    pub rating: u8,
    /// `xmp:Rating = -1`. XMP has one slot for both, so a rejected picture has no stars.
    pub rejected: bool,
}

impl Mark {
    pub(crate) fn from_number(n: f64) -> Self {
        if n < 0.0 {
            Self { rating: 0, rejected: true }
        } else {
            Self { rating: n.min(5.0).round() as u8, rejected: false }
        }
    }

    fn number(self) -> i8 {
        if self.rejected {
            -1
        } else {
            self.rating.min(5) as i8
        }
    }
}

/// Path of the sidecar for an image: same folder, same stem, extension "xmp".
pub fn sidecar_path(image: &Path) -> PathBuf {
    image.with_extension("xmp")
}

/// The mark for an image: from its sidecar, else embedded in the file, else the default.
pub fn read(image: &Path) -> Mark {
    read_sidecar(image).or_else(|| read_embedded(image)).unwrap_or_default()
}

/// Only the sidecar. `None` if there is no sidecar or it has no rating.
pub fn read_sidecar(image: &Path) -> Option<Mark> {
    match load(&sidecar_path(image)) {
        Ok(Sidecar::Bytes(bytes)) => xml::rating(&bytes),
        _ => None,
    }
}

/// Write the mark to the sidecar, changing nothing in it but `xmp:Rating`.
///
/// Clearing the mark deletes a sidecar that holds nothing but Glint's own rating, unless the image has an
/// embedded rating: then an explicit 0 is kept, or the embedded stars would come back.
pub fn write(image: &Path, mark: Mark) -> Result<()> {
    if image.file_name().is_none() {
        return Err(GlintError::invalid("not a picture file"));
    }
    let path = sidecar_path(image);
    let number = mark.number();
    let bytes = match load(&path)? {
        Sidecar::TooBig => return Err(GlintError::invalid("the XMP sidecar is too large to edit safely")),
        Sidecar::Missing => Vec::new(),
        Sidecar::Bytes(bytes) => bytes,
    };
    let own = is_own(&bytes);
    if own || bytes.iter().all(u8::is_ascii_whitespace) {
        if number == 0 && read_embedded(image).unwrap_or_default() == Mark::default() {
            return if own { Ok(fs::remove_file(&path)?) } else { Ok(()) };
        }
        let new = template(number).into_bytes();
        return if new == bytes { Ok(()) } else { store(&path, &new, false) };
    }
    let new = xml::set_rating(&bytes, number)
        .ok_or_else(|| GlintError::invalid("the XMP sidecar is damaged or not XMP, so it was left unchanged"))?;
    if new == bytes {
        Ok(())
    } else {
        store(&path, &new, true)
    }
}

/// Bring the sidecar along after the image at `from` was renamed or moved to `to`.
///
/// While another picture still shares the old sidecar (RAW+JPEG) it is copied instead of moved, and a sidecar
/// that already belongs to another picture at the destination is never replaced.
pub fn follow_rename(from: &Path, to: &Path) -> Result<()> {
    let (old, new) = (sidecar_path(from), sidecar_path(to));
    if old == new || !old.try_exists()? {
        return Ok(());
    }
    let shared = has_sibling(from, &[from, to]);
    if same_path(&old, &new) {
        return if shared { Ok(()) } else { Ok(fs::rename(&old, &new)?) };
    }
    if new.exists() && has_sibling(to, &[to]) {
        if !shared && fs::read(&old)? == fs::read(&new)? {
            fs::remove_file(&old)?;
        }
        return Ok(());
    }
    if shared {
        return copy(&old, &new);
    }
    if fs::rename(&old, &new).is_err() {
        copy(&old, &new)?;
        fs::remove_file(&old)?;
    }
    Ok(())
}

/// Copy the sidecar after the image at `from` was copied to `to`. A sidecar that already belongs to another
/// picture at the destination is never replaced.
pub fn follow_copy(from: &Path, to: &Path) -> Result<()> {
    let (old, new) = (sidecar_path(from), sidecar_path(to));
    if same_path(&old, &new) || !old.try_exists()? || (new.exists() && has_sibling(to, &[to])) {
        return Ok(());
    }
    copy(&old, &new)
}

/// Delete the sidecar after its image was deleted, unless another picture still shares it (RAW+JPEG).
pub fn remove(image: &Path) -> Result<()> {
    let path = sidecar_path(image);
    if !path.try_exists()? || has_sibling(image, &[image]) {
        return Ok(());
    }
    Ok(fs::remove_file(&path)?)
}

fn read_embedded(image: &Path) -> Option<Mark> {
    if ImageFormat::from_path(image) != ImageFormat::Jpeg {
        return None;
    }
    jpeg::rating(File::open(image).ok()?)
}

enum Sidecar {
    Missing,
    TooBig,
    Bytes(Vec<u8>),
}

fn load(path: &Path) -> std::io::Result<Sidecar> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Sidecar::Missing),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::with_capacity(8 * 1024);
    file.take(MAX_SIDECAR + 1).read_to_end(&mut bytes)?;
    Ok(if bytes.len() as u64 > MAX_SIDECAR { Sidecar::TooBig } else { Sidecar::Bytes(bytes) })
}

fn template(number: i8) -> String {
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Glint\">\n \
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  \
         <rdf:Description rdf:about=\"\"\n    \
         xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n   \
         xmp:Rating=\"{number}\"/>\n \
         </rdf:RDF>\n\
         </x:xmpmeta>\n\
         <?xpacket end=\"w\"?>\n"
    )
}

fn is_own(bytes: &[u8]) -> bool {
    (-1..=5).any(|n| template(n).as_bytes() == bytes)
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || (cfg!(windows) && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
}

/// Whether a picture with the same stem as `image`, other than those in `skip`, exists next to it.
fn has_sibling(image: &Path, skip: &[&Path]) -> bool {
    let found = |ext: &OsStr| {
        let path = image.with_extension(ext);
        !skip.iter().any(|s| same_path(s, &path)) && path.exists()
    };
    SUPPORTED_EXTENSIONS
        .iter()
        .chain(OTHER_RAW_EXTENSIONS)
        .any(|ext| found(ext.as_ref()) || (!cfg!(windows) && found(ext.to_ascii_uppercase().as_ref())))
}

/// Create a uniquely named temporary file next to `path`, fill it, and rename it over `path`.
fn replace(path: &Path, fill: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<()> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = path.with_file_name(format!(".glint-{}-{nanos:x}-{n}.tmp", std::process::id()));
    let done = fill(&tmp).and_then(|()| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(done?)
}

/// `durable` flushes to disk before the rename, for sidecars that hold more than Glint's own rating.
fn store(path: &Path, bytes: &[u8], durable: bool) -> Result<()> {
    replace(path, |tmp| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(tmp)?;
        file.write_all(bytes)?;
        if durable {
            file.sync_data()?;
        }
        Ok(())
    })
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    replace(to, |tmp| fs::copy(from, tmp).map(|_| ()))
}
