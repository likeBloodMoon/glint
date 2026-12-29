use crate::Metadata;

/// Tidy `(label, value)` rows in display order; absent fields are left out.
pub fn summary_rows(m: &Metadata) -> Vec<(String, String)> {
    let location = m.gps.map(|(lat, lon)| format_gps(lat, lon));
    let flash = m.flash.map(|fired| if fired { "Fired" } else { "Did not fire" }.to_owned());
    [
        ("Camera", camera(m)),
        ("Lens", m.lens.clone()),
        ("Taken", m.taken.clone()),
        ("Exposure", exposure(m)),
        ("Focal length", focal_length(m)),
        ("Flash", flash),
        ("Location", location),
        ("Altitude", m.altitude_m.map(|a| format!("{} m", trimmed(a, 0)))),
        ("Software", m.software.clone()),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label.to_owned(), value?)))
    .collect()
}

/// Degrees, minutes and seconds, e.g. `47°36'26.4"N 13°46'58.1"E`.
pub fn format_gps(lat: f64, lon: f64) -> String {
    format!("{} {}", dms(lat, 'N', 'S'), dms(lon, 'E', 'W'))
}

/// An openstreetmap.org link with a marker at the position.
pub fn maps_url(lat: f64, lon: f64) -> String {
    format!("https://www.openstreetmap.org/?mlat={lat:.6}&mlon={lon:.6}#map=15/{lat:.6}/{lon:.6}")
}

pub(crate) fn exposure_time(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let inverse = 1.0 / seconds;
    let is_unit_fraction = inverse > 1.5 && (inverse - inverse.round()).abs() < 1e-6;
    Some(if is_unit_fraction || seconds < 0.28 {
        format!("1/{:.0} s", inverse)
    } else {
        format!("{} s", trimmed(seconds as f32, 1))
    })
}

fn dms(degrees: f64, positive: char, negative: char) -> String {
    // Work in tenths of an arc-second so rounding carries into minutes and degrees.
    let tenths = (degrees.abs() * 36_000.0).round() as u64;
    let hemisphere = if degrees < 0.0 { negative } else { positive };
    let (d, m, s) = (tenths / 36_000, tenths / 600 % 60, tenths % 600);
    format!("{d}°{m}'{}.{}\"{hemisphere}", s / 10, s % 10)
}

fn trimmed(v: f32, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
    if s == "-0" { "0" } else { s }.to_owned()
}

fn camera(m: &Metadata) -> Option<String> {
    match (&m.camera_make, &m.camera_model) {
        (Some(make), Some(model)) => {
            // "NIKON CORPORATION" + "NIKON D750" reads best as just the model.
            let brand = |s: &str| s.split_whitespace().next().map(str::to_lowercase);
            Some(if brand(make) == brand(model) { model.clone() } else { format!("{make} {model}") })
        }
        (make, model) => model.clone().or_else(|| make.clone()),
    }
}

fn exposure(m: &Metadata) -> Option<String> {
    let parts: Vec<String> = [
        m.exposure_time.clone(),
        m.f_number.map(|f| format!("f/{}", trimmed(f, if f < 1.0 { 2 } else { 1 }))),
        m.iso.map(|iso| format!("ISO {iso}")),
        m.exposure_bias.filter(|b| b.abs() >= 0.05).map(|b| {
            format!("{}{} EV", if b > 0.0 { "+" } else { "" }, trimmed(b, 1))
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join("  "))
}

fn focal_length(m: &Metadata) -> Option<String> {
    match (m.focal_length_mm, m.focal_length_35mm) {
        (Some(f), Some(eq)) if (f - eq as f32).abs() >= 0.5 => Some(format!("{} mm ({eq} mm eq.)", trimmed(f, 1))),
        (Some(f), _) => Some(format!("{} mm", trimmed(f, 1))),
        (None, Some(eq)) => Some(format!("{eq} mm eq.")),
        (None, None) => None,
    }
}
