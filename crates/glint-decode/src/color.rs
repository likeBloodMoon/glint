//! Shows pictures from wide-gamut cameras, phones and editors in the colours they were made with.

use crate::DecodeOptions;
use glint_color::ProfileKind;
use std::borrow::Cow;

/// The profile an image asks for, when it is anything but sRGB.
pub(crate) struct Profile<'a> {
    icc: Cow<'a, [u8]>,
    kind: ProfileKind,
}

impl<'a> Profile<'a> {
    pub(crate) fn embedded(icc: Vec<u8>) -> Option<Self> {
        let kind = glint_color::classify(&icc);
        (kind != ProfileKind::Srgb).then_some(Self { icc: icc.into(), kind })
    }

    /// Cameras set to Adobe RGB often say so only in the EXIF data.
    pub(crate) fn from_exif(exif: &[u8]) -> Option<Self> {
        let icc = glint_color::adobe_rgb().into();
        is_adobe_rgb(exif).unwrap_or(false).then_some(Self { icc, kind: ProfileKind::OtherRgb })
    }

    /// Converts `rgba` to sRGB if possible and wanted. Returns the profile's name and whether it converted.
    pub(crate) fn apply(this: Option<Self>, rgba: &mut [u8], opts: &DecodeOptions) -> (Option<String>, bool) {
        let Some(Self { icc, kind }) = this else { return (None, false) };
        let usable = kind == ProfileKind::OtherRgb;
        let name = glint_color::profile_name(&icc).or_else(|| usable.then(|| "Unnamed profile".to_owned()));
        (name, usable && opts.color_manage && glint_color::to_srgb(rgba, &icc))
    }
}

/// Reads ColorSpace and the interoperability index from a TIFF-structured EXIF block.
fn is_adobe_rgb(exif: &[u8]) -> Option<bool> {
    const EXIF_IFD: u16 = 0x8769;
    const COLOR_SPACE: u16 = 0xa001;
    const INTEROP_IFD: u16 = 0xa005;
    const INTEROP_INDEX: u16 = 1;

    let little = match exif.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b = exif.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |at: usize| {
        let b = exif.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    };
    // Offset of a tag's value field.
    let find = |ifd: usize, tag: u16| {
        let entries = usize::from(u16_at(ifd)?);
        (0..entries).map(|i| ifd + 2 + i * 12).find(|&at| u16_at(at) == Some(tag)).map(|at| at + 8)
    };
    let ifd = u32_at(find(u32_at(4)?, EXIF_IFD)?)?;
    match u16_at(find(ifd, COLOR_SPACE)?)? {
        2 => Some(true),
        0xffff => {
            let index = find(u32_at(find(ifd, INTEROP_IFD)?)?, INTEROP_INDEX)?;
            Some(exif.get(index..index.checked_add(3)?)? == b"R03")
        }
        _ => Some(false),
    }
}
