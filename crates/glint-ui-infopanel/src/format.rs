use std::time::{SystemTime, UNIX_EPOCH};

/// Byte count in binary units: "97 bytes", "812 KB", "3.4 MB".
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1024 {
        return if bytes == 1 { "1 byte".to_owned() } else { format!("{bytes} bytes") };
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    // 1023.5 would round up to "1024 KB", so it moves to the next unit.
    while value >= 1023.5 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let one_decimal_below = if unit == 0 { 9.95 } else { 99.95 };
    let decimals = usize::from(value < one_decimal_below);
    format!("{value:.decimals$} {}", UNITS[unit])
}

/// "24.2 MP", or an empty string under 0.1 MP.
pub fn format_megapixels(w: u32, h: u32) -> String {
    let pixels = u64::from(w) * u64::from(h);
    if pixels < 100_000 {
        return String::new();
    }
    format!("{:.1} MP", pixels as f64 / 1e6)
}

/// "3:2", "16:9", otherwise a decimal such as "1.85:1" ("1:1.85" for portrait). Empty if a side is 0.
///
/// Sizes less than a pixel off a common ratio (1366x768) get that ratio.
pub fn aspect_ratio(w: u32, h: u32) -> String {
    const COMMON: [(u64, u64); 6] = [(3, 2), (4, 3), (16, 9), (16, 10), (5, 4), (2, 1)];
    if w == 0 || h == 0 {
        return String::new();
    }
    let (long, short) = (u64::from(w.max(h)), u64::from(w.min(h)));
    let oriented = |a: u64, b: u64| if w >= h { format!("{a}:{b}") } else { format!("{b}:{a}") };

    if let Some(&(a, b)) = COMMON.iter().find(|&&(a, b)| {
        let error = (long * b).abs_diff(short * a);
        error == 0 || (short >= 100 && error < a)
    }) {
        return oriented(a, b);
    }
    let divisor = gcd(long, short);
    let (a, b) = (long / divisor, short / divisor);
    if a <= 10 {
        return oriented(a, b);
    }
    let ratio = format!("{:.2}", long as f64 / short as f64);
    if w >= h {
        format!("{ratio}:1")
    } else {
        format!("1:{ratio}")
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// "2026-03-16 14:02", in UTC.
pub fn format_time(t: SystemTime) -> String {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::from(d.as_secs()),
        Err(e) => {
            let d = e.duration();
            -i128::from(d.as_secs()) - i128::from(d.subsec_nanos() > 0)
        }
    };
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let minutes = secs.rem_euclid(86_400) / 60;
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", minutes / 60, minutes % 60)
}

/// Days since 1970-01-01 to (year, month, day), after Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i128) -> (i128, i128, i128) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i128::from(month <= 2), month, day)
}

pub(crate) fn format_gps((lat, lon): (f64, f64)) -> String {
    let ns = if lat < 0.0 { 'S' } else { 'N' };
    let ew = if lon < 0.0 { 'W' } else { 'E' };
    format!("{:.5}° {ns}, {:.5}° {ew}", lat.abs(), lon.abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sizes() {
        for (bytes, want) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (97, "97 bytes"),
            (1023, "1023 bytes"),
            (1024, "1.0 KB"),
            (10 * 1024 - 1, "10 KB"),
            (812 * 1024, "812 KB"),
            (1024 * 1024 - 1, "1.0 MB"),
            (3_565_158, "3.4 MB"),
            (250 * 1024 * 1024, "250 MB"),
            (5 << 30, "5.0 GB"),
            (u64::MAX, "16.0 EB"),
        ] {
            assert_eq!(format_size(bytes), want, "{bytes}");
        }
    }

    #[test]
    fn megapixels() {
        for (w, h, want) in [
            (0, 0, ""),
            (1, 1, ""),
            (333, 300, ""),
            (400, 250, "0.1 MP"),
            (1920, 1080, "2.1 MP"),
            (4000, 3000, "12.0 MP"),
            (6000, 4000, "24.0 MP"),
            (u32::MAX, u32::MAX, "18446744065119.6 MP"),
        ] {
            assert_eq!(format_megapixels(w, h), want, "{w}x{h}");
        }
    }

    #[test]
    fn aspect_ratios() {
        for (w, h, want) in [
            (0, 10, ""),
            (10, 0, ""),
            (1, 1, "1:1"),
            (1920, 1080, "16:9"),
            (1080, 1920, "9:16"),
            (1920, 1200, "16:10"),
            (1366, 768, "16:9"),
            (4000, 3000, "4:3"),
            (6000, 4000, "3:2"),
            (3000, 1000, "3:1"),
            (1998, 1080, "1.85:1"),
            (1080, 1998, "1:1.85"),
            (1000, 999, "1.00:1"),
            (u32::MAX, u32::MAX, "1:1"),
        ] {
            assert_eq!(aspect_ratio(w, h), want, "{w}x{h}");
        }
    }

    #[test]
    fn times() {
        for (secs, want) in [
            (0, "1970-01-01 00:00"),
            (951_782_400, "2000-02-29 00:00"),
            (1_709_164_800, "2024-02-29 00:00"),
            (1_709_251_199, "2024-02-29 23:59"),
            (1_709_251_200, "2024-03-01 00:00"),
            (1_773_669_720, "2026-03-16 14:02"),
            (4_107_542_400, "2100-03-01 00:00"),
        ] {
            assert_eq!(format_time(UNIX_EPOCH + Duration::from_secs(secs)), want, "{secs}");
        }
    }

    #[test]
    fn times_before_the_epoch() {
        assert_eq!(format_time(UNIX_EPOCH - Duration::from_secs(1)), "1969-12-31 23:59");
        assert_eq!(format_time(UNIX_EPOCH - Duration::from_millis(1)), "1969-12-31 23:59");
        assert_eq!(format_time(UNIX_EPOCH - Duration::from_secs(86_400)), "1969-12-31 00:00");
    }

    #[test]
    fn coordinates() {
        assert_eq!(format_gps((47.61, 13.784)), "47.61000° N, 13.78400° E");
        assert_eq!(format_gps((-33.5, -70.25)), "33.50000° S, 70.25000° W");
    }
}
