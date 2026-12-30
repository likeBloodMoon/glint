//! Shared data types for the Glint photo viewer. Data and small pure maths only: no I/O, no UI.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const APP_NAME: &str = "Glint";
pub const APP_ID: &str = "glint";

// ---------------------------------------------------------------- errors

#[derive(Debug)]
pub enum GlintError {
    Io(std::io::Error),
    Decode(String),
    Unsupported(String),
    Invalid(String),
    Other(String),
}

impl GlintError {
    pub fn decode(msg: impl Into<String>) -> Self {
        Self::Decode(msg.into())
    }
    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self::Unsupported(msg.into())
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::Invalid(msg.into())
    }
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

impl fmt::Display for GlintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Decode(m) => write!(f, "could not decode image: {m}"),
            Self::Unsupported(m) => write!(f, "not supported: {m}"),
            Self::Invalid(m) => write!(f, "{m}"),
            Self::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for GlintError {}

impl From<std::io::Error> for GlintError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, GlintError>;

// ---------------------------------------------------------------- pixels

/// A decoded image: RGBA8, straight (non-premultiplied) alpha, row-major, `pixels.len() == width * height * 4`.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl fmt::Debug for ImageData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageData({}x{})", self.width, self.height)
    }
}

impl ImageData {
    /// Transparent black image.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![0; width as usize * height as usize * 4] }
    }

    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..width as usize * height as usize {
            pixels.extend_from_slice(&rgba);
        }
        Self { width, height, pixels }
    }

    pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        if pixels.len() != width as usize * height as usize * 4 {
            return Err(GlintError::invalid(format!(
                "pixel buffer is {} bytes, expected {}x{}x4",
                pixels.len(),
                width,
                height
            )));
        }
        Ok(Self { width, height, pixels })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Panics if out of bounds, like slice indexing.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2], self.pixels[i + 3]]
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[i..i + 4].copy_from_slice(&rgba);
    }

    pub fn row(&self, y: u32) -> &[u8] {
        let w = self.width as usize * 4;
        &self.pixels[y as usize * w..(y as usize + 1) * w]
    }

    pub fn has_alpha(&self) -> bool {
        self.pixels.chunks_exact(4).any(|p| p[3] != 255)
    }
}

// ---------------------------------------------------------------- formats

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
    Tiff,
    Ico,
    Qoi,
    Tga,
    Hdr,
    OpenExr,
    Pnm,
    Dds,
    Farbfeld,
    JpegXl,
    Svg,
    Psd,
    /// Camera raw file (shown through its embedded preview or a system codec).
    Raw,
    Heif,
    Avif,
    JpegXr,
    Unknown,
}

/// Lower-case extensions (no dot) Glint opens.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "jfif", "gif", "webp", "bmp", "dib", "tif", "tiff", "ico", "qoi", "tga", "hdr",
    "exr", "pbm", "pgm", "ppm", "pnm", "pam", "dds", "ff", "jxl", "svg", "svgz", "psd", "psb", "cr2", "cr3", "nef", "nrw", "arw",
    "sr2", "dng", "orf", "rw2", "raf", "pef", "srw", "heic", "heif", "avif", "jxr", "wdp",
];

