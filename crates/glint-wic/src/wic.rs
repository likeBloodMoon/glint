use crate::WicImage;
use glint_core::{GlintError, ImageData, Orientation, Result};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Once;
use windows::core::{w, Error, Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, WINCODEC_ERR_COMPONENTNOTFOUND, WINCODEC_ERR_UNKNOWNIMAGEFORMAT};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::{VT_UI1, VT_UI2, VT_UI4};

const MAX_SIDE: u32 = 32_768;
const MAX_PIXELS: u64 = 1_000_000_000;
/// MF_E_TOPO_CODEC_NOT_FOUND: the container opened but its video codec (HEVC or AV1) is missing.
const VIDEO_CODEC_MISSING: HRESULT = HRESULT(0xC00D5212_u32 as i32);

pub fn decode_file(path: &Path, max_dimension: Option<u32>) -> Result<WicImage> {
    with_factory(|factory| decode(factory, &open_file(factory, path)?, max_dimension))
}

pub fn decode_bytes(bytes: &[u8], max_dimension: Option<u32>) -> Result<WicImage> {
    if bytes.is_empty() {
        return Err(GlintError::decode("the file is empty"));
    }
    if u32::try_from(bytes.len()).is_err() {
        return Err(GlintError::unsupported("files over 4 GB"));
    }
    with_factory(|factory| {
        // SAFETY: the stream borrows `bytes`, and every object reading from it is released before this returns.
        let decoder = unsafe {
            let stream = factory.CreateStream().map_err(|e| failed("could not read the file", e))?;
            stream.InitializeFromMemory(bytes).map_err(|e| failed("could not read the file", e))?;
            factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
        }
        .map_err(|e| failed("Windows could not open the image", e))?;
        decode(factory, &decoder, max_dimension)
    })
}

pub fn probe_file(path: &Path) -> Result<(u32, u32)> {
    with_factory(|factory| Ok(Frame::first(&open_file(factory, path)?)?.upright_size()))
}

pub fn extensions() -> Vec<String> {
    with_factory(|factory| Ok(list_extensions(factory).unwrap_or_default())).unwrap_or_default()
}

/// Balances a successful `CoInitializeEx` on this thread.
struct Com;

