//! The TIFF container: header, directory chain and tag values.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};

const MAX_DIRECTORIES: usize = 10_000;
const MAX_ENTRIES: u64 = 4096;

pub(crate) const NEW_SUBFILE_TYPE: u16 = 254;
pub(crate) const SUBFILE_TYPE: u16 = 255;
pub(crate) const WIDTH: u16 = 256;
pub(crate) const HEIGHT: u16 = 257;
pub(crate) const BITS_PER_SAMPLE: u16 = 258;
pub(crate) const COMPRESSION: u16 = 259;
pub(crate) const PHOTOMETRIC: u16 = 262;
pub(crate) const FILL_ORDER: u16 = 266;
pub(crate) const STRIP_OFFSETS: u16 = 273;
pub(crate) const ORIENTATION: u16 = 274;
pub(crate) const SAMPLES_PER_PIXEL: u16 = 277;
pub(crate) const ROWS_PER_STRIP: u16 = 278;
pub(crate) const STRIP_BYTE_COUNTS: u16 = 279;
pub(crate) const PLANAR_CONFIG: u16 = 284;
pub(crate) const PREDICTOR: u16 = 317;
pub(crate) const COLOR_MAP: u16 = 320;
pub(crate) const TILE_WIDTH: u16 = 322;
pub(crate) const TILE_LENGTH: u16 = 323;
pub(crate) const TILE_OFFSETS: u16 = 324;
pub(crate) const TILE_BYTE_COUNTS: u16 = 325;
pub(crate) const EXTRA_SAMPLES: u16 = 338;
pub(crate) const SAMPLE_FORMAT: u16 = 339;
pub(crate) const JPEG_TABLES: u16 = 347;
pub(crate) const YCBCR_SUBSAMPLING: u16 = 530;

#[derive(Clone, Copy)]
struct Layout {
    little: bool,
    big: bool,
}

impl Layout {
    fn uint(self, bytes: &[u8]) -> u64 {
        let join = |acc: u64, b: &u8| acc << 8 | u64::from(*b);
        if self.little {
            bytes.iter().rev().fold(0, join)
        } else {
            bytes.iter().fold(0, join)
        }
    }

    /// Bytes in an offset, and in the value field of an entry.
    fn word(self) -> usize {
        if self.big {
            8
        } else {
            4
        }
    }
}

/// The entry table of one image file directory.
pub(crate) struct Directory {
    table: Vec<u8>,
    layout: Layout,
}

impl Directory {
    /// Field type, value count and value field of `tag`.
    fn entry(&self, tag: u16) -> Option<(u64, u64, &[u8])> {
        let word = self.layout.word();
        let entry = self.table.chunks_exact(4 + 2 * word).find(|e| self.layout.uint(&e[..2]) == u64::from(tag))?;
        Some((self.layout.uint(&entry[2..4]), self.layout.uint(&entry[4..4 + word]), &entry[4 + word..]))
    }

    pub fn has(&self, tag: u16) -> bool {
        self.entry(tag).is_some()
    }

    fn is_image(&self) -> bool {
        self.has(WIDTH) && self.has(HEIGHT)
    }
}

/// An open TIFF or BigTIFF file.
pub(crate) struct Container<R> {
    reader: R,
    len: u64,
    first: u64,
    layout: Layout,
}

