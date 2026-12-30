//! Loading, sanitizing and saving `glint_core::Settings` as JSON.

mod autosave;
mod portable;
#[cfg(test)]
mod testutil;

pub use autosave::Autosave;

use glint_core::{GlintError, Result, Settings, WindowState, ZoomMode, APP_ID, APP_NAME, MAX_RECENT};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const MIN_WINDOW: [f32; 2] = [320.0, 240.0];
const MAX_WINDOW: f32 = 32767.0;

/// True when Glint keeps its data in `GlintData` next to the executable.
pub fn is_portable() -> bool {
    portable::portable_dir().is_some()
}

/// Root folder for all of Glint's data: the portable folder, or the per-user config folder.
pub fn data_dir() -> PathBuf {
    data_dir_from(portable::portable_dir(), |key| std::env::var_os(key))
}

/// Directory holding Glint's configuration; the same folder as `data_dir()`.
pub fn config_dir() -> PathBuf {
    data_dir()
}

fn data_dir_from(portable: Option<&Path>, var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    portable.map_or_else(|| config_dir_from(var), Path::to_path_buf)
}

fn config_dir_from(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let dir = |key| var(key).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty());
    if let Some(p) = dir("APPDATA") {
        p.join(APP_NAME)
    } else if let Some(p) = dir("XDG_CONFIG_HOME") {
        p.join(APP_ID)
    } else if let Some(p) = dir("HOME") {
        p.join(".config").join(APP_ID)
    } else {
        std::env::temp_dir().join(APP_ID)
    }
}

/// The settings file inside `config_dir()`.
pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Load the user's settings, falling back to defaults on any problem.
pub fn load() -> Settings {
    load_from(&settings_path())
}

/// Load settings from `path`. A corrupt file is renamed to `<name>.bad` and defaults are returned.
pub fn load_from(path: &Path) -> Settings {
    let Ok(bytes) = retry_while_locked(|| fs::read(path)) else {
        return Settings::default();
    };
    // Some Windows editors prepend a UTF-8 BOM, which serde_json rejects.
    let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    match serde_json::from_slice::<Settings>(json) {
        Ok(mut settings) => {
            sanitize(&mut settings);
            settings
        }
        Err(_) => {
            let _ = fs::rename(path, with_suffix(path, ".bad"));
            Settings::default()
        }
    }
}

/// Save the user's settings to `settings_path()`.
pub fn save(settings: &Settings) -> Result<()> {
    save_to(settings, &settings_path())
}

/// Atomically write sanitized `settings` to `path` as pretty JSON, creating parent directories.
pub fn save_to(settings: &Settings, path: &Path) -> Result<()> {
    // Non-finite floats become `null`, which would not load again, and serde refuses non-Unicode paths.
    let mut settings = settings.clone();
    settings.recent.retain(|p| p.to_str().is_some());
    sanitize(&mut settings);
    let json = serde_json::to_vec_pretty(&settings).map_err(|e| GlintError::other(e.to_string()))?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = with_suffix(path, &format!(".{}-{unique}.tmp", std::process::id()));
    let written = write_synced(&temp, &json).and_then(|()| retry_while_locked(|| fs::rename(&temp, path)));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    Ok(written?)
}

/// Virus scanners and indexers briefly lock fresh files on Windows; wait them out for up to 50 ms.
fn retry_while_locked<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..5 {
        match op() {
            Err(e) if is_locked(&e) => std::thread::sleep(Duration::from_millis(10)),
            done => return done,
        }
    }
    op()
}

fn is_locked(e: &std::io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    cfg!(any(windows, test)) && matches!(e.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION))
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or(OsStr::new("settings.json")).to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Force every field into its valid range, and dedupe and cap the recent list.
pub fn sanitize(settings: &mut Settings) {
    let s = settings;
    if !s.slideshow_interval_s.is_finite() {
        s.slideshow_interval_s = Settings::default().slideshow_interval_s;
    }
    s.slideshow_interval_s = s.slideshow_interval_s.clamp(0.5, 3600.0);
    s.jpeg_quality = s.jpeg_quality.clamp(1, 100);
    s.cache_mb = s.cache_mb.clamp(64, 16384);
    s.thumb_size = s.thumb_size.clamp(32, 256);
    if s.default_zoom == ZoomMode::Free {
        s.default_zoom = ZoomMode::Fit;
    }
    s.window = s.window.and_then(sane_window);
    s.first_frame = s.first_frame.filter(sane_layout);

    let mut seen = HashSet::with_capacity(s.recent.len());
    s.recent.retain(|p| seen.insert(p.clone()));
    s.recent.truncate(MAX_RECENT);
}

/// A window between 200 and 32767 pixels a side, with borders around the picture area that fit a screen.
fn sane_layout(f: &glint_core::FirstFrame) -> bool {
    let [left, top, right, bottom] = f.window.map(i64::from);
    let side = |length: i64| (200..=MAX_WINDOW as i64).contains(&length);
    side(right - left) && side(bottom - top) && f.insets.iter().chain([&f.filmstrip]).all(|inset| (0..=4096).contains(inset))
}

