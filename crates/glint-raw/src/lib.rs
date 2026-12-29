//! Finds the camera-made JPEG previews inside RAW files without touching the sensor data.

mod bmff;
mod jpeg;
mod raf;
mod source;
mod tiff;

#[cfg(test)]
mod tests;

use glint_core::{GlintError, Orientation, Result};
use source::Source;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

const RAW_EXTENSIONS: &[&str] =
    &["cr2", "cr3", "nef", "nrw", "arw", "sr2", "dng", "orf", "rw2", "raf", "pef", "srw"];

/// True for the camera RAW extensions Glint lists (case-insensitive).
pub fn is_raw_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| RAW_EXTENSIONS.iter().any(|r| r.eq_ignore_ascii_case(e)))
}

/// An embedded JPEG preview plus what the RAW container says about the shot.
#[derive(Clone, Debug, PartialEq)]
pub struct RawPreview {
    /// A complete JPEG stream (starts FF D8, ends FF D9).
    pub jpeg: Vec<u8>,
    /// From the RAW's own EXIF; still has to be applied to `jpeg`.
    pub orientation: Orientation,
    /// Pixel size of `jpeg`, before orientation.
    pub preview_size: Option<(u32, u32)>,
    /// Full RAW image size, before orientation, if the container states it.
    pub sensor_size: Option<(u32, u32)>,
    pub make: Option<String>,
    pub model: Option<String>,
}

/// The largest embedded JPEG preview.
pub fn largest_preview(path: &Path) -> Result<RawPreview> {
    extract(File::open(path)?, Pick::Largest)
}

/// [`largest_preview`] for a file already in memory.
pub fn largest_preview_in(bytes: &[u8]) -> Result<RawPreview> {
    extract(Cursor::new(bytes), Pick::Largest)
}

/// The smallest preview whose longest side is at least `min_side`, else the largest available.
pub fn small_preview(path: &Path, min_side: u32) -> Result<RawPreview> {
    extract(File::open(path)?, Pick::Small(min_side))
}

#[derive(Clone, Copy)]
enum Pick {
    Largest,
    Small(u32),
}

#[derive(Clone, Copy)]
struct Candidate {
    offset: u64,
    len: u64,
    size: (u32, u32),
    /// Offset of the SOF marker inside the stream; the real EOI can only come after it.
    sof: u64,
}

impl Candidate {
    fn area(&self) -> u64 {
        area(self.size)
    }
}

fn area(size: (u32, u32)) -> u64 {
    u64::from(size.0) * u64::from(size.1)
}

/// Everything a container walk collects.
#[derive(Default)]
struct Found {
    candidates: Vec<Candidate>,
    orientation: Option<Orientation>,
    make: Option<String>,
    model: Option<String>,
    sensor_size: Option<(u32, u32)>,
}

impl Found {
    /// Keeps the stream if it is an in-bounds, displayable JPEG. Returns its EXIF block's offset, if any.
    fn add<R: Read + Seek>(&mut self, src: &mut Source<R>, offset: u64, len: u64) -> Option<u64> {
        if self.candidates.iter().any(|c| c.offset == offset) {
            return None;
        }
        let info = jpeg::probe(src, offset, len)?;
        self.candidates.push(Candidate { offset, len, size: info.size, sof: info.sof });
        info.exif
    }
}

fn extract<R: Read + Seek>(reader: R, pick: Pick) -> Result<RawPreview> {
    let mut src = Source::new(reader)?;
    let mut found = Found::default();
    if src.starts_with(raf::MAGIC) {
        raf::walk(&mut src, &mut found);
    } else if src.array::<4>(4) == Some(*b"ftyp") {
        bmff::walk(&mut src, &mut found);
    } else {
        tiff::walk(&mut src, 0, &mut found);
    }

    let chosen = match pick {
        Pick::Largest => found.candidates.iter().max_by_key(|c| (c.area(), c.len)),
        Pick::Small(min) => found
            .candidates
            .iter()
            .filter(|c| c.size.0.max(c.size.1) >= min)
            .min_by_key(|c| (c.area(), c.len))
            .or_else(|| found.candidates.iter().max_by_key(|c| (c.area(), c.len))),
    };
    let Some(chosen) = chosen.copied() else {
        return Err(match src.take_error() {
            Some(e) => e.into(),
            None => GlintError::unsupported("this RAW file has no embedded preview"),
        });
    };

    let mut data = src.read_vec(chosen.offset, chosen.len)?;
    jpeg::finish(&mut data, chosen.sof as usize);
    Ok(RawPreview {
        jpeg: data,
        orientation: found.orientation.unwrap_or_default(),
        preview_size: Some(chosen.size),
        sensor_size: found.sensor_size,
        make: found.make,
        model: found.model,
    })
}
