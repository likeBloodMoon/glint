//! Native dialogs. Glint ships for Windows only; elsewhere these are inert so the app still builds for testing.

use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn message(text: &str) {
    rfd::MessageDialog::new().set_title("Glint").set_description(text).show();
}

#[cfg(not(windows))]
pub fn message(text: &str) {
    eprintln!("{text}");
}

#[cfg(windows)]
pub fn pick_image(dir: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .add_filter("Images", glint_core::SUPPORTED_EXTENSIONS)
        .add_filter("Comic and zip archives", &["cbz", "zip", "cb7", "7z"]);
    if let Some(dir) = dir {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_file()
}

#[cfg(not(windows))]
pub fn pick_image(_dir: Option<&Path>) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn save_image(dir: Option<&Path>, file_name: &str, filters: &[(&str, &[&str])]) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("Save as").set_file_name(file_name);
    for (name, extensions) in filters {
        dialog = dialog.add_filter(*name, extensions);
    }
    if let Some(dir) = dir {
        dialog = dialog.set_directory(dir);
    }
    dialog.save_file()
}

#[cfg(not(windows))]
pub fn save_image(_dir: Option<&Path>, _file_name: &str, _filters: &[(&str, &[&str])]) -> Option<PathBuf> {
    None
}

#[cfg(windows)]
pub fn pick_folder(dir: Option<&Path>, title: &str) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if let Some(dir) = dir {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

/// No native dialogs off Windows; `GLINT_TEST_FOLDER` stands in for the user's choice in test runs.
#[cfg(not(windows))]
pub fn pick_folder(_dir: Option<&Path>, _title: &str) -> Option<PathBuf> {
    std::env::var_os("GLINT_TEST_FOLDER").map(PathBuf::from)
}

/// Whether a saved window position still lands on a connected monitor (the title bar strip, so the window
/// can be grabbed). Saved coordinates are logical; scale by the system DPI, which is right for the common
/// single-scale setup and errs towards "off screen" (window opens at the default position) otherwise.
#[cfg(windows)]
pub fn on_screen(x: f32, y: f32, width: f32) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    if !(x.is_finite() && y.is_finite() && width.is_finite()) {
        return false;
    }
    // SAFETY: plain Win32 calls with no pointer arguments beyond the local RECT.
    let scale = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let rect = RECT {
        left: ((x + 60.0) * scale) as i32,
        top: (y * scale) as i32,
        right: ((x + width - 60.0) * scale) as i32,
        bottom: ((y + 30.0) * scale) as i32,
    };
    !unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null()
}

#[cfg(not(windows))]
pub fn on_screen(x: f32, y: f32, _width: f32) -> bool {
    x > -16.0 && y > -16.0
}

/// The long side of the main screen in pixels: sizes the first decode before there is a window.
#[cfg(windows)]
pub fn screen_long_side() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: GetSystemMetrics takes an index and returns a number.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    u32::try_from(w.max(h)).ok().filter(|&side| side > 0)
}

/// Off Windows the screen is not asked; `GLINT_TEST_SCREEN` stands in for it in tests.
#[cfg(not(windows))]
pub fn screen_long_side() -> Option<u32> {
    std::env::var("GLINT_TEST_SCREEN").ok()?.parse().ok().filter(|&side| side > 0)
}

/// Milliseconds since this process was created (not since `main` began: loading the exe counts too).
#[cfg(windows)]
pub fn since_launch_ms() -> f32 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user, mut now) = (zero, zero, zero, zero, zero);
    // SAFETY: plain out-parameters on the stack; the pseudo-handle from GetCurrentProcess needs no closing.
    let ok = unsafe {
        GetSystemTimePreciseAsFileTime(&mut now);
        GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user)
    };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    if ok == 0 || ticks(now) < ticks(created) {
        return since_main_ms();
    }
    // FILETIME counts 100 ns steps.
    (ticks(now) - ticks(created)) as f32 / 10_000.0
}

#[cfg(not(windows))]
pub fn since_launch_ms() -> f32 {
    since_main_ms()
}

