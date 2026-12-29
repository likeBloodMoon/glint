//! Decodes image files into RGBA8 [`ImageData`].

mod color;
mod jpeg;
mod more;
mod pixels;
mod pool;

pub use pool::recycle;

use color::Profile;
use glint_core::{GlintError, ImageData, ImageFormat, Orientation, Result};
use image::{ColorType, ImageDecoder, ImageError, ImageReader, Limits};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

const MAX_PIXELS: u64 = 1_000_000_000;
const MAX_ALLOC: u64 = 4 << 30;
/// Magic, header and the optional DX10 extension.
const DDS_HEADER_LEN: u64 = 148;
const TGA_FOOTER: &[u8] = b"TRUEVISION-XFILE.\0";

/// How to decode an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeOptions {
    /// Downscale so the longest side is at most this many pixels.
    pub max_dimension: Option<u32>,
    /// Bake the EXIF orientation into the pixels.
    pub apply_orientation: bool,
    /// Convert pictures with an embedded wide-gamut (or other non-sRGB) profile to sRGB.
    pub color_manage: bool,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        Self { max_dimension: None, apply_orientation: true, color_manage: true }
    }
}

/// A decoded image and what the file said about it.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub image: ImageData,
    pub format: ImageFormat,
    /// Size before any downscale, after orientation if it was applied.
    pub original_size: (u32, u32),
    /// Orientation stored in the file, whether or not it was applied.
    pub orientation: Orientation,
    /// Name of the file's colour profile when it has one that is not plain sRGB.
    pub profile: Option<String>,
    /// True when the pixels were converted from that profile to sRGB.
    pub converted: bool,
}

/// Reads and decodes an image file. The content decides the format; the extension is only a fallback.
pub fn decode_file(path: &Path, opts: &DecodeOptions) -> Result<Decoded> {
    // Camera RAW files are TIFF containers, so they are told apart by name, and read through their
    // embedded preview without loading the tens of megabytes of sensor data.
    if ImageFormat::from_path(path) == ImageFormat::Raw {
        return more::decode_raw(path, opts);
    }
    let started = std::time::Instant::now();
    let bytes = read_file(path)?;
    note(|n| *n = HowDecoded { read_ms: started.elapsed().as_secs_f32() * 1000.0, ..Default::default() });
    let format = or_extension(sniff_format(&bytes), path);
    if more::is_system(format) {
        drop(bytes);
        return more::decode_system_file(path, format, opts);
    }
    decode_routed(&bytes, format, opts)
}

/// How the last [`decode_file`] on this thread went: for the "why did this take so long" question.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HowDecoded {
    /// Milliseconds spent reading the file from disk.
    pub read_ms: f32,
    /// Which JPEG decoder ran, in a few words; empty for other formats.
    pub route: &'static str,
}

thread_local! {
    static HOW: std::cell::Cell<HowDecoded> = const { std::cell::Cell::new(HowDecoded { read_ms: 0.0, route: "" }) };
}

fn note(change: impl FnOnce(&mut HowDecoded)) {
    HOW.with(|how| {
        let mut value = how.get();
        change(&mut value);
        how.set(value);
    });
}

/// See [`HowDecoded`].
pub fn how_decoded() -> HowDecoded {
    HOW.with(std::cell::Cell::get)
}

/// The whole file, telling Windows it will be read front to back so it reads ahead in bigger steps.
#[cfg(windows)]
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(path)?;
    let len = file.metadata().map_or(0, |m| m.len() as usize);
    let mut bytes = Vec::with_capacity(len.saturating_add(1));
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(not(windows))]
fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Decodes an in-memory image file.
pub fn decode_bytes(bytes: &[u8], opts: &DecodeOptions) -> Result<Decoded> {
    decode_routed(bytes, sniff_format(bytes), opts)
}

fn decode_routed(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    if more::is_extra(format) {
        return more::decode_extra(bytes, format, opts);
    }
    if more::is_system(format) || format == ImageFormat::Raw {
        return more::decode_system(bytes, format, opts);
    }
    match decode_as(bytes, format, opts) {
        // A flavour of a known format that the built-in decoder lacks may still be readable by Windows.
        Err(e @ GlintError::Unsupported(_)) => more::rescue(bytes, format, opts).ok_or(e),
        other => other,
    }
}

/// Upright size and format of the picture `decode_file` would produce, read without decoding pixels where
/// the format allows. `orientation` is the file's EXIF orientation, which decides it for ordinary formats.
pub fn upright_size(path: &Path, orientation: Orientation) -> Result<(u32, u32, ImageFormat)> {
    if ImageFormat::from_path(path) == ImageFormat::Raw {
        let (w, h) = more::raw_size(path)?;
        return Ok((w, h, ImageFormat::Raw));
    }
    let (w, h, format) = probe(path)?;
    let turned = orientation.swaps_axes() && !more::is_extra(format) && !more::is_system(format);
    Ok(if turned { (h, w, format) } else { (w, h, format) })
}

