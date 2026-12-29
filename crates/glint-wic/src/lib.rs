//! Fallback decoder that uses whatever codecs Windows has installed (HEIC, AVIF, JPEG XR, camera raw, ...).

use glint_core::{ImageData, Result};
use std::path::Path;

#[cfg(windows)]
mod wic;
#[cfg(windows)]
use wic as imp;
#[cfg(not(windows))]
mod stub;
#[cfg(not(windows))]
use stub as imp;

#[cfg(test)]
mod tests;

/// An image decoded by a Windows codec.
#[derive(Clone, Debug)]
pub struct WicImage {
    pub image: ImageData,
    /// Upright size before any scaling.
    pub original_size: (u32, u32),
    /// Friendly name of the decoder, e.g. "HEIF Image Decoder".
    pub codec: String,
}

/// True where the Windows Imaging Component exists.
pub fn available() -> bool {
    cfg!(windows)
}

/// Decode the first frame upright, scaled down so its longest side is at most `max_dimension`.
pub fn decode_file(path: &Path, max_dimension: Option<u32>) -> Result<WicImage> {
    imp::decode_file(path, max_dimension)
}

/// Like [`decode_file`], for a file already in memory.
pub fn decode_bytes(bytes: &[u8], max_dimension: Option<u32>) -> Result<WicImage> {
    imp::decode_bytes(bytes, max_dimension)
}

/// Upright size of the first frame, without decoding pixels.
pub fn probe_file(path: &Path) -> Result<(u32, u32)> {
    imp::probe_file(path)
}

/// Lower-case extensions (no dot) of every installed decoder, sorted. Empty if they cannot be listed.
pub fn extensions() -> Vec<String> {
    imp::extensions()
}
