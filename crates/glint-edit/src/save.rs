use crate::metadata::{clean_exif_for, read_metadata_for_save, CarriedMetadata, MAX_JPEG_EXIF};
use crate::threads_for;
use glint_core::{GlintError, ImageData, Result};
use image::codecs::bmp::BmpEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::qoi::QoiEncoder;
use image::codecs::tiff::TiffEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageResult};
use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::Path;

/// Output format for [`encode`] and [`save`]. WebP is lossless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    Png,
    Jpeg { quality: u8 },
    WebP,
    Bmp,
    Tiff,
    Qoi,
}

impl SaveFormat {
    /// Format implied by the file extension, `None` if Glint cannot write it.
    pub fn from_path(path: &Path, jpeg_quality: u8) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" | "jpe" | "jfif" => Some(Self::Jpeg { quality: jpeg_quality.clamp(1, 100) }),
            "webp" => Some(Self::WebP),
            "bmp" | "dib" => Some(Self::Bmp),
            "tif" | "tiff" => Some(Self::Tiff),
            "qoi" => Some(Self::Qoi),
            _ => None,
        }
    }

    /// Preferred extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg { .. } => "jpg",
            Self::WebP => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tif",
            Self::Qoi => "qoi",
        }
    }

    /// `(display name, extensions)` pairs for save dialog filters.
    pub fn all() -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("PNG", &["png"]),
            ("JPEG", &["jpg", "jpeg", "jpe", "jfif"]),
            ("WebP (lossless)", &["webp"]),
            ("BMP", &["bmp", "dib"]),
            ("TIFF", &["tif", "tiff"]),
            ("QOI", &["qoi"]),
        ]
    }
}

/// Encode to an in-memory file. JPEG and BMP are composited onto white.
pub fn encode(img: &ImageData, format: SaveFormat) -> Result<Vec<u8>> {
    encode_with(img, format, CarriedMetadata::default())
}

/// [`encode`] with metadata embedded where the format can hold it. `meta.exif` must fit a JPEG segment for JPEG.
pub(crate) fn encode_with(img: &ImageData, format: SaveFormat, meta: CarriedMetadata) -> Result<Vec<u8>> {
    if img.is_empty() {
        return Err(GlintError::invalid("cannot save an empty image"));
    }
    if img.pixels.len() != img.width as usize * img.height as usize * 4 {
        return Err(GlintError::invalid("pixel buffer does not match the image size"));
    }
    let opaque_only = matches!(format, SaveFormat::Jpeg { .. } | SaveFormat::Bmp);
    let (data, color) = if opaque_only || !img.has_alpha() {
        (Cow::Owned(flatten_onto_white(img)), ExtendedColorType::Rgb8)
    } else {
        (Cow::Borrowed(img.pixels.as_slice()), ExtendedColorType::Rgba8)
    };

    let (w, h) = img.size();
    let mut out = Cursor::new(Vec::new());
    let out_ref = &mut out;
    match format {
        SaveFormat::Png => {
            let png = PngEncoder::new_with_quality(out_ref, CompressionType::Fast, FilterType::Adaptive);
            write(png, &data, w, h, color, meta)
        }
        SaveFormat::Jpeg { quality } => {
            write(JpegEncoder::new_with_quality(out_ref, quality.clamp(1, 100)), &data, w, h, color, meta)
        }
        SaveFormat::WebP => write(WebPEncoder::new_lossless(out_ref), &data, w, h, color, meta),
        SaveFormat::Bmp => write(BmpEncoder::new(out_ref), &data, w, h, color, meta),
        SaveFormat::Tiff => write(TiffEncoder::new(out_ref), &data, w, h, color, meta),
        SaveFormat::Qoi => write(QoiEncoder::new(out_ref), &data, w, h, color, meta),
    }
    .map_err(|e| GlintError::other(format!("could not encode image: {e}")))?;
    Ok(out.into_inner())
}

/// Encoders that cannot hold a kind of metadata report it as unsupported, and it is left out.
fn write(
    mut encoder: impl ImageEncoder,
    data: &[u8],
    width: u32,
    height: u32,
    color: ExtendedColorType,
    meta: CarriedMetadata,
) -> ImageResult<()> {
    if let Some(exif) = meta.exif {
        let _ = encoder.set_exif_metadata(exif);
    }
    if let Some(icc) = meta.icc {
        let _ = encoder.set_icc_profile(icc);
    }
    encoder.write_image(data, width, height, color)
}