impl ImageFormat {
    pub fn from_extension(ext: &str) -> Self {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "png" => Self::Png,
            "jpg" | "jpeg" | "jpe" | "jfif" => Self::Jpeg,
            "gif" => Self::Gif,
            "webp" => Self::WebP,
            "bmp" | "dib" => Self::Bmp,
            "tif" | "tiff" => Self::Tiff,
            "ico" => Self::Ico,
            "qoi" => Self::Qoi,
            "tga" => Self::Tga,
            "hdr" => Self::Hdr,
            "exr" => Self::OpenExr,
            "pbm" | "pgm" | "ppm" | "pnm" | "pam" => Self::Pnm,
            "dds" => Self::Dds,
            "ff" => Self::Farbfeld,
            "jxl" => Self::JpegXl,
            "svg" | "svgz" => Self::Svg,
            "psd" | "psb" => Self::Psd,
            "cr2" | "cr3" | "nef" | "nrw" | "arw" | "sr2" | "dng" | "orf" | "rw2" | "raf" | "pef" | "srw" => Self::Raw,
            "heic" | "heif" => Self::Heif,
            "avif" => Self::Avif,
            "jxr" | "wdp" => Self::JpegXr,
            _ => Self::Unknown,
        }
    }

    pub fn from_path(path: &Path) -> Self {
        path.extension().and_then(|e| e.to_str()).map(Self::from_extension).unwrap_or(Self::Unknown)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Ico => "ICO",
            Self::Qoi => "QOI",
            Self::Tga => "TGA",
            Self::Hdr => "Radiance HDR",
            Self::OpenExr => "OpenEXR",
            Self::Pnm => "PNM",
            Self::Dds => "DDS",
            Self::Farbfeld => "farbfeld",
            Self::JpegXl => "JPEG XL",
            Self::Svg => "SVG",
            Self::Psd => "Photoshop",
            Self::Raw => "Camera raw",
            Self::Heif => "HEIF",
            Self::Avif => "AVIF",
            Self::JpegXr => "JPEG XR",
            Self::Unknown => "Unknown",
        }
    }
}

pub fn is_supported_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// One image file in the folder being browsed.
#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub path: PathBuf,
    /// File name with extension, lossy UTF-8.
    pub name: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub format: ImageFormat,
}

// ---------------------------------------------------------------- small enums

/// EXIF orientation tag (1..=8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Orientation {
    #[default]
    Normal,
    FlipH,
    Rotate180,
    FlipV,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
}

impl Orientation {
    pub fn from_exif(v: u32) -> Self {
        match v {
            2 => Self::FlipH,
            3 => Self::Rotate180,
            4 => Self::FlipV,
            5 => Self::Transpose,
            6 => Self::Rotate90,
            7 => Self::Transverse,
            8 => Self::Rotate270,
            _ => Self::Normal,
        }
    }

    /// True when applying it swaps width and height.
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Transpose | Self::Rotate90 | Self::Transverse | Self::Rotate270)
    }
}

/// Clockwise quarter turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rotation {
    #[default]
    R0,
    R90,
    R180,
    R270,
}

impl Rotation {
    pub fn quarter_turns(self) -> u8 {
        self as u8
    }

    pub fn from_quarter_turns(n: i32) -> Self {
        match n.rem_euclid(4) {
            1 => Self::R90,
            2 => Self::R180,
            3 => Self::R270,
            _ => Self::R0,
        }
    }

    pub fn cw(self) -> Self {
        Self::from_quarter_turns(self as i32 + 1)
    }

    pub fn ccw(self) -> Self {
        Self::from_quarter_turns(self as i32 - 1)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoomMode {
    /// Whole image visible, never enlarged past 100%.
    #[default]
    Fit,
    /// Image covers the viewport.
    Fill,
    /// 100%: one image pixel per screen pixel.
    Actual,
    /// User-chosen zoom; `View::zoom` is authoritative.
    Free,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Size,
    Type,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

/// What is drawn behind the image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Background {
    #[default]
    Theme,
    Black,
    White,
    Checker,
}

// ---------------------------------------------------------------- camera

pub const MIN_ZOOM: f32 = 0.01;
pub const MAX_ZOOM: f32 = 64.0;
const ZOOM_LADDER: &[f32] = &[
    0.01, 0.02, 0.05, 0.1, 0.125, 0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0,
    32.0, 48.0, 64.0,
];

/// Pan/zoom state. `zoom` is screen pixels per image pixel; `center` is the image-space point shown at the
/// middle of the viewport. All methods take `img` = image size and `vp` = viewport size, both `[w, h]` in px.
/// Screen points are relative to the viewport's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub zoom: f32,
    pub center: [f32; 2],
    pub mode: ZoomMode,
}

impl Default for View {
    fn default() -> Self {
        Self { zoom: 1.0, center: [0.0, 0.0], mode: ZoomMode::Fit }
    }
}

impl View {
    pub fn new(mode: ZoomMode, img: [f32; 2], vp: [f32; 2]) -> Self {
        let mut v = Self::default();
        v.set_mode(mode, img, vp);
        v
    }

