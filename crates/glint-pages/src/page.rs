//! One page: reads its tags, unpacks its strips or tiles and assembles the pixels.

use crate::chunk::{Codec, Format};
use crate::convert::{expand_to_bytes, Alpha, Converter, Model, Samples};
use crate::directory::*;
use glint_core::{GlintError, ImageData, Result};
use std::io::{Read, Seek};
use std::sync::{Mutex, MutexGuard, PoisonError};

const MAX_PIXELS: u64 = 1_000_000_000;
/// Smaller pages are decoded on the calling thread.
const PARALLEL_PIXELS: usize = 2_000_000;

pub(crate) struct Page {
    width: usize,
    height: usize,
    chunk_width: usize,
    chunk_height: usize,
    tiled: bool,
    /// File offset and length of every chunk, plane after plane.
    chunks: Vec<(u64, usize)>,
    /// Planes to read: 1 when the samples of a pixel are stored together.
    planes: usize,
    format: Format,
    convert: Converter,
}

/// Stored width and height, before orientation.
pub(crate) fn size<R: Read + Seek>(file: &mut Container<R>, dir: &Directory) -> Result<(u32, u32)> {
    let mut side = |tag| file.uint(dir, tag).and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0);
    match (side(WIDTH), side(HEIGHT)) {
        (Some(w), Some(h)) => Ok((w, h)),
        _ => Err(GlintError::decode("the page has no valid size")),
    }
}

impl Page {
    pub fn read<R: Read + Seek>(file: &mut Container<R>, dir: &Directory) -> Result<Self> {
        let (width, height) = size(file, dir)?;
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(GlintError::unsupported(format!("{width}x{height} page is too large")));
        }
        let damaged = |what: &str| GlintError::decode(format!("the page has {what}"));

        let codec = Codec::from_tag(file.uint(dir, COMPRESSION).unwrap_or(1))?;
        let samples = match file.uint(dir, SAMPLES_PER_PIXEL).unwrap_or(1) {
            n @ 1..=0xffff => n as u16,
            _ => return Err(damaged("an invalid sample count")),
        };
        let bits = file.uints(dir, BITS_PER_SAMPLE, samples.into()).unwrap_or_else(|| vec![1]);
        let depth = bits.first().copied().unwrap_or(1);
        if bits.iter().any(|&b| b != depth) {
            return Err(GlintError::unsupported("TIFF pages with mixed bit depths"));
        }
        let sample_format = file.uint(dir, SAMPLE_FORMAT).unwrap_or(1);
        let kind = match (sample_format, depth) {
            (1 | 4, 1 | 2 | 4 | 8) => Samples::Byte,
            (1 | 4, 16) => Samples::Word,
            (3, 32) => Samples::Float,
            (2, _) => return Err(GlintError::unsupported(format!("signed {depth}-bit samples"))),
            (3, _) => return Err(GlintError::unsupported(format!("{depth}-bit float samples"))),
            _ => return Err(GlintError::unsupported(format!("{depth}-bit samples"))),
        };
        let depth = depth as u16;

        let model = match file.uint(dir, PHOTOMETRIC) {
            Some(0) => Model::Grey { inverted: true },
            Some(1 | 4) => Model::Grey { inverted: false },
            Some(2) => Model::Rgb,
            Some(3) => Model::Palette(palette(file, dir, depth)?),
            Some(5) => Model::Cmyk,
            Some(6) => Model::YCbCr,
            Some(8..=10) => return Err(GlintError::unsupported("Lab colour in TIFF files")),
            Some(other) => return Err(GlintError::unsupported(format!("TIFF colour type {other}"))),
            None if samples >= 3 => Model::Rgb,
            None => Model::Grey { inverted: codec == Codec::Fax4 },
        };
        let channels = model.channels();
        if samples < channels {
            return Err(damaged("too few samples per pixel"));
        }
        let alpha = match file.uint(dir, EXTRA_SAMPLES) {
            _ if samples == channels || matches!(model, Model::Palette(_)) => Alpha::None,
            Some(1) => Alpha::Associated,
            Some(2) => Alpha::Straight,
            Some(_) => Alpha::None,
            None if samples == channels + 1 => Alpha::Straight,
            None => Alpha::None,
        };