/// Encode and atomically replace `path`: a failed save leaves any existing file as it was.
pub fn save(img: &ImageData, path: &Path, format: SaveFormat) -> Result<()> {
    save_with_metadata(img, path, format, None)
}

/// Like [`save`], but carries the EXIF block and ICC profile of `source` over where the format can hold them.
/// `source` may be `path` itself. JPEG, PNG and WebP take both, TIFF only the profile, BMP and QOI neither.
pub fn save_with_metadata(img: &ImageData, path: &Path, format: SaveFormat, source: Option<&Path>) -> Result<()> {
    save_with_options(img, path, format, source, true)
}

/// Like [`save_with_metadata`], with control over the colour profile: `keep_profile: false` writes no ICC
/// profile and makes the EXIF colour space sRGB, for pixels that were converted to sRGB.
pub fn save_with_options(
    img: &ImageData,
    path: &Path,
    format: SaveFormat,
    source: Option<&Path>,
    keep_profile: bool,
) -> Result<()> {
    let mut meta = match source {
        Some(source) if !matches!(format, SaveFormat::Bmp | SaveFormat::Qoi) => read_metadata_for_save(source),
        _ => CarriedMetadata::default(),
    };
    if !keep_profile {
        meta.icc = None;
    }
    let max_exif = if matches!(format, SaveFormat::Jpeg { .. }) { MAX_JPEG_EXIF } else { usize::MAX };
    meta.exif = meta.exif.and_then(|e| clean_exif_for(e, Some(img.size()), !keep_profile)).filter(|e| e.len() <= max_exif);
    write_atomic(path, &encode_with(img, format, meta)?)
}