static MAIN_STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Call first thing in `main`.
pub fn mark_main_started() {
    let _ = MAIN_STARTED.set(std::time::Instant::now());
}

fn since_main_ms() -> f32 {
    MAIN_STARTED.get().map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0)
}

/// Points on the way from the creation of the process to the picture, for the launch benchmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// `main` was entered: the exe and what it links to are loaded.
    Main,
    /// The first-frame window is on screen, still empty.
    FirstWindow,
    /// The picture was drawn into the first-frame window.
    FirstPhoto,
    /// The desktop has shown that drawing.
    FirstShown,
    /// The real window and its graphics exist; the app is being set up.
    Graphics,
    /// The app is set up and waits for its first frame.
    Ready,
    /// The first frame is being laid out.
    Frame1,
    /// The folder of the picture has been read (part of the first frame).
    Listed,
    /// The first frame was handed to the screen and the real window shown.
    Frame2,
}

pub const STAGES: [Stage; 9] = [
    Stage::Main,
    Stage::FirstWindow,
    Stage::FirstPhoto,
    Stage::FirstShown,
    Stage::Graphics,
    Stage::Ready,
    Stage::Frame1,
    Stage::Listed,
    Stage::Frame2,
];

static MARKS: [std::sync::atomic::AtomicU32; 9] = [const { std::sync::atomic::AtomicU32::new(0) }; 9];

/// Remember when `stage` was reached. Only the first time counts.
pub fn mark(stage: Stage) {
    use std::sync::atomic::Ordering::Relaxed;
    // Hundredths of a millisecond, plus one so that zero keeps meaning "not reached".
    let now = (since_launch_ms().max(0.0) * 100.0) as u32 + 1;
    let _ = MARKS[stage as usize].compare_exchange(0, now, Relaxed, Relaxed);
}

/// Milliseconds from the creation of the process to `stage`, if it was reached.
pub fn marked(stage: Stage) -> Option<f32> {
    match MARKS[stage as usize].load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        v => Some((v - 1) as f32 / 100.0),
    }
}

/// The real window's handle, for the few things the window library has no call for.
#[cfg(windows)]
pub fn window_of(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn window_of(_cc: &eframe::CreationContext<'_>) -> Option<isize> {
    None
}

/// Put the (still hidden) window exactly where `rect` says: left, top, right, bottom in screen pixels.
#[cfg(windows)]
pub fn place_window(window: isize, rect: [i32; 4]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    let [left, top, right, bottom] = rect;
    // SAFETY: a window handle of this process and plain numbers.
    unsafe {
        SetWindowPos(window as _, std::ptr::null_mut(), left, top, right - left, bottom - top, SWP_NOACTIVATE | SWP_NOZORDER);
    }
}

#[cfg(not(windows))]
pub fn place_window(_window: isize, _rect: [i32; 4]) {}

/// Whether the window fades and grows in when shown and out when closed, as windows normally do.
#[cfg(windows)]
pub fn animate_window(window: isize, animate: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
    let off = i32::from(!animate);
    // SAFETY: the attribute is one 32-bit flag, passed with its size.
    unsafe {
        DwmSetWindowAttribute(window as _, DWMWA_TRANSITIONS_FORCEDISABLED as u32, std::ptr::from_ref(&off).cast(), 4);
    }
}

#[cfg(not(windows))]
pub fn animate_window(_window: isize, _animate: bool) {}

/// The window's outer rectangle as it is when not maximized: left, top, right, bottom in screen pixels.
#[cfg(windows)]
pub fn restored_rect(window: isize) -> Option<[i32; 4]> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
    // SAFETY: WINDOWPLACEMENT is plain numbers; the call fills it in when given its size.
    let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    let ok = unsafe { GetWindowPlacement(window as _, &mut placement) };
    let r = placement.rcNormalPosition;
    (ok != 0).then_some([r.left, r.top, r.right, r.bottom])
}

#[cfg(not(windows))]
pub fn restored_rect(_window: isize) -> Option<[i32; 4]> {
    None
}