fn sane_window(w: WindowState) -> Option<WindowState> {
    [w.x, w.y, w.width, w.height].iter().all(|v| v.is_finite()).then(|| WindowState {
        x: w.x.clamp(-MAX_WINDOW, MAX_WINDOW),
        y: w.y.clamp(-MAX_WINDOW, MAX_WINDOW),
        width: w.width.clamp(MIN_WINDOW[0], MAX_WINDOW),
        height: w.height.clamp(MIN_WINDOW[1], MAX_WINDOW),
        maximized: w.maximized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use glint_core::{Background, SortKey, ThemeMode};

    fn window(x: f32, y: f32, width: f32, height: f32) -> WindowState {
        WindowState { x, y, width, height, maximized: true }
    }

    fn layout() -> glint_core::FirstFrame {
        glint_core::FirstFrame {
            window: [100, 80, 1500, 980],
            insets: [0, 44, 0, 0],
            filmstrip: 96,
            canvas_rgb: [18, 18, 20],
            panel_rgb: [30, 30, 34],
        }
    }

    #[test]
    fn the_remembered_layout_survives_a_save_and_a_load() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        let s = Settings { first_frame: Some(layout()), fast_first_frame: false, ..Settings::default() };
        save_to(&s, &path).unwrap();
        let back = load_from(&path);
        assert_eq!(back.first_frame, Some(layout()));
        assert!(!back.fast_first_frame);
    }

    #[test]
    fn settings_from_before_the_layout_was_remembered_still_load() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"jpeg_quality": 80}"#).unwrap();
        let back = load_from(&path);
        assert_eq!(back.jpeg_quality, 80);
        assert_eq!(back.first_frame, None);
        assert!(back.fast_first_frame);
    }

    #[test]
    fn a_remembered_layout_that_makes_no_sense_is_forgotten() {
        let broken = [
            glint_core::FirstFrame { window: [500, 80, 400, 980], ..layout() },
            glint_core::FirstFrame { window: [100, 80, 1500, 90], ..layout() },
            glint_core::FirstFrame { window: [100, 80, 900_000, 980], ..layout() },
            glint_core::FirstFrame { insets: [0, -3, 0, 96], ..layout() },
            glint_core::FirstFrame { insets: [0, 44, 0, 60_000], ..layout() },
            glint_core::FirstFrame { filmstrip: -1, ..layout() },
            glint_core::FirstFrame { filmstrip: 60_000, ..layout() },
        ];
        for layout in broken {
            let mut s = Settings { first_frame: Some(layout), ..Settings::default() };
            sanitize(&mut s);
            assert_eq!(s.first_frame, None, "{layout:?}");
        }
        let mut s = Settings { first_frame: Some(layout()), ..Settings::default() };
        sanitize(&mut s);
        assert_eq!(s.first_frame, Some(layout()));
    }

    #[test]
    fn config_dir_precedence() {
        let resolve = |vars: &[(&str, &str)]| {
            config_dir_from(|k| vars.iter().find(|(name, _)| *name == k).map(|(_, v)| OsString::from(v)))
        };
        let all = [("APPDATA", "roaming"), ("XDG_CONFIG_HOME", "xdg"), ("HOME", "home")];
        assert_eq!(resolve(&all), Path::new("roaming").join("Glint"));
        assert_eq!(resolve(&all[1..]), Path::new("xdg").join("glint"));
        assert_eq!(resolve(&all[2..]), Path::new("home").join(".config").join("glint"));
        assert_eq!(resolve(&[("APPDATA", ""), ("HOME", "home")]), Path::new("home").join(".config").join("glint"));
        assert_eq!(resolve(&[]), std::env::temp_dir().join("glint"));
        assert!(settings_path().ends_with("settings.json"));
    }

    #[test]
    fn portable_folder_replaces_the_per_user_one() {
        let var = |key: &str| (key == "APPDATA").then(|| OsString::from("roaming"));
        assert_eq!(data_dir_from(Some(Path::new("GlintData")), var), Path::new("GlintData"));
        assert_eq!(data_dir_from(None, var), Path::new("roaming").join("Glint"));
    }

    #[test]
    fn per_user_paths_unchanged_when_not_portable() {
        let expected = config_dir_from(|key| std::env::var_os(key));
        assert!(!is_portable());
        assert_eq!(data_dir(), expected);
        assert_eq!(config_dir(), expected);
        assert_eq!(settings_path(), expected.join("settings.json"));
    }

    #[test]
    fn round_trip_creates_parents_and_leaves_no_temp_file() {
        let dir = TempDir::new();
        let path = dir.path().join("a").join("b").join("settings.json");
        let mut s = Settings {
            theme: ThemeMode::Light,
            background: Background::Checker,
            sort: SortKey::Modified,
            slideshow_interval_s: 2.7,
            jpeg_quality: 80,
            window: Some(window(-1920.0, 10.5, 1280.0, 720.0)),
            recent: vec!["C:\\képek\\猫.png".into(), "b.jpg".into()],
            ..Settings::default()
        };
        s.keybindings.insert("next".into(), vec!["Right".into(), "Ctrl+N".into()]);
        save_to(&Settings::default(), &path).unwrap();
        save_to(&s, &path).unwrap();
        assert_eq!(load_from(&path), s);
        assert!(fs::read_to_string(&path).unwrap().contains("\n  \"theme\""));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn failed_save_cleans_up_and_reports() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        fs::create_dir_all(path.join("occupied")).unwrap();
        assert!(save_to(&Settings::default(), &path).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn locked_files_are_retried_a_few_times() {
        use std::io::{Error, ErrorKind};
        let attempts = |failures: u32, error: fn() -> Error| {
            let mut calls = 0;
            let result = retry_while_locked(|| {
                calls += 1;
                if calls <= failures { Err(error()) } else { Ok(()) }
            });
            (calls, result.is_ok())
        };
        assert_eq!(attempts(2, || Error::from_raw_os_error(32)), (3, true));
        assert_eq!(attempts(99, || Error::from_raw_os_error(32)), (6, false));
        assert_eq!(attempts(99, || ErrorKind::NotFound.into()), (1, false));
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = TempDir::new();
        assert_eq!(load_from(&dir.path().join("settings.json")), Settings::default());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn corrupt_file_is_backed_up() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        for junk in [&b"{ \"theme\": "[..], b"", b"\xff\xfe\x00", b"{\"theme\": 7}"] {
            fs::write(&path, junk).unwrap();
            assert_eq!(load_from(&path), Settings::default());
            assert!(!path.exists());
            assert_eq!(fs::read(dir.path().join("settings.json.bad")).unwrap(), junk);
        }
    }

    #[test]
    fn partial_json_with_unknown_fields_and_bom() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        fs::write(&path, "\u{feff}{\"show_info\": true, \"thumb_size\": 9999, \"from_the_future\": [1]}").unwrap();
        let expected = Settings { show_info: true, thumb_size: 256, ..Settings::default() };
        assert_eq!(load_from(&path), expected);
        assert!(path.exists());
    }

    #[test]
    fn sanitize_clamps_both_ends() {
        let mut low = Settings {
            slideshow_interval_s: -1.0,
            jpeg_quality: 0,
            cache_mb: 0,
            thumb_size: 0,
            default_zoom: ZoomMode::Free,
            window: Some(window(0.0, 0.0, 1.0, -5.0)),
            ..Settings::default()
        };
        sanitize(&mut low);
        assert_eq!((low.slideshow_interval_s, low.jpeg_quality, low.cache_mb, low.thumb_size), (0.5, 1, 64, 32));
        assert_eq!(low.default_zoom, ZoomMode::Fit);
        assert_eq!(low.window, Some(window(0.0, 0.0, 320.0, 240.0)));

        let mut high = Settings {
            slideshow_interval_s: 1e9,
            jpeg_quality: 255,
            cache_mb: u32::MAX,
            thumb_size: u32::MAX,
            ..Settings::default()
        };
        sanitize(&mut high);
        assert_eq!(
            (high.slideshow_interval_s, high.jpeg_quality, high.cache_mb, high.thumb_size),
            (3600.0, 100, 16384, 256)
        );
    }

    #[test]
    fn sanitize_leaves_defaults_alone() {
        let mut s = Settings::default();
        sanitize(&mut s);
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn non_finite_floats_reset_and_still_save() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let s = Settings {
                slideshow_interval_s: bad,
                window: Some(window(bad, 0.0, 800.0, 600.0)),
                show_info: true,
                ..Settings::default()
            };
            save_to(&s, &path).unwrap();
            assert_eq!(load_from(&path), Settings { show_info: true, ..Settings::default() });
        }
    }

    #[test]
    fn recents_deduped_first_wins_and_capped() {
        let mut s = Settings { recent: vec!["b".into(), "a".into(), "b".into()], ..Settings::default() };
        s.recent.extend((0..40).map(|i| PathBuf::from(format!("{i}.png"))));
        sanitize(&mut s);
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[..3], [PathBuf::from("b"), "a".into(), "0.png".into()]);
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_recent_does_not_block_saving() {
        use std::os::unix::ffi::OsStrExt;
        let dir = TempDir::new();
        let path = dir.path().join("settings.json");
        let bad = PathBuf::from(OsStr::from_bytes(b"\xff.png"));
        save_to(&Settings { recent: vec![bad, "ok.png".into()], ..Settings::default() }, &path).unwrap();
        assert_eq!(load_from(&path).recent, [PathBuf::from("ok.png")]);
    }
}