/// Write a temporary file next to `path`, flush it to disk and rename it over `path`.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().ok_or_else(|| GlintError::invalid("save path has no file name"))?;
    let mut tmp_name = name.to_os_string();
    // Unique per write, so two saves of one file can never share a temporary file.
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    tmp_name.push(format!(".tmp-{}-{n}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);

    let written = write_synced(&tmp, bytes).and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(written?)
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn flatten_onto_white(img: &ImageData) -> Vec<u8> {
    let pixels = img.pixels.as_chunks::<4>().0;
    let mut rgb = vec![0; pixels.len() * 3];
    let band = pixels.len().div_ceil(threads_for(pixels.len())).max(1);
    if band >= pixels.len() {
        flatten_band(pixels, &mut rgb);
        return rgb;
    }
    std::thread::scope(|s| {
        for (src, dst) in pixels.chunks(band).zip(rgb.chunks_mut(band * 3)) {
            s.spawn(move || flatten_band(src, dst));
        }
    });
    rgb
}

fn flatten_band(src: &[[u8; 4]], dst: &mut [u8]) {
    for (&[r, g, b, a], out) in src.iter().zip(dst.as_chunks_mut::<3>().0) {
        *out = if a == 255 {
            [r, g, b]
        } else {
            let a = a as u32;
            [r, g, b].map(|c| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8)
        };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    const LOSSLESS_ALPHA: [SaveFormat; 4] = [SaveFormat::Png, SaveFormat::WebP, SaveFormat::Tiff, SaveFormat::Qoi];

    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("glint-edit-{tag}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        pub fn names(&self) -> Vec<String> {
            fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn gradient(alpha: impl Fn(u32) -> u8) -> ImageData {
        let mut img = ImageData::new(17, 9);
        for y in 0..9 {
            for x in 0..17 {
                img.set_pixel(x, y, [(x * 15) as u8, (y * 28) as u8, (x * y) as u8, alpha(x)]);
            }
        }
        img
    }

    pub(crate) fn decode(bytes: &[u8]) -> ImageData {
        let img = image::load_from_memory(bytes).unwrap().into_rgba8();
        ImageData::from_rgba(img.width(), img.height(), img.into_raw()).unwrap()
    }

    #[test]
    fn lossless_round_trips() {
        let (translucent, opaque) = (gradient(|x| (x * 15) as u8), gradient(|_| 255));
        for format in LOSSLESS_ALPHA {
            assert_eq!(decode(&encode(&translucent, format).unwrap()), translucent, "{format:?}");
            assert_eq!(decode(&encode(&opaque, format).unwrap()), opaque, "{format:?}");
        }
        assert_eq!(decode(&encode(&opaque, SaveFormat::Bmp).unwrap()), opaque);
    }

    #[test]
    fn jpeg_and_bmp_flatten_onto_white() {
        for format in [SaveFormat::Jpeg { quality: 100 }, SaveFormat::Bmp] {
            let clear = decode(&encode(&ImageData::new(16, 16), format).unwrap());
            assert!(clear.pixel(8, 8).iter().all(|&c| c >= 253), "{format:?}");
            let half = decode(&encode(&ImageData::filled(16, 16, [0, 0, 0, 128]), format).unwrap());
            assert!(half.pixel(8, 8)[..3].iter().all(|&c| c.abs_diff(127) <= 2), "{format:?}");
        }
    }

    #[test]
    fn threaded_flatten_matches_serial() {
        let pixels = (0..4_100_003u32).flat_map(|i| i.wrapping_mul(0x9E37_79B1).to_le_bytes()).collect();
        let img = ImageData::from_rgba(4_100_003, 1, pixels).unwrap();
        let mut serial = vec![0; 4_100_003 * 3];
        flatten_band(img.pixels.as_chunks::<4>().0, &mut serial);
        assert!(flatten_onto_white(&img) == serial);
    }

    #[test]
    fn jpeg_quality_is_clamped() {
        let img = gradient(|_| 255);
        let at = |quality| encode(&img, SaveFormat::Jpeg { quality }).unwrap();
        assert_eq!(at(0), at(1));
        assert_eq!(at(255), at(100));
        assert_eq!(SaveFormat::from_path(Path::new("a.jpg"), 0), Some(SaveFormat::Jpeg { quality: 1 }));
    }

    #[test]
    fn bad_input_is_an_error() {
        let short = ImageData { width: 4, height: 4, pixels: vec![0; 7] };
        assert!(encode(&short, SaveFormat::Png).is_err());
        assert!(encode(&ImageData::new(0, 4), SaveFormat::Png).is_err());
        assert!(encode(&ImageData::new(65536, 1), SaveFormat::Jpeg { quality: 90 }).is_err());
        assert!(encode(&ImageData::new(16385, 1), SaveFormat::WebP).is_err());
    }

    #[test]
    fn formats_and_extensions_agree() {
        for (_, extensions) in SaveFormat::all() {
            let format = SaveFormat::from_path(Path::new("x").with_extension(extensions[0]).as_path(), 90).unwrap();
            assert_eq!(format.extension(), extensions[0]);
            for ext in *extensions {
                let path = PathBuf::from(format!("photo.{}", ext.to_uppercase()));
                assert_eq!(SaveFormat::from_path(&path, 90), Some(format));
            }
        }
        assert_eq!(SaveFormat::from_path(Path::new("a.gif"), 90), None);
        assert_eq!(SaveFormat::from_path(Path::new("png"), 90), None);
    }

    #[test]
    fn save_replaces_target_and_leaves_no_temp_file() {
        let dir = TempDir::new("replace");
        let path = dir.0.join("bild ö.png");
        fs::write(&path, b"old").unwrap();
        let img = gradient(|_| 200);
        save(&img, &path, SaveFormat::Png).unwrap();
        assert_eq!(decode(&fs::read(&path).unwrap()), img);
        assert_eq!(dir.names(), ["bild ö.png"]);
    }

    #[test]
    fn failed_save_cleans_up() {
        let dir = TempDir::new("fail");
        let target = dir.0.join("taken.png");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("keep"), b"x").unwrap();
        assert!(save(&gradient(|_| 255), &target, SaveFormat::Png).is_err());
        assert_eq!(dir.names(), ["taken.png"]);
        assert!(target.join("keep").exists());
        assert!(save(&gradient(|_| 255), &dir.0.join("no/such/dir.png"), SaveFormat::Png).is_err());
    }
}