impl Com {
    /// `None` means the thread already belongs to a single-threaded apartment, which works too.
    fn init() -> Option<Self> {
        static KEEP_ALIVE: Once = Once::new();
        // Without this, codec DLLs unload whenever the last worker leaves COM and reload for the next image.
        KEEP_ALIVE.call_once(|| {
            let _ = unsafe { CoIncrementMTAUsage() };
        });
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok().then_some(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn with_factory<T>(run: impl FnOnce(&IWICImagingFactory) -> Result<T>) -> Result<T> {
    let _com = Com::init();
    let factory: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| failed("Windows imaging is not available", e))?;
    run(&factory)
}

fn failed(what: &str, error: Error) -> GlintError {
    let code = error.code();
    match code {
        WINCODEC_ERR_COMPONENTNOTFOUND | WINCODEC_ERR_UNKNOWNIMAGEFORMAT => {
            GlintError::unsupported("Windows has no codec installed for this file")
        }
        VIDEO_CODEC_MISSING => GlintError::unsupported(
            "Windows is missing the video codec for this file (HEVC or AV1 Video Extension in the Microsoft Store)",
        ),
        _ => match code.0 as u32 {
            // File or path not found, access denied, sharing violation.
            hr @ (0x8007_0002 | 0x8007_0003 | 0x8007_0005 | 0x8007_0020) => {
                GlintError::Io(std::io::Error::from_raw_os_error((hr & 0xFFFF) as i32))
            }
            hr => GlintError::decode(format!("{what} (0x{hr:08X})")),
        },
    }
}

fn open_file(factory: &IWICImagingFactory, path: &Path) -> Result<IWICBitmapDecoder> {
    // Past MAX_PATH only the \\?\ form that canonicalize returns can be opened.
    let long = (path.as_os_str().len() >= 248).then(|| path.canonicalize().ok()).flatten();
    let name: Vec<u16> = long.as_deref().unwrap_or(path).as_os_str().encode_wide().chain([0]).collect();
    unsafe { factory.CreateDecoderFromFilename(PCWSTR(name.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand) }
        .map_err(|e| failed("Windows could not open the image", e))
}

struct Frame {
    source: IWICBitmapFrameDecode,
    size: (u32, u32),
    orientation: Orientation,
}

impl Frame {
    fn first(decoder: &IWICBitmapDecoder) -> Result<Self> {
        let (mut w, mut h) = (0, 0);
        let source = unsafe {
            decoder.GetFrame(0).and_then(|frame| {
                frame.GetSize(&mut w, &mut h)?;
                Ok(frame)
            })
        }
        .map_err(|e| failed("Windows could not read the image", e))?;
        check_size(w, h)?;
        let container = unsafe { decoder.GetContainerFormat() }.unwrap_or_default();
        let orientation = pending_orientation(&container, (w, h), || read_orientation(&source));
        Ok(Self { source, size: (w, h), orientation })
    }

    fn upright_size(&self) -> (u32, u32) {
        let (w, h) = self.size;
        if self.orientation.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }
}

pub(crate) fn check_size(w: u32, h: u32) -> Result<()> {
    if w == 0 || h == 0 {
        return Err(GlintError::decode("the image has no pixels"));
    }
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(GlintError::unsupported(format!("{w}x{h} is too large")));
    }
    Ok(())
}

/// The turn still to be applied to the pixels a decoder returns.
pub(crate) fn pending_orientation(
    container: &GUID,
    (w, h): (u32, u32),
    tag: impl FnOnce() -> Orientation,
) -> Orientation {
    // HEIF and AVIF store rotation as an image property that belongs to decoding; their EXIF tag only repeats it.
    if *container == GUID_ContainerFormatHeif {
        return Orientation::Normal;
    }
    let tag = tag();
    let plain = [GUID_ContainerFormatJpeg, GUID_ContainerFormatTiff, GUID_ContainerFormatPng, GUID_ContainerFormatWmp];
    // Camera sensors are landscape, so a portrait frame from a raw codec has already been turned.
    if tag.swaps_axes() && h > w && !plain.contains(container) {
        return Orientation::Normal;
    }
    tag
}

fn read_orientation(frame: &IWICBitmapFrameDecode) -> Orientation {
    let Ok(reader) = (unsafe { frame.GetMetadataQueryReader() }) else {
        return Orientation::Normal;
    };
    [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}"), w!("System.Photo.Orientation")]
        .into_iter()
        .find_map(|name| read_uint(&reader, name))
        .map(Orientation::from_exif)
        .unwrap_or_default()
}

fn read_uint(reader: &IWICMetadataQueryReader, name: PCWSTR) -> Option<u32> {
    let mut value = PROPVARIANT::default();
    // SAFETY: `vt` says which union field is set; PROPVARIANT clears itself on drop.
    unsafe {
        reader.GetMetadataByName(name, &mut value).ok()?;
        let v = &value.Anonymous.Anonymous;
        match v.vt {
            VT_UI1 => Some(v.Anonymous.bVal.into()),
            VT_UI2 => Some(v.Anonymous.uiVal.into()),
            VT_UI4 => Some(v.Anonymous.ulVal),
            _ => None,
        }
    }
}

fn decode(factory: &IWICImagingFactory, decoder: &IWICBitmapDecoder, max_dimension: Option<u32>) -> Result<WicImage> {
    let frame = Frame::first(decoder)?;
    let (w, h) = fit(frame.size, max_dimension);
    let source = if (w, h) == frame.size {
        frame.source.cast()
    } else {
        scaled(factory, &frame.source, w, h)
    };
    let source = source
        .and_then(|s| convert(factory, &s, &GUID_WICPixelFormat32bppRGBA))
        .map_err(|e| failed("Windows could not convert the image", e))?;

    let stride = w * 4;
    let len = stride as usize * h as usize;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).map_err(|_| GlintError::other("not enough memory for this image"))?;
    pixels.resize(len, 0);
    unsafe { source.CopyPixels(std::ptr::null(), stride, &mut pixels) }
        .map_err(|e| failed("Windows could not decode the image", e))?;

    Ok(WicImage {
        image: glint_edit::apply_orientation(ImageData::from_rgba(w, h, pixels)?, frame.orientation),
        original_size: frame.upright_size(),
        codec: codec_name(decoder),
    })
}

/// Largest size with the same aspect whose longest side is at most `max`. Never enlarges.
pub(crate) fn fit((w, h): (u32, u32), max: Option<u32>) -> (u32, u32) {
    let long = w.max(h);
    let max = max.map_or(long, |m| m.max(1));
    if long <= max {
        return (w, h);
    }
    let scale = |v: u32| {
        let v = (u64::from(v) * u64::from(max) + u64::from(long) / 2) / u64::from(long);
        (v as u32).max(1)
    };
    (scale(w), scale(h))
}

type Source = windows::core::Result<IWICBitmapSource>;

fn scaled(factory: &IWICImagingFactory, frame: &IWICBitmapFrameDecode, w: u32, h: u32) -> Source {
    let mut source: IWICBitmapSource = frame.cast()?;
    // Averaging straight alpha would bleed the colour of transparent pixels into the edges. Opaque frames go to
    // the scaler untouched so that a decoder able to decode at reduced size can do so.
    if has_alpha(factory, &source) {
        source = convert(factory, &source, &GUID_WICPixelFormat32bppPBGRA)?;
    }
    unsafe {
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&source, w, h, WICBitmapInterpolationModeFant)?;
        scaler.cast()
    }
}

