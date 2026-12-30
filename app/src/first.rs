//! The first frame. Starting the user interface takes a few hundred milliseconds, most of it spent waiting for
//! the graphics driver; decoding the picture takes a fraction of that. So the picture is first drawn in a plain
//! window that stands exactly where the real one is about to appear and looks like it, and the real window
//! takes its place once it has drawn the same picture itself.

use glint_core::{FirstFrame, View, ZoomMode};

/// A picture ready to be drawn into the window: where it goes and its pixels (blue, green, red, unused).
#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    /// Left, top, width and height inside the window, in pixels.
    pub rect: [i32; 4],
    pub bgra: Vec<u8>,
}

/// Smallest picture area worth drawing into.
const MIN_AREA: i32 = 32;

/// The picture area inside a window whose inside is `client` pixels: left, top, width, height.
pub fn canvas_in(client: [i32; 2], insets: [i32; 4]) -> Option<[i32; 4]> {
    let [left, top, right, bottom] = insets;
    let (w, h) = (client[0] - left - right, client[1] - top - bottom);
    (left >= 0 && top >= 0 && right >= 0 && bottom >= 0 && w >= MIN_AREA && h >= MIN_AREA).then_some([left, top, w, h])
}

/// Where a picture of `original` pixels lands in the window when it is first shown.
pub fn picture_rect(mode: ZoomMode, original: [u32; 2], canvas: [i32; 4]) -> [i32; 4] {
    let (img, vp) = ([original[0] as f32, original[1] as f32], [canvas[2] as f32, canvas[3] as f32]);
    let [x, y, w, h] = View::new(mode, img, vp).image_rect(img, vp);
    [canvas[0] + x.round() as i32, canvas[1] + y.round() as i32, (w.round() as i32).max(1), (h.round() as i32).max(1)]
}

/// What surrounds the picture area, in pixels: left, top, right, bottom.
pub fn insets_px(screen: egui::Rect, canvas: egui::Rect, pixels_per_point: f32) -> [i32; 4] {
    let px = |points: f32| (points * pixels_per_point).round() as i32;
    [
        px(canvas.left() - screen.left()),
        px(canvas.top() - screen.top()),
        px(screen.right() - canvas.right()),
        px(screen.bottom() - canvas.bottom()),
    ]
}

/// The layout with the filmstrip's room added below the picture area, when this launch will show one.
pub fn with_filmstrip(mut layout: FirstFrame, shown: bool) -> FirstFrame {
    if shown {
        layout.insets[3] += layout.filmstrip;
    }
    layout
}

/// Whether the folder of `picture` holds another picture: that is when the filmstrip is shown.
pub fn has_company(picture: &std::path::Path) -> bool {
    let (Some(dir), Some(name)) = (picture.parent(), picture.file_name()) else { return false };
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|entry| {
        entry.file_name() != name
            && glint_core::is_supported_path(std::path::Path::new(&entry.file_name()))
            && entry.file_type().is_ok_and(|kind| !kind.is_dir())
    })
}

/// Weights are fractions of this.
const ONE: u32 = 1 << 14;

/// For every pixel of the smaller side, which pixels of the larger side it covers and how much of each.
struct Taps {
    /// First source pixel and number of weights for each destination pixel.
    spans: Vec<(usize, usize)>,
    weights: Vec<u32>,
}

fn taps(src: usize, dst: usize) -> Taps {
    let step = src as f64 / dst as f64;
    let mut spans = Vec::with_capacity(dst);
    let mut weights = Vec::with_capacity(dst * (step.ceil() as usize + 1));
    for i in 0..dst {
        let (from, to) = (i as f64 * step, (i + 1) as f64 * step);
        let first = (from.floor() as usize).min(src - 1);
        let last = ((to.ceil() as usize).max(first + 1) - 1).min(src - 1);
        let start = weights.len();
        let mut total = 0u32;
        for j in first..=last {
            // How much of source pixel j lies inside from..to; a destination pixel smaller than a source
            // pixel takes all of the one it starts in.
            let overlap = ((j + 1) as f64).min(to) - (j as f64).max(from);
            let weight = if last == first { ONE } else { (overlap.max(0.0) / (to - from) * f64::from(ONE)).round() as u32 };
            weights.push(weight);
            total += weight;
        }
        // Rounding must not make a plain colour lighter or darker: the weights add up to exactly one.
        let widest = (start..weights.len()).max_by_key(|&k| weights[k]).unwrap_or(start);
        weights[widest] = weights[widest] + ONE - total;
        spans.push((first, last - first + 1));
    }
    Taps { spans, weights }
}