/// A small upright preview stored inside a camera RAW file. `None` for other files or when there is none.
pub fn raw_thumbnail(path: &Path, min_side: u32) -> Option<ImageData> {
    (ImageFormat::from_path(path) == ImageFormat::Raw).then(|| more::raw_thumbnail(path, min_side)).flatten()
}

/// Stored size (before orientation) and format, read from the header without decoding pixels.
pub fn probe(path: &Path) -> Result<(u32, u32, ImageFormat)> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut head = Vec::with_capacity(16);
    reader.by_ref().take(16).read_to_end(&mut head)?;
    let format = or_extension(sniff_format(&head), path);
    if more::is_extra(format) {
        drop(reader);
        let bytes = read_file(path)?;
        let (w, h) = glint_extra::probe(&bytes, format)?;
        return Ok((w, h, format));
    }
    if more::is_system(format) {
        drop(reader);
        let (w, h) = glint_wic::probe_file(path)?;
        return Ok((w, h, format));
    }
    if format == ImageFormat::Jpeg {
        if let Some((w, h)) = jpeg_size(&mut reader) {
            return Ok((w, h, format));
        }
    }
    reader.seek(SeekFrom::Start(0))?;
    if glint_dds::is_dds(&head) {
        let mut header = Vec::with_capacity(DDS_HEADER_LEN as usize);
        reader.take(DDS_HEADER_LEN).read_to_end(&mut header)?;
        let info = glint_dds::probe(&header)?;
        return Ok((info.width, info.height, format));
    }
    let (w, h) = open_decoder(reader, format)?.dimensions();
    Ok((w, h, format))
}

/// Identifies a format by its magic bytes. TGA is only recognised when `bytes` includes its v2 footer.
pub fn sniff_format(bytes: &[u8]) -> ImageFormat {
    use image::ImageFormat as F;
    match image::guess_format(bytes) {
        Ok(F::Png) => ImageFormat::Png,
        Ok(F::Jpeg) => ImageFormat::Jpeg,
        Ok(F::Gif) => ImageFormat::Gif,
        Ok(F::WebP) => ImageFormat::WebP,
        Ok(F::Tiff) => ImageFormat::Tiff,
        Ok(F::Ico) => ImageFormat::Ico,
        Ok(F::Qoi) => ImageFormat::Qoi,
        Ok(F::Hdr) => ImageFormat::Hdr,
        Ok(F::OpenExr) => ImageFormat::OpenExr,
        Ok(F::Dds) => ImageFormat::Dds,
        Ok(F::Farbfeld) => ImageFormat::Farbfeld,
        Ok(F::Bmp) => ImageFormat::Bmp,
        Ok(F::Pnm) if bytes.get(2).is_some_and(|b| b.is_ascii_whitespace() || *b == b'#') => ImageFormat::Pnm,
        _ if bytes.ends_with(TGA_FOOTER) => ImageFormat::Tga,
        _ => more::sniff(bytes),
    }
}

fn or_extension(sniffed: ImageFormat, path: &Path) -> ImageFormat {
    match sniffed {
        ImageFormat::Unknown => ImageFormat::from_path(path),
        known => known,
    }
}

fn backend_format(format: ImageFormat) -> Option<image::ImageFormat> {
    use image::ImageFormat as F;
    Some(match format {
        ImageFormat::Png => F::Png,
        ImageFormat::Jpeg => F::Jpeg,
        ImageFormat::Gif => F::Gif,
        ImageFormat::WebP => F::WebP,
        ImageFormat::Bmp => F::Bmp,
        ImageFormat::Tiff => F::Tiff,
        ImageFormat::Ico => F::Ico,
        ImageFormat::Qoi => F::Qoi,
        ImageFormat::Tga => F::Tga,
        ImageFormat::Hdr => F::Hdr,
        ImageFormat::OpenExr => F::OpenExr,
        ImageFormat::Pnm => F::Pnm,
        ImageFormat::Dds => F::Dds,
        ImageFormat::Farbfeld => F::Farbfeld,
        _ => return None,
    })
}