        let planar = samples > 1 && file.uint(dir, PLANAR_CONFIG) == Some(2);
        if matches!(model, Model::YCbCr) && (planar || codec != Codec::Jpeg) {
            let subsampling = file.uints(dir, YCBCR_SUBSAMPLING, 2).unwrap_or_else(|| vec![2, 2]);
            if subsampling != [1, 1] {
                return Err(GlintError::unsupported("subsampled YCbCr without JPEG compression"));
            }
        }
        if codec == Codec::Fax4 {
            if depth != 1 || samples != 1 {
                return Err(damaged("fax compression on more than one bit per pixel"));
            }
        }
        let predictor = match codec {
            Codec::Lzw | Codec::Deflate => match file.uint(dir, PREDICTOR).unwrap_or(1) {
                p @ 1..=3 => p as u16,
                p => return Err(GlintError::unsupported(format!("TIFF predictor {p}"))),
            },
            _ => 1,
        };
        let jpeg_tables = match codec {
            Codec::Jpeg => file.uints(dir, JPEG_TABLES, 1 << 16).unwrap_or_default(),
            _ => Vec::new(),
        };
        let used = channels + u16::from(alpha != Alpha::None);
        let stored = if planar { 1 } else { samples };
        let format = Format {
            codec,
            little_endian: file.little_endian(),
            samples: stored,
            bits: depth,
            float: kind == Samples::Float,
            predictor,
            lsb_first: file.uint(dir, FILL_ORDER) == Some(2),
            jpeg_tables: jpeg_tables.iter().map(|&b| b as u8).collect(),
        };

        let tiled = dir.has(TILE_OFFSETS);
        let mut side = |tag| file.uint(dir, tag).and_then(|v| usize::try_from(v).ok()).filter(|&v| v > 0);
        let (width, height) = (width as usize, height as usize);
        let (chunk_width, chunk_height) = if tiled {
            let (Some(w), Some(h)) = (side(TILE_WIDTH), side(TILE_LENGTH)) else {
                return Err(damaged("no valid tile size"));
            };
            if w > u32::MAX as usize {
                return Err(damaged("no valid tile size"));
            }
            (w, h)
        } else {
            (width, side(ROWS_PER_STRIP).unwrap_or(height).min(height))
        };
        if codec == Codec::Fax4 && chunk_width.max(chunk_height) > 0xffff {
            return Err(GlintError::unsupported("fax pages over 65535 pixels a side"));
        }