    /// Zoom a fixed mode implies, `None` for `Free`.
    pub fn zoom_for_mode(mode: ZoomMode, img: [f32; 2], vp: [f32; 2]) -> Option<f32> {
        if img[0] <= 0.0 || img[1] <= 0.0 || vp[0] <= 0.0 || vp[1] <= 0.0 {
            return match mode {
                ZoomMode::Free => None,
                _ => Some(1.0),
            };
        }
        let (sx, sy) = (vp[0] / img[0], vp[1] / img[1]);
        match mode {
            ZoomMode::Fit => Some(sx.min(sy).min(1.0)),
            ZoomMode::Fill => Some(sx.max(sy)),
            ZoomMode::Actual => Some(1.0),
            ZoomMode::Free => None,
        }
        .map(|z| z.clamp(MIN_ZOOM, MAX_ZOOM))
    }

    pub fn set_mode(&mut self, mode: ZoomMode, img: [f32; 2], vp: [f32; 2]) {
        self.mode = mode;
        if let Some(z) = Self::zoom_for_mode(mode, img, vp) {
            self.zoom = z;
            self.center = [img[0] * 0.5, img[1] * 0.5];
        }
        self.clamp(img, vp);
    }

    /// Call when the viewport or image size changes: fixed modes re-fit, `Free` only re-clamps.
    pub fn refit(&mut self, img: [f32; 2], vp: [f32; 2]) {
        if let Some(z) = Self::zoom_for_mode(self.mode, img, vp) {
            self.zoom = z;
            if self.mode != ZoomMode::Actual {
                self.center = [img[0] * 0.5, img[1] * 0.5];
            }
        }
        self.clamp(img, vp);
    }

    /// Multiply zoom by `factor`, keeping the image point under `screen` fixed. Switches to `Free`.
    pub fn zoom_about(&mut self, factor: f32, screen: [f32; 2], img: [f32; 2], vp: [f32; 2]) {
        self.set_zoom_about((self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM), screen, img, vp);
    }

    pub fn set_zoom_about(&mut self, zoom: f32, screen: [f32; 2], img: [f32; 2], vp: [f32; 2]) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let anchor = self.screen_to_image(screen, vp);
        self.zoom = zoom;
        self.mode = ZoomMode::Free;
        self.center = [anchor[0] - (screen[0] - vp[0] * 0.5) / zoom, anchor[1] - (screen[1] - vp[1] * 0.5) / zoom];
        self.clamp(img, vp);
    }

    /// Next (`dir > 0`) or previous zoom stop on a 1-2-5 style ladder, about the viewport centre.
    pub fn step(&mut self, dir: i32, img: [f32; 2], vp: [f32; 2]) {
        let z = self.zoom;
        let next = if dir > 0 {
            ZOOM_LADDER.iter().copied().find(|&s| s > z * 1.001).unwrap_or(MAX_ZOOM)
        } else {
            ZOOM_LADDER.iter().rev().copied().find(|&s| s < z * 0.999).unwrap_or(MIN_ZOOM)
        };
        self.set_zoom_about(next, [vp[0] * 0.5, vp[1] * 0.5], img, vp);
    }

    /// Drag the image by `delta` screen pixels.
    pub fn pan_screen(&mut self, delta: [f32; 2], img: [f32; 2], vp: [f32; 2]) {
        self.center[0] -= delta[0] / self.zoom;
        self.center[1] -= delta[1] / self.zoom;
        if self.mode != ZoomMode::Free && self.can_pan(img, vp) {
            self.mode = ZoomMode::Free;
        }
        self.clamp(img, vp);
    }

    /// True when the image is larger than the viewport on some axis.
    pub fn can_pan(&self, img: [f32; 2], vp: [f32; 2]) -> bool {
        img[0] * self.zoom > vp[0] + 0.5 || img[1] * self.zoom > vp[1] + 0.5
    }

