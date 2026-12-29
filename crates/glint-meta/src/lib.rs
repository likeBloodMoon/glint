//! EXIF metadata for the info panel.

mod container;
mod format;

pub use format::{format_gps, maps_url, summary_rows};

use exif::{DateTime, Exif, Field, In, Reader, Tag, Value};
use glint_core::{Orientation, Result};
use std::fs::File;
use std::io::Cursor;
use std::path::Path;

const MAX_LISTED_VALUES: usize = 64;
const MAX_LISTED_TAGS: usize = 2048;

/// EXIF fields shown in the info panel. `Default` means "no EXIF".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metadata {
    pub camera_make: Option<String>,
    /// Model without a repeated make.
    pub camera_model: Option<String>,
    pub lens: Option<String>,
    /// `2026-03-16 14:02:11`
    pub taken: Option<String>,
    /// `1/250 s` or `2.5 s`
    pub exposure_time: Option<String>,
    pub f_number: Option<f32>,
    pub iso: Option<u32>,
    pub focal_length_mm: Option<f32>,
    pub focal_length_35mm: Option<u32>,
    pub flash: Option<bool>,
    /// Exposure compensation in EV.
    pub exposure_bias: Option<f32>,
    /// `(lat, lon)` in decimal degrees, south and west negative.
    pub gps: Option<(f64, f64)>,
    /// Metres, negative below sea level.
    pub altitude_m: Option<f32>,
    pub orientation: Orientation,
    pub software: Option<String>,
    /// Every tag as `(tag name, display value)`.
    pub all: Vec<(String, String)>,
}

/// Reads EXIF from a JPEG, TIFF, PNG or WebP file; `Ok(Metadata::default())` when it has none.
pub fn read_metadata(path: &Path) -> Result<Metadata> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    Ok(container::extract_tiff(file, len)?.map(parse).unwrap_or_default())
}

/// Like [`read_metadata`] for an image already in memory.
pub fn read_metadata_bytes(bytes: &[u8]) -> Metadata {
    let tiff = container::extract_tiff(Cursor::new(bytes), bytes.len() as u64);
    tiff.ok().flatten().map(parse).unwrap_or_default()
}

fn parse(tiff: Vec<u8>) -> Metadata {
    let exif = Reader::new()
        .continue_on_error(true)
        .read_raw(tiff)
        .or_else(|e| e.distill_partial_result(|_| {}));
    exif.map(|e| from_exif(&e)).unwrap_or_default()
}

fn from_exif(exif: &Exif) -> Metadata {
    let camera_make = text(exif, Tag::Make);
    let camera_model = text(exif, Tag::Model).and_then(|m| strip_make(m, camera_make.as_deref()));
    let seconds = positive(exif, Tag::ExposureTime)
        .or_else(|| number(exif, Tag::ShutterSpeedValue).map(|v| (-v).exp2()));
    let f_number = positive(exif, Tag::FNumber)
        .or_else(|| number(exif, Tag::ApertureValue).map(|v| (v / 2.0).exp2()));

    Metadata {
        camera_make,
        camera_model,
        lens: text(exif, Tag::LensModel).filter(|s| s.chars().any(char::is_alphanumeric)),
        taken: [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime]
            .into_iter()
            .find_map(|tag| date(&text(exif, tag)?)),
        exposure_time: seconds.and_then(format::exposure_time),
        f_number: f_number.map(|v| v as f32).filter(|v| v.is_finite()),
        iso: iso(exif),
        focal_length_mm: positive(exif, Tag::FocalLength).map(|v| v as f32),
        focal_length_35mm: uint(exif, Tag::FocalLengthIn35mmFilm).filter(|&v| v > 0),
        flash: uint(exif, Tag::Flash).map(|v| v & 1 == 1),
        exposure_bias: number(exif, Tag::ExposureBiasValue).map(|v| v as f32),
        gps: gps(exif),
        altitude_m: altitude(exif),
        orientation: uint(exif, Tag::Orientation).map(Orientation::from_exif).unwrap_or_default(),
        software: text(exif, Tag::Software),
        all: exif.fields().take(MAX_LISTED_TAGS).filter_map(|f| raw_row(exif, f)).collect(),
    }
}

fn value(exif: &Exif, tag: Tag) -> Option<&Value> {
    exif.get_field(tag, In::PRIMARY).map(|f| &f.value)
}

fn clean(bytes: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!s.is_empty()).then(|| s.to_owned())
}

fn text(exif: &Exif, tag: Tag) -> Option<String> {
    match value(exif, tag)? {
        Value::Ascii(parts) => parts.iter().find_map(|p| clean(p)),
        Value::Byte(b) | Value::Undefined(b, _) => clean(b),
        _ => None,
    }
}

fn uint(exif: &Exif, tag: Tag) -> Option<u32> {
    value(exif, tag)?.get_uint(0)
}

fn number_at(value: &Value, i: usize) -> Option<f64> {
    let n = match value {
        Value::Rational(v) => v.get(i)?.to_f64(),
        Value::SRational(v) => v.get(i)?.to_f64(),
        Value::Float(v) => f64::from(*v.get(i)?),
        Value::Double(v) => *v.get(i)?,
        Value::SShort(v) => f64::from(*v.get(i)?),
        Value::SLong(v) => f64::from(*v.get(i)?),
        other => f64::from(other.get_uint(i)?),
    };
    (n as f32).is_finite().then_some(n)
}

