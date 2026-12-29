use crate::names::is_media;
use glint_core::{GlintError, Result};
use serde_json::{Map, Value};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 4 << 20;
/// The year 2100. Later dates are nonsense.
const MAX_TIME: i64 = 4_102_444_800;

/// What Google's sidecar file says about one photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    /// When the photo was taken, or uploaded if that is all there is. `None` before 1970.
    pub taken: Option<SystemTime>,
    /// The original file name.
    pub title: Option<String>,
    pub description: Option<String>,
    pub people: Vec<String>,
    /// Latitude and longitude in degrees.
    pub location: Option<(f64, f64)>,
    pub favorite: bool,
    pub archived: bool,
    pub trashed: bool,
}

/// Parses one sidecar. Errors for files that are not a photo sidecar, such as an album's `metadata.json`.
pub fn read_details(sidecar: &Path) -> Result<Details> {
    let mut bytes = Vec::new();
    File::open(sidecar)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(not_a_sidecar());
    }
    parse(&bytes)
}

pub fn parse(bytes: &[u8]) -> Result<Details> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(fields)) if describes_photo(&fields) => Ok(details(&fields)),
        _ => Err(not_a_sidecar()),
    }
}

fn not_a_sidecar() -> GlintError {
    GlintError::invalid("This file does not describe a photo")
}

fn describes_photo(fields: &Map<String, Value>) -> bool {
    let has = |key| fields.contains_key(key);
    let title = || fields.get("title").and_then(Value::as_str);
    has("photoTakenTime")
        || (!has("albumData") && !has("access") && !has("date"))
            && title().is_some_and(|t| is_media(t) || has("creationTime") || has("imageViews") || has("url"))
}

fn details(fields: &Map<String, Value>) -> Details {
    let text = |key| fields.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned);
    let flag = |key| match fields.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        _ => false,
    };
    let seconds = |key| fields.get(key).and_then(|t| t.get("timestamp")).and_then(integer).filter(|&s| s != 0);
    let people = fields.get("people").and_then(Value::as_array).into_iter().flatten();
    Details {
        taken: seconds("photoTakenTime").or_else(|| seconds("creationTime")).and_then(time),
        title: text("title"),
        description: text("description"),
        people: people
            .filter_map(|p| p.get("name").unwrap_or(p).as_str())
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .collect(),
        location: ["geoData", "geoDataExif"].iter().find_map(|key| location(fields.get(*key)?)),
        favorite: flag("favorited"),
        archived: flag("archived"),
        trashed: flag("trashed"),
    }
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn time(seconds: i64) -> Option<SystemTime> {
    if !(1..MAX_TIME).contains(&seconds) {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds.unsigned_abs()))
}

fn location(geo: &Value) -> Option<(f64, f64)> {
    let (latitude, longitude) = (number(geo.get("latitude")?)?, number(geo.get("longitude")?)?);
    let valid = latitude.abs() <= 90.0 && longitude.abs() <= 180.0 && (latitude != 0.0 || longitude != 0.0);
    valid.then_some((latitude, longitude))
}