    /// Keep the image centred on axes where it fits, and edge-locked where it does not.
    pub fn clamp(&mut self, img: [f32; 2], vp: [f32; 2]) {
        if !self.zoom.is_finite() || self.zoom <= 0.0 {
            self.zoom = 1.0;
        }
        self.zoom = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        for a in 0..2 {
            let half = vp[a] * 0.5 / self.zoom;
            if !self.center[a].is_finite() || img[a] * self.zoom <= vp[a] {
                self.center[a] = img[a] * 0.5;
            } else {
                self.center[a] = self.center[a].clamp(half, img[a] - half);
            }
        }
    }

    /// Where the image lands in the viewport: `[x, y, w, h]`.
    pub fn image_rect(&self, img: [f32; 2], vp: [f32; 2]) -> [f32; 4] {
        [
            vp[0] * 0.5 - self.center[0] * self.zoom,
            vp[1] * 0.5 - self.center[1] * self.zoom,
            img[0] * self.zoom,
            img[1] * self.zoom,
        ]
    }

    pub fn screen_to_image(&self, p: [f32; 2], vp: [f32; 2]) -> [f32; 2] {
        [self.center[0] + (p[0] - vp[0] * 0.5) / self.zoom, self.center[1] + (p[1] - vp[1] * 0.5) / self.zoom]
    }

    pub fn image_to_screen(&self, p: [f32; 2], vp: [f32; 2]) -> [f32; 2] {
        [(p[0] - self.center[0]) * self.zoom + vp[0] * 0.5, (p[1] - self.center[1]) * self.zoom + vp[1] * 0.5]
    }

    pub fn percent(&self) -> f32 {
        self.zoom * 100.0
    }
}

// ---------------------------------------------------------------- adjustments

/// Non-destructive colour adjustments. `Default` is the identity.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjustments {
    /// Stops, -2.0..=2.0.
    pub exposure: f32,
    /// -1.0..=1.0.
    pub brightness: f32,
    /// -1.0..=1.0.
    pub contrast: f32,
    /// -1.0 (grey) ..= 1.0.
    pub saturation: f32,
    /// -1.0 (cool) ..= 1.0 (warm).
    pub temperature: f32,
    /// 0.2..=3.0, 1.0 is neutral.
    pub gamma: f32,
    pub grayscale: bool,
    pub sepia: bool,
    pub invert: bool,
}

impl Default for Adjustments {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            gamma: 1.0,
            grayscale: false,
            sepia: false,
            invert: false,
        }
    }
}

impl Adjustments {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

/// Where the last session's window stood and how its inside was laid out, in screen pixels. The next launch
/// uses it to put the picture on screen before the user interface is ready.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FirstFrame {
    /// The window's outer rectangle when not maximized: left, top, right, bottom.
    pub window: [i32; 4],
    /// What surrounds the picture area inside the window (toolbar, panels): left, top, right, bottom. The
    /// filmstrip is not counted: whether there is one depends on the folder that is opened.
    pub insets: [i32; 4],
    /// Height the filmstrip takes below the picture area when it is shown.
    #[serde(default)]
    pub filmstrip: i32,
    /// Colour behind the picture.
    pub canvas_rgb: [u8; 3],
    /// Colour of the bars around the picture area.
    pub panel_rgb: [u8; 3],
}

