//! Formats other crates decode: camera RAW (through the preview the camera embedded), JPEG XL, SVG and
//! PSD, and whatever codecs Windows itself has installed (HEIC, AVIF, JPEG XR, RAW development).

use crate::{jpeg, pixels, DecodeOptions, Decoded};
use glint_core::{GlintError, ImageData, ImageFormat, Orientation, Result};
use std::path::Path;

/// A RAW preview shorter than this on its long side is a thumbnail, not a picture to look at.
const USABLE_PREVIEW: u32 = 1200;
/// Thumbnail-sized requests take a small embedded preview instead of the full-size one.
const SMALL_REQUEST: u32 = 1024;

/// Formats `image` does not know, recognised by their first bytes.
pub(crate) fn sniff(head: &[u8]) -> ImageFormat {
    if let Some(format) = glint_extra::sniff(head) {
        return format;
    }
    if head.starts_with(b"II\xbc\x01") {
        return ImageFormat::JpegXr;
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return match &head[8..12] {
            b"avif" | b"avis" => ImageFormat::Avif,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" => ImageFormat::Heif,
            b"crx " => ImageFormat::Raw,
            _ => ImageFormat::Unknown,
        };
    }
    ImageFormat::Unknown
}

pub(crate) fn is_extra(format: ImageFormat) -> bool {
    matches!(format, ImageFormat::JpegXl | ImageFormat::Svg | ImageFormat::Psd)
}

pub(crate) fn is_system(format: ImageFormat) -> bool {
    matches!(format, ImageFormat::Heif | ImageFormat::Avif | ImageFormat::JpegXr)
}

pub(crate) fn decode_extra(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    let original_size = glint_extra::probe(bytes, format)?;
    let image = glint_extra::decode(bytes, format, opts.max_dimension)?;
    Ok(Decoded { image, format, original_size, orientation: Orientation::Normal, profile: None, converted: false })
}

/// What to tell the user when Windows has no codec for a format Glint leaves to it.
fn codec_hint(format: ImageFormat, reason: &GlintError) -> GlintError {
    if !glint_wic::available() {
        return GlintError::unsupported(format!("{} files open through Windows' own codecs", format.name()));
    }
    let extension = match format {
        ImageFormat::Heif => "the \"HEIF Image Extensions\" (and for most photos \"HEVC Video Extensions\")",
        ImageFormat::Avif => "the \"AV1 Video Extension\"",
        ImageFormat::Raw => "the \"Raw Image Extension\"",
        _ => {
            let reason = reason.to_string();
            return GlintError::unsupported(reason.strip_prefix("not supported: ").unwrap_or(&reason));
        }
    };
    let reason = reason.to_string();
    let reason = reason.strip_prefix("not supported: ").unwrap_or(&reason).trim_end_matches('.');
    GlintError::unsupported(format!("{reason}. Installing {extension} from the Microsoft Store adds it."))
}

fn from_system(decoded: glint_wic::WicImage, format: ImageFormat) -> Decoded {
    // Windows hands the picture back upright.
    Decoded {
        image: decoded.image,
        format,
        original_size: decoded.original_size,
        orientation: Orientation::Normal,
        profile: None,
        converted: false,
    }
}

pub(crate) fn decode_system(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    glint_wic::decode_bytes(bytes, opts.max_dimension).map(|d| from_system(d, format)).map_err(|e| codec_hint(format, &e))
}

/// Like `decode_system`, but lets the codec open the file itself, which is the route they are built for.
pub(crate) fn decode_system_file(path: &Path, format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    glint_wic::decode_file(path, opts.max_dimension).map(|d| from_system(d, format)).map_err(|e| codec_hint(format, &e))
}

/// Last resort for a file the built-in decoders turned down: maybe Windows can read it.
pub(crate) fn rescue(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Option<Decoded> {
    if !glint_wic::available() {
        return None;
    }
    glint_wic::decode_bytes(bytes, opts.max_dimension).ok().map(|d| from_system(d, format))
}

fn preview_image(preview: &glint_raw::RawPreview, opts: &DecodeOptions) -> Result<Decoded> {
    // The camera's orientation tag belongs to the RAW file; the preview's own tag must not be applied on top.
    let plain = DecodeOptions { apply_orientation: false, ..*opts };
    let decoded = match jpeg::decode(&preview.jpeg, &plain, pixels::threads()) {
        Some(decoded) => decoded,
        None => crate::decode_generic(&preview.jpeg, ImageFormat::Jpeg, &plain)?,
    };
    let orientation = preview.orientation;
    let applied = if opts.apply_orientation { orientation } else { Orientation::Normal };
    let (stored_w, stored_h) = decoded.original_size;
    let (w, h, rgba) = pixels::orient(decoded.image.pixels, decoded.image.width, decoded.image.height, applied)?;
    Ok(Decoded {
        image: ImageData::from_rgba(w, h, rgba)?,
        format: ImageFormat::Raw,
        original_size: if applied.swaps_axes() { (stored_h, stored_w) } else { (stored_w, stored_h) },
        orientation,
        profile: decoded.profile,
        converted: decoded.converted,
    })
}

/// A camera RAW file: the full-size JPEG the camera stored inside it, which is what makes RAW browsing as
/// fast as JPEG. Files that carry only a thumbnail go to Windows' RAW codec when there is one.
pub(crate) fn decode_raw(path: &Path, opts: &DecodeOptions) -> Result<Decoded> {
    let small = opts.max_dimension.filter(|&max| max <= SMALL_REQUEST);
    let preview = match small {
        Some(max) => glint_raw::small_preview(path, max),
        None => glint_raw::largest_preview(path),
    };
    let usable = |p: &glint_raw::RawPreview| {
        small.is_some() || p.preview_size.is_none_or(|(w, h)| w.max(h) >= USABLE_PREVIEW)
    };
    match preview {
        Ok(p) if usable(&p) => preview_image(&p, opts),
        other => {
            if glint_wic::available() {
                if let Ok(decoded) = glint_wic::decode_file(path, opts.max_dimension) {
                    return Ok(from_system(decoded, ImageFormat::Raw));
                }
            }
            match other {
                Ok(p) => preview_image(&p, opts),
                Err(e @ GlintError::Unsupported(_)) => Err(codec_hint(ImageFormat::Raw, &e)),
                Err(e) => Err(e),
            }
        }
    }
}

/// Upright size of a RAW file as `decode_raw` would show it.
pub(crate) fn raw_size(path: &Path) -> Result<(u32, u32)> {
    match glint_raw::largest_preview(path) {
        Ok(p) => {
            let (w, h) = p.preview_size.ok_or_else(|| GlintError::decode("preview has no size"))?;
            if w.max(h) < USABLE_PREVIEW && glint_wic::available() {
                if let Ok(size) = glint_wic::probe_file(path) {
                    return Ok(size);
                }
            }
            Ok(if p.orientation.swaps_axes() { (h, w) } else { (w, h) })
        }
        Err(e) => glint_wic::probe_file(path).map_err(|_| e),
    }
}

/// A small upright preview of a RAW file, for showing something at once. `None` if it has none.
pub(crate) fn raw_thumbnail(path: &Path, min_side: u32) -> Option<ImageData> {
    let preview = glint_raw::small_preview(path, min_side).ok()?;
    let opts = DecodeOptions { max_dimension: Some(min_side.max(256) * 2), ..Default::default() };
    preview_image(&preview, &opts).ok().map(|d| d.image)
}