fn image_error(e: ImageError) -> GlintError {
    match e {
        ImageError::IoError(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => GlintError::Io(e),
        ImageError::Unsupported(e) => GlintError::unsupported(e.to_string()),
        ImageError::Limits(_) => GlintError::unsupported("image is too large"),
        e => GlintError::decode(e.to_string()),
    }
}

fn open_decoder<'a, R: BufRead + Seek + 'a>(reader: R, format: ImageFormat) -> Result<impl ImageDecoder + 'a> {
    let format = backend_format(format).ok_or_else(|| GlintError::unsupported("unrecognised image format"))?;
    let mut reader = ImageReader::with_format(reader, format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    reader.into_decoder().map_err(image_error)
}

fn decode_as(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    if glint_dds::is_dds(bytes) {
        return decode_dds(bytes, opts);
    }
    if format == ImageFormat::Jpeg {
        if let Some(decoded) = jpeg::decode(bytes, opts, pixels::threads()) {
            return Ok(decoded);
        }
    }
    match decode_generic(bytes, format, opts) {
        // The general TIFF reader refuses palettes, grey with alpha and a few more layouts that scanners write.
        Err(e) if format == ImageFormat::Tiff => decode_tiff_page(bytes, opts).map_err(|_| e),
        other => other,
    }
}

fn decode_tiff_page(bytes: &[u8], opts: &DecodeOptions) -> Result<Decoded> {
    let mut image = glint_pages::decode(bytes, 0)?;
    let original_size = (image.width, image.height);
    if let Some((dw, dh)) = opts.max_dimension.and_then(|max| pixels::fit_within(image.width, image.height, max)) {
        let size = (image.width as usize, image.height as usize);
        let small = pixels::downscale::<4>(&image.pixels, size, (dw as usize, dh as usize))?;
        image = ImageData::from_rgba(dw, dh, small)?;
    }
    Ok(Decoded {
        image,
        format: ImageFormat::Tiff,
        original_size,
        orientation: Orientation::Normal,
        profile: None,
        converted: false,
    })
}

fn decode_dds(bytes: &[u8], opts: &DecodeOptions) -> Result<Decoded> {
    let (w, h) = glint_dds::probe(bytes).map(|info| (info.width, info.height))?;
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(GlintError::unsupported(format!("{w}x{h} image is too large")));
    }
    let mut image = glint_dds::decode(bytes, opts.max_dimension)?.image;
    if let Some((dw, dh)) = opts.max_dimension.and_then(|max| pixels::fit_within(image.width, image.height, max)) {
        let size = (image.width as usize, image.height as usize);
        let small = pixels::downscale::<4>(&image.pixels, size, (dw as usize, dh as usize))?;
        image = ImageData::from_rgba(dw, dh, small)?;
    }
    Ok(Decoded {
        image,
        format: ImageFormat::Dds,
        original_size: (w, h),
        orientation: Orientation::Normal,
        profile: None,
        converted: false,
    })
}

fn decode_generic(bytes: &[u8], format: ImageFormat, opts: &DecodeOptions) -> Result<Decoded> {
    let mut decoder = open_decoder(Cursor::new(bytes), format)?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 {
        return Err(GlintError::decode("image has no pixels"));
    }
    if u64::from(w) * u64::from(h) > MAX_PIXELS || decoder.total_bytes() > MAX_ALLOC {
        return Err(GlintError::unsupported(format!("{w}x{h} image is too large")));
    }
    // Damaged metadata must not stop the picture from opening.
    let orientation =
        decoder.orientation().map_or(Orientation::Normal, |o| Orientation::from_exif(u32::from(o.to_exif())));

    let color = decoder.color_type();
    let profile = embedded_profile(&mut decoder, bytes, format, color);
    let size = (w as usize, h as usize);
    let target = opts.max_dimension.and_then(|max| pixels::fit_within(w, h, max));
    let raw_len = decoder.total_bytes() as usize;
    let in_place = color == ColorType::Rgb8 && target.is_none();
    let mut raw = pixels::zeroed(if in_place { size.0 * size.1 * 4 } else { raw_len })?;
    decoder.read_image(&mut raw[..raw_len]).map_err(image_error)?;

    let (out_w, out_h) = target.unwrap_or((w, h));
    let out_size = (out_w as usize, out_h as usize);
    let mut rgba = match (color, target) {
        (ColorType::Rgb8, None) => {
            pixels::expand_rgb_in_place(&mut raw, size.0);
            raw
        }
        (ColorType::Rgb8, Some(_)) => pixels::downscale::<3>(&raw, size, out_size)?,
        _ => {
            let rgba = into_rgba8(raw, size, color, format)?;
            match target {
                Some(_) => pixels::downscale::<4>(&rgba, size, out_size)?,
                None => rgba,
            }
        }
    };

    let (profile, converted) = Profile::apply(profile, &mut rgba, opts);
    let applied = if opts.apply_orientation { orientation } else { Orientation::Normal };
    let (out_w, out_h, rgba) = pixels::orient(rgba, out_w, out_h, applied)?;
    Ok(Decoded {
        image: ImageData::from_rgba(out_w, out_h, rgba)?,
        format,
        original_size: if applied.swaps_axes() { (h, w) } else { (w, h) },
        orientation,
        profile,
        converted,
    })
}