/// Everything persisted between runs. Unknown or missing fields fall back to defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeMode,
    pub background: Background,
    pub sort: SortKey,
    pub sort_ascending: bool,
    pub show_filmstrip: bool,
    pub show_info: bool,
    pub wrap_navigation: bool,
    pub smooth_zoom: bool,
    /// Keep zoom and position when moving to another picture (for comparing similar shots).
    pub zoom_lock: bool,
    /// Folders last used by "Copy to folder" and "Move to folder".
    pub copy_dir: Option<PathBuf>,
    pub move_dir: Option<PathBuf>,
    /// Zoom mode a newly opened image starts in (`Free` is treated as `Fit`).
    pub default_zoom: ZoomMode,
    /// Nearest-neighbour sampling plus a pixel grid when zoomed far in.
    pub pixel_grid: bool,
    pub slideshow_interval_s: f32,
    pub slideshow_shuffle: bool,
    pub slideshow_loop: bool,
    pub jpeg_quality: u8,
    pub confirm_delete: bool,
    /// Ask before Save replaces the original file.
    pub confirm_overwrite: bool,
    /// Size the decoded-image cache from the machine's memory instead of `cache_mb`.
    pub cache_auto: bool,
    /// Decoded-image cache budget in MiB.
    pub cache_mb: u32,
    /// Filmstrip thumbnail height in px.
    pub thumb_size: u32,
    /// Width of a gallery cell in points.
    pub gallery_cell: f32,
    /// The first-run question about becoming the default photo viewer has been asked.
    pub offered_default: bool,
    pub remember_window: bool,
    pub window: Option<WindowState>,
    /// Show the picture in a plain window of its own while the user interface starts up behind it.
    pub fast_first_frame: bool,
    pub first_frame: Option<FirstFrame>,
    pub recent: Vec<PathBuf>,
    /// Command id -> chords like "Ctrl+Shift+S". Overrides the default binding for that command.
    pub keybindings: BTreeMap<String, Vec<String>>,
}

pub const MAX_RECENT: usize = 15;

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            background: Background::Theme,
            sort: SortKey::Name,
            sort_ascending: true,
            show_filmstrip: true,
            show_info: false,
            wrap_navigation: true,
            smooth_zoom: true,
            zoom_lock: false,
            copy_dir: None,
            move_dir: None,
            default_zoom: ZoomMode::Fit,
            pixel_grid: true,
            slideshow_interval_s: 4.0,
            slideshow_shuffle: false,
            slideshow_loop: true,
            jpeg_quality: 92,
            confirm_delete: true,
            confirm_overwrite: true,
            cache_auto: true,
            cache_mb: 512,
            thumb_size: 72,
            gallery_cell: 168.0,
            offered_default: false,
            remember_window: true,
            window: None,
            fast_first_frame: true,
            first_frame: None,
            recent: Vec::new(),
            keybindings: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Move `path` to the front of the recent list, without duplicates, capped at `MAX_RECENT`.
    pub fn push_recent(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(MAX_RECENT);
    }
}

// ---------------------------------------------------------------- commands

/// Every user action. UI crates return these; the app executes them.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    OpenFileDialog,
    /// Pick a folder to browse: a plain folder, or a whole photo library such as a Google Photos export.
    OpenFolder,
    OpenPath(PathBuf),
    Reload,
    Next,
    Prev,
    First,
    Last,
    GoTo(usize),
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ZoomFill,
    ZoomActual,
    RotateCw,
    RotateCcw,
    FlipH,
    FlipV,
    ToggleFullscreen,
    ToggleFilmstrip,
    ToggleInfo,
    ToggleAdjust,
    TogglePixelGrid,
    ToggleSlideshow,
    ToggleAnimation,
    NextFrame,
    PrevFrame,
    Delete,
    Rename,
    /// Write the edits back to the file being viewed.
    Save,
    SaveAs,
    Undo,
    Redo,
    ToggleCrop,
    /// Scale the picture to a new pixel size.
    Resize,
    /// Thumbnail grid of the whole folder.
    ToggleGallery,
    /// Keep zoom and position when moving to another picture.
    ToggleZoomLock,
    CopyTo,
    MoveTo,
    /// Convert, resize or rename the selected pictures in one go.
    BatchConvert,
    /// Hand the picture to the Windows print window.
    Print,
    /// Put Glint in the Windows "Open with" list and open the Default apps page.
    SetAsDefault,
    /// Open the page with the latest version.
    CheckUpdates,
    /// Give the picture 0 to 5 stars (kept in an XMP sidecar file next to it).
    SetRating(u8),
    /// Move the picture into a `_Rejected` subfolder.
    Reject,
    /// Show the picture side by side with another, zoomed and panned together.
    ToggleCompare,
    CopyImage,
    CopyPath,
    Paste,
    ShowInExplorer,
    OpenWith,
    SetWallpaper,
    SetSort(SortKey),
    ToggleSortOrder,
    SetTheme(ThemeMode),
    SetBackground(Background),
    OpenSettings,
    ShowShortcuts,
    ShowAbout,
    CommandPalette,
    Quit,
}