        let convert = Converter::new(model, alpha, kind, depth, usize::from(if planar { used } else { samples }));
        let planes = if planar { usize::from(used) } else { 1 };
        let mut page =
            Self { width, height, chunk_width, chunk_height, tiled, chunks: Vec::new(), planes, format, convert };
        page.chunks = page.locate(file, dir)?;
        Ok(page)
    }

    fn across(&self) -> usize {
        self.width.div_ceil(self.chunk_width)
    }

    fn per_plane(&self) -> usize {
        self.across() * self.height.div_ceil(self.chunk_height)
    }

    /// Pixel rows actually needed from the chunks of row `band`.
    fn rows(&self, band: usize) -> usize {
        self.chunk_height.min(self.height - band * self.chunk_height)
    }

    fn stride(&self) -> u64 {
        (self.chunk_width as u64 * u64::from(self.format.bits) * u64::from(self.format.samples)).div_ceil(8)
    }

    fn locate<R: Read + Seek>(&self, file: &mut Container<R>, dir: &Directory) -> Result<Vec<(u64, usize)>> {
        let needed = self.per_plane() * self.planes;
        let (offsets, counts) =
            if self.tiled { (TILE_OFFSETS, TILE_BYTE_COUNTS) } else { (STRIP_OFFSETS, STRIP_BYTE_COUNTS) };
        let offsets = file
            .uints(dir, offsets, needed as u64)
            .filter(|o| o.len() == needed)
            .ok_or_else(|| GlintError::decode("the page's data is missing"))?;
        let counts = file.uints(dir, counts, needed as u64).unwrap_or_default();

        let codec = self.format.codec;
        let locate = |(i, &offset): (usize, &u64)| {
            let unpacked = self.stride().checked_mul(self.rows(i % self.per_plane() / self.across()) as u64)?;
            let left = file.len().checked_sub(offset)?;
            let len = match counts.get(i) {
                _ if codec == Codec::None => unpacked,
                Some(&n) if n > 0 => n.min(left),
                // Some old writers leave the length out; with one strip it can only be the rest.
                _ if needed == 1 => left,
                _ => return None,
            };
            // Nothing useful packs to many times its own size, and overlapping chunks must not add up.
            let len = len.min(unpacked.saturating_mul(8).saturating_add(1 << 16));
            (len <= left && unpacked <= codec.max_unpacked(len)).then_some((offset, usize::try_from(len).ok()?))
        };
        let chunks: Option<Vec<_>> = offsets.iter().enumerate().map(locate).collect();
        chunks.ok_or_else(|| GlintError::decode("the file is damaged or cut short"))
    }

    pub fn decode<R: Read + Seek + Send>(&self, file: Container<R>) -> Result<ImageData> {
        let mut pixels = zeroed(self.width * self.height * 4)?;
        let band_len = self.chunk_height.min(self.height) * self.width * 4;
        let bands = self.height.div_ceil(self.chunk_height);
        let threads = if self.width * self.height < PARALLEL_PIXELS {
            1
        } else {
            std::thread::available_parallelism().map_or(1, |n| n.get())
        };
        // A page in one piece cannot be unpacked in parallel, but it can be converted that way.
        let workers = threads.min(bands);
        let converters = if workers == 1 { threads } else { 1 };

        let reader = Mutex::new(file.into_reader());
        let queue = Mutex::new(pixels.chunks_mut(band_len).enumerate());
        let failure = Mutex::new(None);
        run_on(workers, || loop {
            let Some((band, out)) = lock(&queue).next() else { return };
            if let Err(e) = self.decode_band(&reader, band, out, converters) {
                lock(&queue).by_ref().for_each(drop);
                lock(&failure).get_or_insert(e);
            }
        });
        if let Some(e) = lock(&failure).take() {
            return Err(e);
        }
        ImageData::from_rgba(self.width as u32, self.height as u32, pixels)
    }

    /// Decodes one strip, or one row of tiles, into its rows of the final image.
    fn decode_band<R: Read + Seek>(
        &self,
        reader: &Mutex<R>,
        band: usize,
        out: &mut [u8],
        threads: usize,
    ) -> Result<()> {
        for column in 0..self.across() {
            let index = band * self.across() + column;
            let left = column * self.chunk_width;
            let width = self.chunk_width.min(self.width - left);
            let (raw, stride) = self.unpack(reader, index, self.rows(band))?;
            self.convert.convert(&raw, stride, out, self.width * 4, left * 4..(left + width) * 4, threads);
        }
        Ok(())
    }

    /// Unpacks a chunk so that the samples of each pixel sit together; returns it with its row length.
    fn unpack<R: Read + Seek>(&self, reader: &Mutex<R>, index: usize, rows: usize) -> Result<(Vec<u8>, usize)> {
        let mut stride = self.stride() as usize;
        let mut woven = Vec::new();
        for plane in 0..self.planes {
            let (offset, len) = self.chunks[plane * self.per_plane() + index];
            let data = read_range(&mut *lock(reader), offset, len, self.format.prefix_len())?;
            let mut raw = self.format.unpack(data, self.chunk_width as u32, rows as u32, self.stride() as usize * rows)?;
            if self.convert.wants_bytes() && self.format.bits < 8 {
                let samples = self.chunk_width * usize::from(self.format.samples);
                raw = expand_to_bytes(&raw, self.stride() as usize, samples, self.format.bits)?;
                stride = samples;
            }
            if self.planes == 1 {
                return Ok((raw, stride));
            }
            if plane == 0 {
                woven = zeroed(raw.len() * self.planes)?;
            }
            let size = usize::from(self.format.bits).div_ceil(8);
            let pixels = woven.chunks_exact_mut(size * self.planes);
            pixels.zip(raw.chunks_exact(size)).for_each(|(px, s)| px[plane * size..][..size].copy_from_slice(s));
        }
        Ok((woven, stride * self.planes))
    }
}

fn palette<R: Read + Seek>(file: &mut Container<R>, dir: &Directory, bits: u16) -> Result<Vec<[u8; 4]>> {
    if bits > 8 {
        return Err(GlintError::unsupported(format!("{bits}-bit palettes")));
    }
    let len = 1usize << bits;
    let map = file.uints(dir, COLOR_MAP, 3 * len as u64).filter(|m| m.len() == 3 * len);
    let map = map.ok_or_else(|| GlintError::decode("the page has no colour table"))?;
    // Entries are 16-bit, but some writers store plain 8-bit values.
    let narrow = map.iter().all(|&v| v < 256);
    let level = |v: u64| if narrow { v as u8 } else { ((v.min(65535) * 255 + 32767) / 65535) as u8 };
    Ok((0..len).map(|i| [level(map[i]), level(map[len + i]), level(map[2 * len + i]), 255]).collect())
}

/// Zeroed buffer that reports exhaustion as an error instead of aborting.
pub(crate) fn zeroed(len: usize) -> Result<Vec<u8>> {
    // Reserve-and-drop probes for memory; `vec![0; n]` then gets lazily zeroed pages from the OS.
    let mut probe: Vec<u8> = Vec::new();
    probe.try_reserve_exact(len).map_err(|_| GlintError::unsupported("the page does not fit in memory"))?;
    drop(probe);
    Ok(vec![0; len])
}

/// Runs `work` on up to `threads` threads at once, the calling one included.
pub(crate) fn run_on(threads: usize, work: impl Fn() + Sync) {
    std::thread::scope(|s| {
        for _ in 1..threads {
            // Whatever a missing helper would have done is left to the others.
            if std::thread::Builder::new().spawn_scoped(s, &work).is_err() {
                break;
            }
        }
        work();
    });
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