fn embedded_profile(
    decoder: &mut impl ImageDecoder,
    bytes: &[u8],
    format: ImageFormat,
    color: ColorType,
) -> Option<Profile<'static>> {
    // Float pixels are linear light and get their sRGB curve here, whatever curve the profile describes.
    if matches!(color, ColorType::Rgb32F | ColorType::Rgba32F) {
        return None;
    }
    if let Some(icc) = decoder.icc_profile().ok().flatten() {
        return Profile::embedded(icc);
    }
    match format {
        ImageFormat::Jpeg => decoder.exif_metadata().ok().flatten().and_then(|exif| Profile::from_exif(&exif)),
        // With limits set, the TIFF decoder refuses a profile that is big next to the pixels.
        ImageFormat::Tiff => {
            let mut unlimited = image::codecs::tiff::TiffDecoder::new(Cursor::new(bytes)).ok()?;
            unlimited.icc_profile().ok().flatten().and_then(Profile::embedded)
        }
        _ => None,
    }
}

fn into_rgba8(raw: Vec<u8>, (w, h): (usize, usize), color: ColorType, format: ImageFormat) -> Result<Vec<u8>> {
    use pixels::{linear_to_srgb8 as srgb, to_rgba};
    let hi = |a: u8, b: u8| ((u32::from(u16::from_ne_bytes([a, b])) * 255 + 32767) / 65535) as u8;
    let float = |p: &[u8], i: usize| f32::from_ne_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]);
    match color {
        ColorType::Rgba8 => Ok(raw),
        ColorType::L8 => to_rgba(&raw, w, h, |&[l]| [l, l, l, 255]),
        ColorType::La8 => to_rgba(&raw, w, h, |&[l, a]| [l, l, l, a]),
        ColorType::L16 => to_rgba(&raw, w, h, |p: &[u8; 2]| {
            let l = hi(p[0], p[1]);
            [l, l, l, 255]
        }),
        ColorType::La16 => to_rgba(&raw, w, h, |p: &[u8; 4]| {
            let l = hi(p[0], p[1]);
            [l, l, l, hi(p[2], p[3])]
        }),
        ColorType::Rgb16 => {
            to_rgba(&raw, w, h, |p: &[u8; 6]| [hi(p[0], p[1]), hi(p[2], p[3]), hi(p[4], p[5]), 255])
        }
        ColorType::Rgba16 => {
            to_rgba(&raw, w, h, |p: &[u8; 8]| [hi(p[0], p[1]), hi(p[2], p[3]), hi(p[4], p[5]), hi(p[6], p[7])])
        }
        ColorType::Rgb32F => {
            to_rgba(&raw, w, h, |p: &[u8; 12]| [srgb(float(p, 0)), srgb(float(p, 4)), srgb(float(p, 8)), 255])
        }
        ColorType::Rgba32F => {
            // OpenEXR stores colour premultiplied by alpha.
            let premultiplied = format == ImageFormat::OpenExr;
            to_rgba(&raw, w, h, |p: &[u8; 16]| {
                let a = float(p, 12);
                let k = if premultiplied && a > 0.0 && a < 1.0 { 1.0 / a } else { 1.0 };
                [srgb(float(p, 0) * k), srgb(float(p, 4) * k), srgb(float(p, 8) * k), (a * 255.0 + 0.5) as u8]
            })
        }
        other => Err(GlintError::unsupported(format!("{other:?} pixels"))),
    }
}

/// Walks JPEG segments up to the frame header, so a probe never reads the whole file.
fn jpeg_size<R: BufRead + Seek>(r: &mut R) -> Option<(u32, u32)> {
    r.seek(SeekFrom::Start(2)).ok()?;
    loop {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).ok()?;
        if b[0] != 0xff {
            return None;
        }
        while b[0] == 0xff {
            r.read_exact(&mut b).ok()?;
        }
        match b[0] {
            0x01 | 0xd0..=0xd7 => continue,
            0x00 | 0xd8..=0xda => return None,
            _ => {}
        }
        let mut len = [0u8; 2];
        r.read_exact(&mut len).ok()?;
        let len = u16::from_be_bytes(len).checked_sub(2)?;
        if matches!(b[0], 0xc0..=0xcf) && !matches!(b[0], 0xc4 | 0xc8 | 0xcc) {
            let mut sof = [0u8; 5];
            r.read_exact(&mut sof).ok()?;
            let h = u32::from(u16::from_be_bytes([sof[1], sof[2]]));
            let w = u32::from(u16::from_be_bytes([sof[3], sof[4]]));
            return (w > 0 && h > 0).then_some((w, h));
        }
        r.seek_relative(i64::from(len)).ok()?;
    }
}

#[cfg(test)]
mod tests;