impl Command {
    /// Every command that needs no runtime argument, in menu order. `OpenPath` and `GoTo` are excluded.
    pub fn all() -> Vec<Command> {
        use Command::*;
        vec![
            OpenFileDialog,
            OpenFolder,
            Reload,
            Save,
            SaveAs,
            Next,
            Prev,
            First,
            Last,
            ZoomIn,
            ZoomOut,
            ZoomFit,
            ZoomFill,
            ZoomActual,
            RotateCw,
            RotateCcw,
            FlipH,
            FlipV,
            ToggleCrop,
            Resize,
            Undo,
            Redo,
            ToggleFullscreen,
            ToggleGallery,
            ToggleZoomLock,
            ToggleFilmstrip,
            ToggleInfo,
            ToggleAdjust,
            TogglePixelGrid,
            ToggleSlideshow,
            ToggleAnimation,
            NextFrame,
            PrevFrame,
            CopyImage,
            CopyPath,
            Paste,
            Delete,
            Rename,
            CopyTo,
            MoveTo,
            BatchConvert,
            Print,
            SetAsDefault,
            CheckUpdates,
            Reject,
            SetRating(0),
            SetRating(1),
            SetRating(2),
            SetRating(3),
            SetRating(4),
            SetRating(5),
            ToggleCompare,
            ShowInExplorer,
            OpenWith,
            SetWallpaper,
            SetSort(SortKey::Name),
            SetSort(SortKey::Modified),
            SetSort(SortKey::Size),
            SetSort(SortKey::Type),
            ToggleSortOrder,
            SetTheme(ThemeMode::Dark),
            SetTheme(ThemeMode::Light),
            SetTheme(ThemeMode::System),
            SetBackground(Background::Theme),
            SetBackground(Background::Black),
            SetBackground(Background::White),
            SetBackground(Background::Checker),
            OpenSettings,
            ShowShortcuts,
            ShowAbout,
            CommandPalette,
            Quit,
        ]
    }

    /// Stable identifier used in the settings file.
    pub fn id(&self) -> &'static str {
        use Command::*;
        match self {
            OpenFileDialog => "open",
            OpenFolder => "open_folder",
            OpenPath(_) => "open_path",
            Reload => "reload",
            Next => "next",
            Prev => "prev",
            First => "first",
            Last => "last",
            GoTo(_) => "go_to",
            ZoomIn => "zoom_in",
            ZoomOut => "zoom_out",
            ZoomFit => "zoom_fit",
            ZoomFill => "zoom_fill",
            ZoomActual => "zoom_actual",
            RotateCw => "rotate_cw",
            RotateCcw => "rotate_ccw",
            FlipH => "flip_h",
            FlipV => "flip_v",
            ToggleFullscreen => "fullscreen",
            ToggleFilmstrip => "filmstrip",
            ToggleInfo => "info",
            ToggleAdjust => "adjust",
            TogglePixelGrid => "pixel_grid",
            ToggleSlideshow => "slideshow",
            ToggleAnimation => "animation",
            NextFrame => "next_frame",
            PrevFrame => "prev_frame",
            Delete => "delete",
            Rename => "rename",
            Save => "save",
            SaveAs => "save_as",
            Undo => "undo",
            Redo => "redo",
            ToggleCrop => "crop",
            Resize => "resize",
            ToggleGallery => "gallery",
            ToggleZoomLock => "zoom_lock",
            CopyTo => "copy_to",
            MoveTo => "move_to",
            BatchConvert => "batch",
            Print => "print",
            SetAsDefault => "set_default",
            CheckUpdates => "updates",
            Reject => "reject",
            ToggleCompare => "compare",
            SetRating(0) => "rate_0",
            SetRating(1) => "rate_1",
            SetRating(2) => "rate_2",
            SetRating(3) => "rate_3",
            SetRating(4) => "rate_4",
            SetRating(_) => "rate_5",
            CopyImage => "copy_image",
            CopyPath => "copy_path",
            Paste => "paste",
            ShowInExplorer => "show_in_explorer",
            OpenWith => "open_with",
            SetWallpaper => "set_wallpaper",
            SetSort(SortKey::Name) => "sort_name",
            SetSort(SortKey::Modified) => "sort_modified",
            SetSort(SortKey::Size) => "sort_size",
            SetSort(SortKey::Type) => "sort_type",
            ToggleSortOrder => "sort_order",
            SetTheme(ThemeMode::Dark) => "theme_dark",
            SetTheme(ThemeMode::Light) => "theme_light",
            SetTheme(ThemeMode::System) => "theme_system",
            SetBackground(Background::Theme) => "bg_theme",
            SetBackground(Background::Black) => "bg_black",
            SetBackground(Background::White) => "bg_white",
            SetBackground(Background::Checker) => "bg_checker",
            OpenSettings => "settings",
            ShowShortcuts => "shortcuts",
            ShowAbout => "about",
            CommandPalette => "palette",
            Quit => "quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Command> {
        Self::all().into_iter().find(|c| c.id() == id)
    }

