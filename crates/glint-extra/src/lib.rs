//! JPEG XL, SVG and Photoshop decoding in pure Rust.

mod jxl;
mod psd;
mod scale;
mod svg;

use glint_core::{GlintError, ImageData, ImageFormat, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};

const MAX_SIDE: u32 = 16384;
const MAX_PIXELS: u64 = 256 << 20;

/// Recognises JPEG XL, SVG (also gzipped) and Photoshop files by content. A few KiB from the start of the
/// file are enough, unless an SVG opens with a longer comment.
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if jxl::is_jxl(bytes) {
        Some(ImageFormat::JpegXl)
    } else if bytes.starts_with(b"8BPS") {
        Some(ImageFormat::Psd)
    } else if svg::is_svg(bytes) {
        Some(ImageFormat::Svg)
    } else {
        None
    }
}

/// Size `decode` would produce without a `max_dimension`.
pub fn probe(bytes: &[u8], format: ImageFormat) -> Result<(u32, u32)> {
    guard(|| match format {
        ImageFormat::JpegXl => jxl::probe(bytes),
        ImageFormat::Svg => svg::probe(bytes),
        ImageFormat::Psd => psd::probe(bytes),
        other => Err(wrong_format(other)),
    })
}

/// Decodes to RGBA8 with straight alpha. With `max_dimension` the longest side is at most that.
pub fn decode(bytes: &[u8], format: ImageFormat, max_dimension: Option<u32>) -> Result<ImageData> {
    let max = max_dimension.map(|m| m.max(1));
    guard(|| match format {
        ImageFormat::JpegXl => jxl::decode(bytes).map(|img| scale::fit(img, max)),
        ImageFormat::Svg => svg::decode(bytes, max),
        ImageFormat::Psd => psd::decode(bytes).map(|img| scale::fit(img, max)),
        other => Err(wrong_format(other)),
    })
}

fn wrong_format(format: ImageFormat) -> GlintError {
    GlintError::unsupported(format!("{} is not handled by this decoder", format.name()))
}

fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(GlintError::decode("the file is damaged")))
}

fn check_size(width: u32, height: u32) -> Result<(u32, u32)> {
    if width == 0 || height == 0 {
        return Err(GlintError::decode("the image has no pixels"));
    }
    if width > MAX_SIDE || height > MAX_SIDE || width as u64 * height as u64 > MAX_PIXELS {
        return Err(GlintError::unsupported(format!("{width} x {height} pixels is too large")));
    }
    Ok((width, height))
}
