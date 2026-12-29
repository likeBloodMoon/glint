//! Counts and decodes the pages of multi-page TIFF files, one page at a time.

mod chunk;
mod convert;
mod directory;
mod page;

#[cfg(test)]
mod tests;

use directory::Container;
use glint_core::{GlintError, ImageData, Orientation, Result};
use page::Page;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;

/// Number of pages in a TIFF: 1 for a single-page TIFF and for any file that is not a readable TIFF.
/// Walks only the directory chain; never decodes pixels and never reads the whole file into memory.
pub fn count_file(path: &Path) -> usize {
    File::open(path).map_or(1, |f| count_in(BufReader::new(f)))
}

/// Like [`count_file`], for a file already in memory.
pub fn count(bytes: &[u8]) -> usize {
    count_in(Cursor::new(bytes))
}

/// Decodes page `page` (0-based) to 8-bit RGBA.
pub fn decode_file(path: &Path, page: usize) -> Result<ImageData> {
    decode_in(BufReader::new(File::open(path)?), page)
}

/// Like [`decode_file`], for a file already in memory.
pub fn decode(bytes: &[u8], page: usize) -> Result<ImageData> {
    decode_in(Cursor::new(bytes), page)
}

/// Width and height of page `page`, as [`decode_file`] would return it, without decoding it.
pub fn size_file(path: &Path, page: usize) -> Result<(u32, u32)> {
    size_in(BufReader::new(File::open(path)?), page)
}

fn count_in<R: Read + Seek>(reader: R) -> usize {
    Container::open(reader).map_or(1, |mut c| c.count())
}

fn size_in<R: Read + Seek>(reader: R, page: usize) -> Result<(u32, u32)> {
    let (mut container, dir) = find(reader, page)?;
    let (w, h) = page::size(&mut container, &dir)?;
    Ok(if orientation(&mut container, &dir).swaps_axes() { (h, w) } else { (w, h) })
}

fn decode_in<R: Read + Seek + Send>(reader: R, page: usize) -> Result<ImageData> {
    let (mut container, dir) = find(reader, page)?;
    let orientation = orientation(&mut container, &dir);
    let image = Page::read(&mut container, &dir)?.decode(container)?;
    Ok(glint_edit::apply_orientation(image, orientation))
}

fn find<R: Read + Seek>(reader: R, page: usize) -> Result<(Container<R>, directory::Directory)> {
    let mut container = Container::open(reader).ok_or_else(|| GlintError::decode("not a TIFF file"))?;
    let dir =
        container.find(page).ok_or_else(|| GlintError::decode(format!("the file has no page {}", page.saturating_add(1))))?;
    Ok((container, dir))
}

fn orientation<R: Read + Seek>(container: &mut Container<R>, dir: &directory::Directory) -> Orientation {
    let value = container.uint(dir, directory::ORIENTATION).and_then(|v| u32::try_from(v).ok());
    value.map_or(Orientation::Normal, Orientation::from_exif)
}