    /// Human label for menus, tooltips and the command palette.
    pub fn label(&self) -> &'static str {
        use Command::*;
        match self {
            OpenFileDialog => "Open…",
            OpenFolder => "Open folder…",
            OpenPath(_) => "Open file",
            Reload => "Reload",
            Next => "Next image",
            Prev => "Previous image",
            First => "First image",
            Last => "Last image",
            GoTo(_) => "Go to image",
            ZoomIn => "Zoom in",
            ZoomOut => "Zoom out",
            ZoomFit => "Fit to window",
            ZoomFill => "Fill window",
            ZoomActual => "Actual size (100%)",
            RotateCw => "Rotate right",
            RotateCcw => "Rotate left",
            FlipH => "Flip horizontally",
            FlipV => "Flip vertically",
            ToggleFullscreen => "Full screen",
            ToggleFilmstrip => "Filmstrip",
            ToggleInfo => "Image info",
            ToggleAdjust => "Adjust colours",
            TogglePixelGrid => "Pixel grid",
            ToggleSlideshow => "Slideshow",
            ToggleAnimation => "Play / pause animation",
            NextFrame => "Next frame or page",
            PrevFrame => "Previous frame or page",
            Delete => "Delete (Recycle Bin)",
            Rename => "Rename…",
            Save => "Save",
            SaveAs => "Save as…",
            Undo => "Undo",
            Redo => "Redo",
            ToggleCrop => "Crop",
            Resize => "Resize…",
            ToggleGallery => "Gallery",
            ToggleZoomLock => "Keep zoom between pictures",
            CopyTo => "Copy to folder…",
            MoveTo => "Move to folder…",
            BatchConvert => "Convert or resize…",
            Print => "Print…",
            SetAsDefault => "Make Glint the default photo viewer…",
            CheckUpdates => "Check for updates…",
            Reject => "Reject (move to _Rejected)",
            ToggleCompare => "Compare side by side",
            SetRating(0) => "Rating: none",
            SetRating(1) => "Rating: 1 star",
            SetRating(2) => "Rating: 2 stars",
            SetRating(3) => "Rating: 3 stars",
            SetRating(4) => "Rating: 4 stars",
            SetRating(_) => "Rating: 5 stars",
            CopyImage => "Copy image",
            CopyPath => "Copy path",
            Paste => "Paste image",
            ShowInExplorer => "Show in Explorer",
            OpenWith => "Open with…",
            SetWallpaper => "Set as desktop background",
            SetSort(SortKey::Name) => "Sort by name",
            SetSort(SortKey::Modified) => "Sort by date modified",
            SetSort(SortKey::Size) => "Sort by size",
            SetSort(SortKey::Type) => "Sort by type",
            ToggleSortOrder => "Reverse sort order",
            SetTheme(ThemeMode::Dark) => "Theme: dark",
            SetTheme(ThemeMode::Light) => "Theme: light",
            SetTheme(ThemeMode::System) => "Theme: follow Windows",
            SetBackground(Background::Theme) => "Background: theme",
            SetBackground(Background::Black) => "Background: black",
            SetBackground(Background::White) => "Background: white",
            SetBackground(Background::Checker) => "Background: checkerboard",
            OpenSettings => "Settings…",
            ShowShortcuts => "Keyboard shortcuts",
            ShowAbout => "About Glint",
            CommandPalette => "Command palette",
            Quit => "Quit",
        }
    }

    /// Section heading for the shortcuts list.
    pub fn group(&self) -> &'static str {
        use Command::*;
        match self {
            OpenFileDialog | OpenFolder | OpenPath(_) | Reload | Save | SaveAs | CopyTo | MoveTo | BatchConvert | Print | Delete | Rename | ShowInExplorer
            | OpenWith | SetWallpaper => "File",
            Next | Prev | First | Last | GoTo(_) | ToggleSlideshow | SetSort(_) | ToggleSortOrder | SetRating(_) | Reject => "Browse",
            ZoomIn | ZoomOut | ZoomFit | ZoomFill | ZoomActual | ToggleFullscreen | ToggleFilmstrip | ToggleInfo
            | TogglePixelGrid | ToggleGallery | ToggleZoomLock | ToggleCompare | SetTheme(_) | SetBackground(_) => "View",
            RotateCw | RotateCcw | FlipH | FlipV | ToggleCrop | Resize | Undo | Redo | ToggleAdjust | CopyImage | CopyPath
            | Paste => "Image",
            ToggleAnimation | NextFrame | PrevFrame => "Animation and pages",
            OpenSettings | ShowShortcuts | ShowAbout | CommandPalette | SetAsDefault | CheckUpdates | Quit => "App",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_are_unique() {
        let all = Command::all();
        let mut ids: Vec<_> = all.iter().map(|c| c.id()).collect();
        for c in &all {
            assert_eq!(Command::from_id(c.id()).as_ref(), Some(c));
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
    }

    #[test]
    fn fit_never_enlarges_and_centres() {
        let v = View::new(ZoomMode::Fit, [100.0, 50.0], [800.0, 600.0]);
        assert_eq!(v.zoom, 1.0);
        assert_eq!(v.image_rect([100.0, 50.0], [800.0, 600.0]), [350.0, 275.0, 100.0, 50.0]);
        let v = View::new(ZoomMode::Fit, [4000.0, 2000.0], [800.0, 600.0]);
        assert!((v.zoom - 0.2).abs() < 1e-6);
    }

    #[test]
    fn zoom_about_keeps_anchor_fixed() {
        let (img, vp) = ([4000.0, 3000.0], [800.0, 600.0]);
        let mut v = View::new(ZoomMode::Actual, img, vp);
        let p = [200.0, 150.0];
        let before = v.screen_to_image(p, vp);
        v.zoom_about(2.0, p, img, vp);
        let after = v.screen_to_image(p, vp);
        assert!((before[0] - after[0]).abs() < 0.01 && (before[1] - after[1]).abs() < 0.01);
        assert_eq!(v.mode, ZoomMode::Free);
    }

    #[test]
    fn pan_is_clamped_to_edges() {
        let (img, vp) = ([2000.0, 2000.0], [500.0, 500.0]);
        let mut v = View::new(ZoomMode::Actual, img, vp);
        v.pan_screen([1e6, 1e6], img, vp);
        assert_eq!(v.image_rect(img, vp)[0], 0.0);
        v.pan_screen([-1e6, -1e6], img, vp);
        assert_eq!(v.image_rect(img, vp)[0], -1500.0);
    }

    #[test]
    fn settings_tolerate_partial_json() {
        let s: Settings = serde_json::from_str(r#"{"theme":"Light","nonsense":1}"#).unwrap();
        assert_eq!(s.theme, ThemeMode::Light);
        assert_eq!(s.cache_mb, Settings::default().cache_mb);
    }
}