fn number(exif: &Exif, tag: Tag) -> Option<f64> {
    number_at(value(exif, tag)?, 0)
}

fn positive(exif: &Exif, tag: Tag) -> Option<f64> {
    number(exif, tag).filter(|&v| v > 0.0)
}

fn strip_make(model: String, make: Option<&str>) -> Option<String> {
    let Some(make) = make else { return Some(model) };
    let mut rest = model.as_str();
    while let (Some(head), Some(tail)) = (rest.get(..make.len()), rest.get(make.len()..)) {
        if !head.eq_ignore_ascii_case(make) || !(tail.is_empty() || tail.starts_with(char::is_whitespace)) {
            break;
        }
        rest = tail.trim_start();
    }
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn date(raw: &str) -> Option<String> {
    let d = DateTime::from_ascii(raw.as_bytes()).ok()?;
    let plausible = d.year > 0 && (1..=12).contains(&d.month) && (1..=31).contains(&d.day);
    plausible.then(|| {
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second)
    })
}

/// The 16-bit ISO tag saturates at 65535; the real value is then in one of the 32-bit tags.
fn iso(exif: &Exif) -> Option<u32> {
    let wide = || {
        [Tag::RecommendedExposureIndex, Tag::StandardOutputSensitivity, Tag::ISOSpeed]
            .into_iter()
            .find_map(|tag| uint(exif, tag).filter(|&v| v > 0))
    };
    match uint(exif, Tag::PhotographicSensitivity) {
        None | Some(0) => wide(),
        Some(65535) => wide().or(Some(65535)),
        iso => iso,
    }
}

fn gps(exif: &Exif) -> Option<(f64, f64)> {
    let lat = coordinate(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, "N", "S", 90.0)?;
    let lon = coordinate(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, "E", "W", 180.0)?;
    // Cameras without a fix write zeros.
    (lat != 0.0 || lon != 0.0).then_some((lat, lon))
}

fn coordinate(exif: &Exif, tag: Tag, ref_tag: Tag, pos: &str, neg: &str, max: f64) -> Option<f64> {
    let dms = value(exif, tag)?;
    let part = |i| number_at(dms, i).unwrap_or(0.0);
    let degrees = number_at(dms, 0)? + part(1) / 60.0 + part(2) / 3600.0;
    let hemisphere = text(exif, ref_tag)?;
    let sign = if hemisphere.eq_ignore_ascii_case(pos) {
        1.0
    } else if hemisphere.eq_ignore_ascii_case(neg) {
        -1.0
    } else {
        return None;
    };
    (0.0..=max).contains(&degrees).then_some(sign * degrees)
}

fn altitude(exif: &Exif) -> Option<f32> {
    let metres = number(exif, Tag::GPSAltitude)? as f32;
    // 1 and 3 are "below" the sea-level and ellipsoid references.
    let below = matches!(uint(exif, Tag::GPSAltitudeRef), Some(1 | 3));
    Some(if below { -metres } else { metres })
}

fn raw_row(exif: &Exif, field: &Field) -> Option<(String, String)> {
    let shown = match &field.value {
        Value::Ascii(parts) => {
            let parts: Vec<String> = parts.iter().filter_map(|p| clean(p)).collect();
            parts.join(", ")
        }
        Value::Undefined(b, _) if field.tag == Tag::UserComment => user_comment(b)?,
        Value::Unknown(..) => return None,
        v => match value_count(v) {
            0 => return None,
            n if n > MAX_LISTED_VALUES => match v {
                Value::Byte(_) | Value::Undefined(..) => format!("({n} bytes)"),
                _ => format!("({n} values)"),
            },
            _ => field.display_value().with_unit(exif).to_string(),
        },
    };
    if shown.is_empty() {
        return None;
    }
    let name = match field.tag.description() {
        Some(_) => field.tag.to_string(),
        None => format!("Tag 0x{:04X}", field.tag.number()),
    };
    let name = if field.ifd_num == In::PRIMARY { name } else { format!("IFD{} {name}", field.ifd_num.index()) };
    Some((name, shown))
}

fn user_comment(bytes: &[u8]) -> Option<String> {
    let (code, body) = bytes.split_at_checked(8)?;
    match code {
        b"ASCII\0\0\0" | b"\0\0\0\0\0\0\0\0" => clean(body),
        _ => (!body.is_empty()).then(|| format!("({} bytes)", body.len())),
    }
}

fn value_count(value: &Value) -> usize {
    match value {
        Value::Byte(v) | Value::Undefined(v, _) => v.len(),
        Value::Ascii(v) => v.len(),
        Value::Short(v) => v.len(),
        Value::Long(v) => v.len(),
        Value::Rational(v) => v.len(),
        Value::SByte(v) => v.len(),
        Value::SShort(v) => v.len(),
        Value::SLong(v) => v.len(),
        Value::SRational(v) => v.len(),
        Value::Float(v) => v.len(),
        Value::Double(v) => v.len(),
        Value::Unknown(..) => 0,
    }
}

#[cfg(test)]
mod tests;
