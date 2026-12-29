//! DDS texture decoder: legacy and DX10 headers, BC1-BC7 and the common uncompressed formats, to RGBA8.

mod blocks;
mod format;
mod header;
mod pixels;
#[cfg(test)]
mod tests;

use format::Codec;
use glint_core::{GlintError, ImageData, Result};
use header::Header;

/// Largest side accepted, in pixels.
pub const MAX_DIMENSION: u32 = 32768;

/// Below this many pixels, decoding stays on the calling thread.
const PARALLEL_PIXELS: usize = 256 * 256;
const MAX_THREADS: usize = 16;

/// What the header says about the texture; sizes describe the top mip level.
#[derive(Clone, Debug, PartialEq)]
pub struct DdsInfo {
    pub width: u32,
    pub height: u32,
    /// Readable name such as "BC4 (unsigned)", "BC7 sRGB" or "BGRA8".
    pub format: String,
    pub mip_levels: u32,
    /// Array layers (six per cube for cubemaps), or depth slices for a volume texture.
    pub layers: u32,
    pub is_cubemap: bool,
    pub is_volume: bool,
}

/// A decoded mip level of the first face, layer or slice.
pub struct DdsImage {
    pub image: ImageData,
    pub info: DdsInfo,
    pub mip_used: u32,
}

/// True if the bytes start with the "DDS " magic.
pub fn is_dds(bytes: &[u8]) -> bool {
    bytes.starts_with(b"DDS ")
}

/// Reads the header only; the pixel data may be missing.
pub fn probe(bytes: &[u8]) -> Result<DdsInfo> {
    header::parse(bytes).map(|h| h.info)
}

/// Decodes to RGBA8. With `max_dimension`, the smallest mip level whose longest side is still at least that
/// size is decoded instead of the top level; `info` always describes the top level.
pub fn decode(bytes: &[u8], max_dimension: Option<u32>) -> Result<DdsImage> {
    let header = header::parse(bytes)?;
    let data = bytes.get(header.data_offset..).unwrap_or_default();
    let level = header.locate(data, max_dimension)?;

    let len = level.width as usize * level.height as usize * 4;
    Vec::<u8>::new()
        .try_reserve_exact(len)
        .map_err(|_| GlintError::decode("not enough memory for this DDS texture"))?;
    let mut pixels = vec![0u8; len];
    decode_surface(&header, level.bytes, level.row_pitch, level.width as usize, &mut pixels);

    Ok(DdsImage {
        image: ImageData::from_rgba(level.width, level.height, pixels)?,
        info: header.info,
        mip_used: level.index,
    })
}

fn decode_surface(header: &Header, src: &[u8], pitch: usize, width: usize, out: &mut [u8]) {
    let row_bytes = width * 4;
    let lines = if header.codec.block_bytes().is_some() { 4 } else { 1 };
    let unit = row_bytes * lines;
    let units = out.len().div_ceil(unit);
    let threads = if out.len() / 4 < PARALLEL_PIXELS {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS)
    };
    let per_thread = units.div_ceil(threads);

    let work = |src: &[u8], out: &mut [u8]| {
        for (src, out) in src.chunks_exact(pitch).zip(out.chunks_mut(unit)) {
            match &header.codec {
                Codec::Pixels(px) => pixels::decode_row(px, src, out),
                codec => blocks::decode_block_row(codec, src, out, row_bytes),
            }
        }
        header.alpha.apply(out);
    };

    if threads == 1 {
        return work(src, out);
    }
    std::thread::scope(|s| {
        for (src, out) in src.chunks(per_thread * pitch).zip(out.chunks_mut(per_thread * unit)) {
            s.spawn(|| work(src, out));
        }
    });
}