/// `rgba` (`src` pixels wide and high) resized to `dst`, as the blue-green-red rows Windows draws.
pub fn scale_bgra(rgba: &[u8], src: [usize; 2], dst: [usize; 2]) -> Vec<u8> {
    let ([sw, sh], [dw, dh]) = (src, dst);
    let mut out = vec![255u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || rgba.len() < sw * sh * 4 {
        return out;
    }
    if src == dst {
        for (o, i) in out.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
            (o[0], o[1], o[2]) = (i[2], i[1], i[0]);
        }
        return out;
    }
    // Across first, into rows of red, green and blue that are as wide as the result and as high as the source.
    let across = taps(sw, dw);
    let mut rows = vec![0u8; dw * sh * 3];
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let band = sh.div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        for (n, part) in rows.chunks_mut(band * dw * 3).enumerate() {
            let across = &across;
            scope.spawn(move || {
                for (r, row) in part.chunks_exact_mut(dw * 3).enumerate() {
                    let line = &rgba[(n * band + r) * sw * 4..][..sw * 4];
                    let mut at = 0;
                    for (x, &(first, count)) in across.spans.iter().enumerate() {
                        let mut sum = [ONE / 2; 3];
                        for (k, weight) in across.weights[at..at + count].iter().enumerate() {
                            let px = &line[(first + k) * 4..][..3];
                            sum[0] += u32::from(px[0]) * weight;
                            sum[1] += u32::from(px[1]) * weight;
                            sum[2] += u32::from(px[2]) * weight;
                        }
                        at += count;
                        row[x * 3] = (sum[0] >> 14) as u8;
                        row[x * 3 + 1] = (sum[1] >> 14) as u8;
                        row[x * 3 + 2] = (sum[2] >> 14) as u8;
                    }
                }
            });
        }
    });
    // Then down.
    let down = taps(sh, dh);
    let starts: Vec<usize> = down.spans.iter().scan(0, |at, &(_, count)| Some(std::mem::replace(at, *at + count))).collect();
    let band = dh.div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        for (n, part) in out.chunks_mut(band * dw * 4).enumerate() {
            let (down, rows, starts) = (&down, &rows, &starts);
            scope.spawn(move || {
                let mut sums = vec![0u32; dw * 3];
                for (r, line) in part.chunks_exact_mut(dw * 4).enumerate() {
                    let y = n * band + r;
                    let (first, count) = down.spans[y];
                    sums.fill(ONE / 2);
                    for (k, weight) in down.weights[starts[y]..starts[y] + count].iter().enumerate() {
                        let row = &rows[(first + k) * dw * 3..][..dw * 3];
                        for (sum, v) in sums.iter_mut().zip(row) {
                            *sum += u32::from(*v) * weight;
                        }
                    }
                    for (px, sum) in line.chunks_exact_mut(4).zip(sums.chunks_exact(3)) {
                        (px[0], px[1], px[2]) = ((sum[2] >> 14) as u8, (sum[1] >> 14) as u8, (sum[0] >> 14) as u8);
                    }
                }
            });
        }
    });
    out
}

/// The picture as the window will show it, or `None` when this window cannot show it the way the real one will.
pub fn compose(
    layout: &FirstFrame,
    mode: ZoomMode,
    client: [i32; 2],
    original: [u32; 2],
    size: [usize; 2],
    rgba: &[u8],
) -> Option<Bitmap> {
    let canvas = canvas_in(client, layout.insets)?;
    if original.contains(&0) || size.contains(&0) || rgba.len() < size[0] * size[1] * 4 {
        return None;
    }
    // The pixels may be a smaller copy of the picture, never one of another shape.
    let (stated, got) = (f64::from(original[0]) / f64::from(original[1]), size[0] as f64 / size[1] as f64);
    if (stated / got - 1.0).abs() > 0.02 {
        return None;
    }
    let rect @ [x, y, w, h] = picture_rect(mode, original, canvas);
    // Zoomed in past the edges of its area the picture would need cutting; the real window does that.
    let inside = x >= canvas[0] - 1 && y >= canvas[1] - 1 && x + w <= canvas[0] + canvas[2] + 1 && y + h <= canvas[1] + canvas[3] + 1;
    inside.then(|| Bitmap { rect, bgra: scale_bgra(rgba, size, [w as usize, h as usize]) })
}