fn has_alpha(factory: &IWICImagingFactory, source: &IWICBitmapSource) -> bool {
    let supported = || unsafe {
        let info = factory.CreateComponentInfo(&source.GetPixelFormat()?)?;
        info.cast::<IWICPixelFormatInfo2>()?.SupportsTransparency()
    };
    // Indexed formats report no transparency even when their palette has it; premultiplying is always safe.
    supported().map_or(true, |yes| yes.as_bool()) || is_indexed(source)
}

fn is_indexed(source: &IWICBitmapSource) -> bool {
    let indexed = [
        GUID_WICPixelFormat1bppIndexed,
        GUID_WICPixelFormat2bppIndexed,
        GUID_WICPixelFormat4bppIndexed,
        GUID_WICPixelFormat8bppIndexed,
    ];
    unsafe { source.GetPixelFormat() }.is_ok_and(|format| indexed.contains(&format))
}

fn convert(factory: &IWICImagingFactory, source: &IWICBitmapSource, format: &GUID) -> Source {
    unsafe {
        if source.GetPixelFormat()? == *format {
            return Ok(source.clone());
        }
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(source, format, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        converter.cast()
    }
}

fn codec_name(decoder: &IWICBitmapDecoder) -> String {
    unsafe { decoder.GetDecoderInfo() }
        .and_then(|info| read_string(|buf, len| unsafe { info.GetFriendlyName(buf, len) }))
        .unwrap_or_else(|_| "Windows codec".into())
}

/// Calls a WIC string getter, growing the buffer once if the text does not fit.
fn read_string(
    mut get: impl FnMut(&mut [u16], *mut u32) -> windows::core::Result<()>,
) -> windows::core::Result<String> {
    let mut buf = vec![0; 512];
    let mut len = 0;
    if let Err(e) = get(&mut buf, &mut len) {
        if len as usize <= buf.len() {
            return Err(e);
        }
        buf.resize(len as usize, 0);
        get(&mut buf, &mut len)?;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..end]))
}

fn list_extensions(factory: &IWICImagingFactory) -> windows::core::Result<Vec<String>> {
    let decoders =
        unsafe { factory.CreateComponentEnumerator(WICDecoder.0 as u32, WICComponentEnumerateDefault.0 as u32) }?;
    let mut found = Vec::new();
    loop {
        let mut item = [None];
        if unsafe { decoders.Next(&mut item, None) }.is_err() {
            break;
        }
        let [Some(item)] = item else { break };
        let Ok(info) = item.cast::<IWICBitmapCodecInfo>() else { continue };
        if let Ok(list) = read_string(|buf, len| unsafe { info.GetFileExtensions(buf, len) }) {
            found.extend(parse_extensions(&list));
        }
    }
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

/// Windows separates extensions with commas, some codecs (and Wine) with semicolons.
pub(crate) fn parse_extensions(list: &str) -> impl Iterator<Item = String> + '_ {
    list.split([',', ';']).map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty())
}