impl<R: Read + Seek> Container<R> {
    /// `None` when the file does not start with a TIFF header.
    pub fn open(mut reader: R) -> Option<Self> {
        let len = reader.seek(SeekFrom::End(0)).ok()?;
        let mut this = Self { reader, len, first: 0, layout: Layout { little: true, big: false } };
        let head = this.read(0, 8)?;
        this.layout.little = match &head[..2] {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        this.first = match this.layout.uint(&head[2..4]) {
            42 => this.layout.uint(&head[4..8]),
            43 if this.layout.uint(&head[4..6]) == 8 => {
                this.layout.big = true;
                let offset = this.read(8, 8)?;
                this.layout.uint(&offset)
            }
            _ => return None,
        };
        Some(this)
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn little_endian(&self) -> bool {
        self.layout.little
    }

    pub fn into_reader(self) -> R {
        self.reader
    }

    fn read(&mut self, offset: u64, len: u64) -> Option<Vec<u8>> {
        if offset.checked_add(len)? > self.len {
            return None;
        }
        read_range(&mut self.reader, offset, usize::try_from(len).ok()?, 0).ok()
    }

    /// Reads the directory at `offset` and the offset of the one after it.
    fn directory(&mut self, offset: u64) -> Option<(Directory, u64)> {
        let layout = self.layout;
        let (count_len, word) = if layout.big { (8, 8) } else { (2, 4) };
        let head = self.read(offset, count_len)?;
        let entries = layout.uint(&head);
        if entries > MAX_ENTRIES {
            return None;
        }
        let table_len = entries * (4 + 2 * word);
        let table = self.read(offset + count_len, table_len)?;
        // A file cut off right after its last directory is still readable.
        let next = self.read(offset + count_len + table_len, word).map_or(0, |b| layout.uint(&b));
        Some((Directory { table, layout }, next))
    }

    /// Visits every image directory in chain order until `visit` returns false.
    fn walk(&mut self, mut visit: impl FnMut(&mut Self, Directory) -> bool) {
        let mut seen = HashSet::new();
        let mut offset = self.first;
        while offset != 0 && seen.len() < MAX_DIRECTORIES && seen.insert(offset) {
            let Some((dir, next)) = self.directory(offset) else { return };
            if dir.is_image() && !visit(self, dir) {
                return;
            }
            offset = next;
        }
    }

    /// True for thumbnails, overview levels and transparency masks.
    fn is_auxiliary(&mut self, dir: &Directory) -> bool {
        self.uint(dir, NEW_SUBFILE_TYPE).is_some_and(|flags| flags & 0b101 != 0)
            || self.uint(dir, SUBFILE_TYPE) == Some(2)
    }

    pub fn count(&mut self) -> usize {
        let mut pages = 0;
        self.walk(|this, dir| {
            pages += usize::from(!this.is_auxiliary(&dir));
            true
        });
        pages.max(1)
    }

    pub fn find(&mut self, page: usize) -> Option<Directory> {
        let (mut pages, mut found, mut first) = (0, None, None);
        self.walk(|this, dir| {
            if this.is_auxiliary(&dir) {
                if pages == 0 && first.is_none() {
                    first = Some(dir);
                }
                return true;
            }
            if pages == page {
                found = Some(dir);
                return false;
            }
            pages += 1;
            true
        });
        // With nothing but auxiliary directories, the first one stands in as the only page.
        found.or(if pages == 0 && page == 0 { first } else { None })
    }

    /// The unsigned integers stored under `tag`, at most `max` of them.
    pub fn uints(&mut self, dir: &Directory, tag: u16, max: u64) -> Option<Vec<u64>> {
        let (kind, count, field) = dir.entry(tag)?;
        let size = match kind {
            1 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 13 => 4,
            16..=18 => 8,
            _ => return None,
        };
        let len = count.checked_mul(size)?;
        let wanted = count.min(max) * size;
        let bytes = if len <= field.len() as u64 {
            field[..wanted as usize].to_vec()
        } else {
            let offset = self.layout.uint(field);
            self.read(offset, wanted)?
        };
        Some(bytes.chunks_exact(size as usize).map(|b| self.layout.uint(b)).collect())
    }

    /// The first unsigned integer stored under `tag`.
    pub fn uint(&mut self, dir: &Directory, tag: u16) -> Option<u64> {
        self.uints(dir, tag, 1)?.first().copied()
    }
}

/// Reads exactly `len` bytes at `offset`, leaving room for `prefix` bytes in front of them.
pub(crate) fn read_range<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    len: usize,
    prefix: usize,
) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    data.try_reserve_exact(prefix.saturating_add(len)).map_err(|_| std::io::ErrorKind::OutOfMemory)?;
    data.resize(prefix, 0);
    reader.seek(SeekFrom::Start(offset))?;
    reader.take(len as u64).read_to_end(&mut data)?;
    if data.len() < prefix + len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(data)
}