/// A decoded picture waiting for the window.
#[cfg_attr(not(windows), allow(dead_code))]
struct Source {
    original: [u32; 2],
    size: [usize; 2],
    rgba: Vec<u8>,
}

/// What is known so far. The window and the picture arrive in either order, from different threads.
pub struct Desk {
    layout: FirstFrame,
    mode: ZoomMode,
    /// `None` until it is decided whether there will be a window at all.
    wanted: Option<bool>,
    client: Option<[i32; 2]>,
    waiting: Option<Source>,
    shown: Option<Bitmap>,
    /// A picture was offered; whatever became of it, a later one is not drawn over it.
    offered: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Desk {
    pub const fn new() -> Self {
        Self {
            layout: FirstFrame { window: [0; 4], insets: [0; 4], filmstrip: 0, canvas_rgb: [0; 3], panel_rgb: [0; 3] },
            mode: ZoomMode::Fit,
            wanted: None,
            client: None,
            waiting: None,
            shown: None,
            offered: false,
        }
    }

    /// There will be a window, laid out like this.
    pub fn expect(&mut self, layout: FirstFrame, mode: ZoomMode) {
        if self.wanted.is_none() {
            (self.layout, self.mode, self.wanted) = (layout, mode, Some(true));
        }
    }

    /// There will be no window (or no more): anything kept for it is dropped.
    pub fn give_up(&mut self) {
        (self.wanted, self.waiting, self.shown, self.client) = (Some(false), None, None, None);
    }

    pub fn layout(&self) -> &FirstFrame {
        &self.layout
    }

    /// The window is up and its inside is `client` pixels. True when there is a picture to draw.
    pub fn window_ready(&mut self, client: [i32; 2]) -> bool {
        if self.wanted != Some(true) {
            return false;
        }
        self.client = Some(client);
        if let Some(src) = self.waiting.take() {
            self.shown = compose(&self.layout, self.mode, client, src.original, src.size, &src.rgba);
        }
        self.shown.is_some()
    }

    /// A picture has been decoded. True when the window should draw it now.
    pub fn offer(&mut self, original: [u32; 2], size: [usize; 2], rgba: &[u8], opaque: bool) -> bool {
        if self.wanted == Some(false) || std::mem::replace(&mut self.offered, true) || !opaque {
            return false;
        }
        match self.client {
            Some(client) => {
                self.shown = compose(&self.layout, self.mode, client, original, size, rgba);
                self.shown.is_some()
            }
            None => {
                self.waiting = Some(Source { original, size, rgba: rgba.to_vec() });
                false
            }
        }
    }

    /// The viewer is about to draw its own first frame. True when a picture is on show here, which the viewer
    /// then has to show too.
    pub fn settle(&mut self) -> bool {
        if self.shown.is_none() {
            self.give_up();
        }
        self.shown.is_some()
    }

    pub fn shown(&self) -> Option<&Bitmap> {
        self.shown.as_ref()
    }
}

static DESK: std::sync::Mutex<Desk> = std::sync::Mutex::new(Desk::new());

fn desk() -> std::sync::MutexGuard<'static, Desk> {
    DESK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The picture the app was launched with has been decoded. Called from the thread that decoded it.
pub fn offer(original: [u32; 2], image: &egui::ColorImage, opaque: bool) {
    let draw = desk().offer(original, image.size, bytemuck::cast_slice(&image.pixels), opaque);
    if std::env::var_os("GLINT_TRACE").is_some() {
        let [w, h] = image.size;
        let what = if draw { "drawn in the first-frame window" } else { "not drawn in the first-frame window (yet)" };
        eprintln!("[glint] first frame: {} x {} picture, {w} x {h} pixels decoded, {what}", original[0], original[1]);
    }
    if draw {
        window::redraw();
    }
}

/// The real window is about to draw its first frame. True when the first-frame window shows the picture, which
/// the real window then has to show in that frame too; otherwise the first-frame window draws nothing more.
pub fn settle() -> bool {
    desk().settle()
}

/// This launch gets no first-frame window.
pub fn skip() {
    desk().give_up();
}

/// Open the first-frame window if the last session left a layout to copy. True when it is being opened.
pub fn open(settings: &glint_core::Settings, fullscreen: bool, picture: &std::path::Path, title: &str) -> bool {
    let allowed = cfg!(windows) && settings.fast_first_frame && !fullscreen && std::env::var_os("GLINT_NO_FIRST_FRAME").is_none();
    let Some(layout) = settings.first_frame.filter(|_| allowed) else {
        skip();
        return false;
    };
    let mode = match settings.default_zoom {
        ZoomMode::Free => ZoomMode::Fit,
        mode => mode,
    };
    desk().expect(with_filmstrip(layout, settings.show_filmstrip && has_company(picture)), mode);
    // Where the real window is about to appear: at its remembered place, or wherever Windows puts a new one.
    let place = settings.remember_window.then_some(layout.window);
    let maximized = settings.remember_window && settings.window.is_some_and(|w| w.maximized);
    let dark = glint_ui_theme::system_prefers_dark().unwrap_or(false);
    window::open(title, place, maximized, dark)
}

/// Where the first-frame window stands (left, top, right, bottom), for the real one to stand in the same place.
pub fn rect() -> Option<[i32; 4]> {
    window::rect()
}

/// The real window has drawn the picture: the first-frame window leaves a moment later.
pub fn close() {
    window::close();
}

#[cfg(not(windows))]
mod window {
    pub fn open(_title: &str, _place: Option<[i32; 4]>, _maximized: bool, _dark: bool) -> bool {
        super::skip();
        false
    }
    pub fn redraw() {}
    pub fn rect() -> Option<[i32; 4]> {
        None
    }
    pub fn close() {}
}

#[cfg(windows)]
mod window {
    use super::{canvas_in, desk};
    use crate::native::{mark, Stage};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, ExcludeClipRect, FillRect, GdiFlush, InvalidateRect,
        MonitorFromRect, StretchDIBits, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC,
        MONITOR_DEFAULTTONULL, PAINTSTRUCT, SRCCOPY,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, GetWindowRect,
        LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowPlacement, ShowWindow,
        TranslateMessage, CW_USEDEFAULT, IDC_ARROW, MSG, SW_SHOWMAXIMIZED, SW_SHOWNORMAL, WINDOWPLACEMENT, WM_APP,
        WM_DESTROY, WM_ERASEBKGND, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_POPUP,
    };

    /// The window's handle while it is on screen, zero otherwise.
    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    /// The picture has been drawn once (the times are taken at the first drawing only).
    static DRAWN: AtomicBool = AtomicBool::new(false);

    /// Ask the window to leave shortly.
    const LEAVE: u32 = WM_APP + 1;
    /// The real window is given this long to show its own frame before this one goes.
    const LEAVE_AFTER_MS: u32 = 120;
    /// If the real window never takes over, this one must not stay for ever.
    const GIVE_UP_AFTER_MS: u32 = 10_000;
    /// The inside of a new window when no size is remembered, in points.
    const DEFAULT_INSIDE: [i32; 2] = [1280, 800];
    const DARK_TITLE_BAR: u32 = 20;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn open(title: &str, place: Option<[i32; 4]>, maximized: bool, dark: bool) -> bool {
        let title = wide(title);
        std::thread::Builder::new()
            .name("first frame".to_owned())
            .spawn(move || {
                // SAFETY: the window is made, used and destroyed on this thread; see `run`.
                unsafe { run(&title, place, maximized, dark) };
                WINDOW.store(0, Ordering::Release);
                super::skip();
            })
            .is_ok()
    }

    /// Make the window, show it and serve it until it is told to leave.
    unsafe fn run(title: &[u16], place: Option<[i32; 4]>, maximized: bool, dark: bool) {
        let instance = GetModuleHandleW(null());
        let class = wide("GlintFirstFrame");
        let registered = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(serve),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            // The icon is resource number 1 in the exe.
            hIcon: LoadIconW(instance, 1 as _),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        });
        if registered == 0 {
            return;
        }
        // A window owned by a hidden one gets no taskbar button of its own: the real window brings the button.
        let owner = CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, null_mut(), null_mut(), instance, null());
        let dpi = GetDpiForSystem().max(96);
        let scaled = |points: i32| (i64::from(points) * i64::from(dpi) / 96) as i32;
        let mut outer = RECT { left: 0, top: 0, right: scaled(DEFAULT_INSIDE[0]), bottom: scaled(DEFAULT_INSIDE[1]) };
        AdjustWindowRectExForDpi(&mut outer, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            outer.right - outer.left,
            outer.bottom - outer.top,
            owner,
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            if !owner.is_null() {
                DestroyWindow(owner);
            }
            return;
        }
        // No fading in: the picture is to be there at once. And the title bar as dark as the real one's.
        let on = 1i32;
        DwmSetWindowAttribute(window, DWMWA_TRANSITIONS_FORCEDISABLED as u32, std::ptr::from_ref(&on).cast(), 4);
        if dark {
            DwmSetWindowAttribute(window, DARK_TITLE_BAR, std::ptr::from_ref(&on).cast(), 4);
        }
        let show = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL };
        let place = place.map(|[left, top, right, bottom]| RECT { left, top, right, bottom });
        // A remembered place counts only while a screen is still there.
        match place.filter(|rect| !MonitorFromRect(rect, MONITOR_DEFAULTTONULL).is_null()) {
            Some(rect) => {
                let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
                placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                placement.showCmd = show as u32;
                placement.rcNormalPosition = rect;
                SetWindowPlacement(window, &placement);
            }
            None => {
                ShowWindow(window, show);
            }
        }
        let mut inside: RECT = std::mem::zeroed();
        GetClientRect(window, &mut inside);
        WINDOW.store(window as isize, Ordering::Release);
        mark(Stage::FirstWindow);
        desk().window_ready([inside.right, inside.bottom]);
        UpdateWindow(window);
        SetTimer(window, 1, GIVE_UP_AFTER_MS, None);

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        WINDOW.store(0, Ordering::Release);
        if !owner.is_null() {
            DestroyWindow(owner);
        }
    }

    unsafe extern "system" fn serve(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            // Everything is drawn in one go when painting; erasing first would flash.
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint(window);
                0
            }
            LEAVE => {
                SetTimer(window, 2, LEAVE_AFTER_MS, None);
                0
            }
            WM_TIMER => {
                DestroyWindow(window);
                0
            }
            WM_DESTROY => {
                // Only the visible window ends the thread; its hidden owner shares this procedure.
                if WINDOW.load(Ordering::Acquire) == window as isize {
                    WINDOW.store(0, Ordering::Release);
                    PostQuitMessage(0);
                }
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }

    unsafe fn fill(dc: HDC, rect: &RECT, [r, g, b]: [u8; 3]) {
        let brush = CreateSolidBrush(u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
        FillRect(dc, rect, brush);
        DeleteObject(brush);
    }

    unsafe fn paint(window: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(window, &mut ps);
        let mut inside: RECT = std::mem::zeroed();
        GetClientRect(window, &mut inside);
        let desk = desk();
        let layout = *desk.layout();
        let mut drew = false;
        if let Some(bitmap) = desk.shown() {
            let [x, y, w, h] = bitmap.rect;
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: the rows run from the top down.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            if bitmap.bgra.len() >= (w as usize) * (h as usize) * 4 {
                StretchDIBits(dc, x, y, w, h, 0, 0, w, h, bitmap.bgra.as_ptr().cast(), &info, DIB_RGB_COLORS, SRCCOPY);
                // What follows goes around the picture, never over it.
                ExcludeClipRect(dc, x, y, x + w, y + h);
                drew = true;
            }
        }
        drop(desk);
        if let Some([x, y, w, h]) = canvas_in([inside.right, inside.bottom], layout.insets) {
            fill(dc, &RECT { left: x, top: y, right: x + w, bottom: y + h }, layout.canvas_rgb);
            ExcludeClipRect(dc, x, y, x + w, y + h);
            fill(dc, &inside, layout.panel_rgb);
        } else {
            fill(dc, &inside, layout.canvas_rgb);
        }
        EndPaint(window, &ps);
        if drew && !DRAWN.swap(true, Ordering::AcqRel) {
            GdiFlush();
            mark(Stage::FirstPhoto);
            // Returns once the desktop has put the next frame, with this drawing in it, on screen.
            DwmFlush();
            mark(Stage::FirstShown);
        }
    }

    pub fn redraw() {
        let window = WINDOW.load(Ordering::Acquire);
        if window != 0 {
            // SAFETY: asking a window of this process to repaint is allowed from any thread.
            unsafe { InvalidateRect(window as HWND, null(), 0) };
        }
    }

    pub fn rect() -> Option<[i32; 4]> {
        let window = WINDOW.load(Ordering::Acquire);
        if window == 0 {
            return None;
        }
        // SAFETY: an out-parameter on the stack; a handle that went stale in between just makes the call fail.
        let mut r: RECT = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetWindowRect(window as HWND, &mut r) };
        (ok != 0).then_some([r.left, r.top, r.right, r.bottom])
    }

    pub fn close() {
        let window = WINDOW.load(Ordering::Acquire);
        if window != 0 {
            // SAFETY: posting a message to a window of this process is allowed from any thread.
            unsafe { PostMessageW(window as HWND, LEAVE, 0, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> FirstFrame {
        FirstFrame { window: [100, 80, 1500, 980], insets: [0, 44, 300, 96], filmstrip: 0, canvas_rgb: [18, 18, 20], panel_rgb: [30, 30, 34] }
    }

    #[test]
    fn the_filmstrip_takes_its_room_below_the_picture_only_when_there_is_one() {
        let remembered = FirstFrame { insets: [0, 44, 300, 0], filmstrip: 96, ..layout() };
        assert_eq!(with_filmstrip(remembered, true).insets, [0, 44, 300, 96]);
        assert_eq!(with_filmstrip(remembered, false).insets, [0, 44, 300, 0]);
    }

    #[test]
    fn a_picture_has_company_when_another_picture_lies_beside_it() {
        let dir = std::env::temp_dir().join(format!("glint-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let photo = dir.join("a.jpg");
        std::fs::write(&photo, b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(dir.join("sub").join("b.jpg"), b"x").unwrap();
        std::fs::create_dir_all(dir.join("holiday.jpg")).unwrap();
        assert!(!has_company(&photo), "a text file, a picture in a subfolder and a folder named like a picture are no company");
        std::fs::write(dir.join("B.PNG"), b"x").unwrap();
        assert!(has_company(&photo));
        assert!(!has_company(&dir.join("gone").join("a.jpg")), "a folder that cannot be read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn solid(size: [usize; 2], rgba: [u8; 4]) -> Vec<u8> {
        rgba.iter().copied().cycle().take(size[0] * size[1] * 4).collect()
    }

    #[test]
    fn the_picture_area_is_the_window_without_its_bars() {
        assert_eq!(canvas_in([1800, 1140], [0, 44, 300, 96]), Some([0, 44, 1500, 1000]));
        assert_eq!(canvas_in([1800, 1140], [0; 4]), Some([0, 0, 1800, 1140]));
    }

    #[test]
    fn a_window_too_small_for_its_bars_has_no_picture_area() {
        assert_eq!(canvas_in([400, 150], [0, 44, 300, 96]), None);
        assert_eq!(canvas_in([320, 400], [0, 44, 300, 96]), None);
    }

    #[test]
    fn a_big_picture_is_fitted_into_the_area_and_centred() {
        // 6000 x 4000 into 1800 x 1000: the height decides, a quarter of the size, centred sideways.
        assert_eq!(picture_rect(ZoomMode::Fit, [6000, 4000], [0, 44, 1800, 1000]), [150, 44, 1500, 1000]);
        // Upright: the height decides again.
        assert_eq!(picture_rect(ZoomMode::Fit, [4000, 6000], [10, 44, 1800, 900]), [610, 44, 600, 900]);
    }

    #[test]
    fn a_small_picture_is_shown_at_its_own_size() {
        assert_eq!(picture_rect(ZoomMode::Fit, [800, 600], [0, 44, 1800, 1000]), [500, 244, 800, 600]);
    }

    #[test]
    fn the_picture_lands_where_the_viewer_itself_puts_it() {
        for (mode, original, canvas) in [
            (ZoomMode::Fit, [5472u32, 3648u32], [0, 40, 1717, 933]),
            (ZoomMode::Fill, [5472, 3648], [0, 40, 1717, 933]),
            (ZoomMode::Actual, [640, 480], [12, 40, 1717, 933]),
        ] {
            let (img, vp) = ([original[0] as f32, original[1] as f32], [canvas[2] as f32, canvas[3] as f32]);
            let [x, y, w, h] = View::new(mode, img, vp).image_rect(img, vp);
            let rect = picture_rect(mode, original, canvas);
            let near = |a: i32, b: f32| (a as f32 - b).abs() <= 0.5;
            assert!(near(rect[0] - canvas[0], x) && near(rect[1] - canvas[1], y) && near(rect[2], w) && near(rect[3], h), "{mode:?}");
        }
    }

    #[test]
    fn the_bars_are_measured_in_pixels() {
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1200.0, 760.0));
        let canvas = egui::Rect::from_min_max(egui::pos2(0.0, 29.6), egui::pos2(1000.0, 696.0));
        assert_eq!(insets_px(screen, canvas, 1.5), [0, 44, 300, 96]);
    }

    #[test]
    fn pixels_keep_their_colour_and_change_their_order() {
        let rgba = [10, 20, 30, 255, 40, 50, 60, 255];
        assert_eq!(scale_bgra(&rgba, [2, 1], [2, 1]), [30, 20, 10, 255, 60, 50, 40, 255]);
    }

    #[test]
    fn shrinking_averages_the_pixels_it_covers() {
        let rgba = [0, 0, 0, 255, 200, 100, 50, 255, 0, 0, 0, 255, 200, 100, 50, 255];
        let out = scale_bgra(&rgba, [2, 2], [1, 1]);
        assert_eq!(out.len(), 4);
        assert!((24..=26).contains(&out[0]) && (49..=51).contains(&out[1]) && (99..=101).contains(&out[2]), "{out:?}");
        assert_eq!(out[3], 255);
    }

    #[test]
    fn shrinking_by_an_uneven_amount_keeps_a_plain_colour_plain() {
        let out = scale_bgra(&solid([7, 5], [200, 120, 40, 255]), [7, 5], [5, 3]);
        assert_eq!(out.len(), 5 * 3 * 4);
        for px in out.chunks_exact(4) {
            assert!((39..=41).contains(&px[0]) && (119..=121).contains(&px[1]) && (199..=201).contains(&px[2]), "{px:?}");
        }
    }

    #[test]
    fn shrinking_keeps_left_and_right_apart() {
        // Red on the left half, blue on the right half.
        let mut rgba = Vec::new();
        for x in 0..8 {
            rgba.extend_from_slice(if x < 4 { &[255, 0, 0, 255] } else { &[0, 0, 255, 255] });
        }
        let out = scale_bgra(&rgba, [8, 1], [2, 1]);
        assert_eq!(out, [0, 0, 255, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn a_picture_that_fits_is_composed_where_it_belongs() {
        let size = [300, 200];
        let bitmap = compose(&layout(), ZoomMode::Fit, [1800, 1140], [6000, 4000], size, &solid(size, [9, 8, 7, 255])).unwrap();
        // The picture area is 1500 x 1000 at (0, 44); 6000 x 4000 fills it exactly.
        assert_eq!(bitmap.rect, [0, 44, 1500, 1000]);
        assert_eq!(bitmap.bgra.len(), 1500 * 1000 * 4);
        assert_eq!(&bitmap.bgra[..4], &[7, 8, 9, 255]);
    }

    #[test]
    fn a_picture_that_would_stick_out_of_its_area_is_left_to_the_viewer() {
        let size = [300, 200];
        let rgba = solid(size, [9, 8, 7, 255]);
        assert_eq!(compose(&layout(), ZoomMode::Actual, [1800, 1140], [6000, 4000], size, &rgba), None);
        assert_eq!(compose(&layout(), ZoomMode::Fill, [1800, 1140], [6000, 3000], [300, 150], &solid([300, 150], [1, 2, 3, 255])), None);
    }

    #[test]
    fn pixels_of_another_shape_than_the_picture_are_not_drawn() {
        // Decoded lying on its side while the picture is upright: stretching it would show a wrong picture.
        let size = [300, 200];
        assert_eq!(compose(&layout(), ZoomMode::Fit, [1800, 1140], [4000, 6000], size, &solid(size, [9, 8, 7, 255])), None);
        // Too few bytes for the stated size.
        assert_eq!(compose(&layout(), ZoomMode::Fit, [1800, 1140], [6000, 4000], size, &[0; 16]), None);
    }

    #[test]
    fn a_picture_that_comes_before_the_window_is_drawn_when_the_window_comes() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        let size = [300, 200];
        assert!(!desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        assert!(desk.shown().is_none());
        assert!(desk.window_ready([1800, 1140]));
        assert_eq!(desk.shown().unwrap().rect, [0, 44, 1500, 1000]);
    }

    #[test]
    fn a_picture_that_comes_after_the_window_is_drawn_at_once() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        assert!(!desk.window_ready([1800, 1140]));
        let size = [300, 200];
        assert!(desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        assert_eq!(desk.shown().unwrap().rect, [0, 44, 1500, 1000]);
    }

    #[test]
    fn a_picture_decoded_before_the_window_was_decided_on_is_kept_for_it() {
        let mut desk = Desk::new();
        let size = [300, 200];
        assert!(!desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        desk.expect(layout(), ZoomMode::Fit);
        assert!(desk.window_ready([1800, 1140]));
    }

    #[test]
    fn nothing_is_kept_or_drawn_once_the_window_is_given_up() {
        let size = [300, 200];
        let rgba = solid(size, [9, 8, 7, 255]);
        let mut desk = Desk::new();
        assert!(!desk.offer([6000, 4000], size, &rgba, true));
        desk.give_up();
        assert!(!desk.window_ready([1800, 1140]));
        assert!(!desk.offer([6000, 4000], size, &rgba, true));
        assert!(desk.shown().is_none());

        // A picture that is decoded after the window was given up is not copied and held for nothing.
        let mut desk = Desk::new();
        desk.give_up();
        assert!(!desk.offer([6000, 4000], size, &rgba, true));
        assert!(desk.waiting.is_none());

        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        desk.window_ready([1800, 1140]);
        desk.give_up();
        assert!(!desk.offer([6000, 4000], size, &rgba, true));
        assert!(desk.shown().is_none());
    }

    #[test]
    fn once_the_viewer_goes_on_without_the_picture_it_is_not_drawn_here_any_more() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        desk.window_ready([1800, 1140]);
        assert!(!desk.settle(), "nothing is on show yet");
        let size = [300, 200];
        assert!(!desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        assert!(desk.shown().is_none());
    }

    #[test]
    fn a_picture_on_show_stays_and_the_viewer_is_told_to_show_it_too() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        desk.window_ready([1800, 1140]);
        let size = [300, 200];
        assert!(desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        assert!(desk.settle());
        assert!(desk.shown().is_some());
    }

    #[test]
    fn a_see_through_picture_is_left_to_the_viewer() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        desk.window_ready([1800, 1140]);
        let size = [300, 200];
        assert!(!desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 128]), false));
        assert!(desk.shown().is_none());
    }

    #[test]
    fn only_the_first_picture_is_drawn() {
        let mut desk = Desk::new();
        desk.expect(layout(), ZoomMode::Fit);
        desk.window_ready([1800, 1140]);
        let size = [300, 200];
        assert!(desk.offer([6000, 4000], size, &solid(size, [9, 8, 7, 255]), true));
        assert!(!desk.offer([6000, 4000], size, &solid(size, [1, 1, 1, 255]), true));
        assert_eq!(&desk.shown().unwrap().bgra[..4], &[7, 8, 9, 255]);
    }
}
