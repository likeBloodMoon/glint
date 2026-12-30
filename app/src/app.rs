use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use egui::{TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};

use glint_anim::{Animation, Player};
use glint_cache::LruCache;
use crate::native::Stage;
use glint_core::{Adjustments, Command, ImageData, ImageFormat, Rotation, Settings, ThemeMode, View, WindowState, ZoomMode};
use glint_decode::DecodeOptions;
use glint_edit::SaveFormat;
use glint_folder::{Listing, Watcher};
use glint_keymap::Keymap;
use glint_loader::{Loader, Priority};
use glint_resize::Filter;
use glint_settings::Autosave;
use glint_slideshow::{Crossfade, Slideshow};
use glint_thumbs::ThumbCache;
use glint_ui_canvas::{Canvas, CanvasImage, CanvasParams};
use glint_ui_compare::{Compare, CompareParams, Pane};
use glint_ui_crop::CropState;
use glint_ui_dialogs::{
    BatchDialog, BatchResult, Choice, Confirm, ConfirmSpec, RenameDialog, RenameResult, ResizeDialog, ResizeResult, ToastKind,
    Toasts,
};
use glint_ui_filmstrip::Filmstrip;
use glint_ui_gallery::Gallery;
use glint_ui_palette::{Palette, PaletteItem};
use glint_ui_toolbar::{AutoHide, ToolbarState};

/// Longest side of generated thumbnails, in pixels.
const THUMB_PX: u32 = 256;
/// Above this many pixels, edits are shown on a reduced copy first and refined in the background.
const PREVIEW_PIXELS: usize = 6_000_000;
const PREVIEW_SIDE: u32 = 2560;
/// Zoom at which the texture switches to nearest-neighbour sampling.
const NEAREST_ZOOM: f32 = 3.0;
/// Animations above this many decoded bytes keep only the visible frame on the GPU.
const FRAME_TEXTURE_BUDGET: usize = 256 << 20;
/// Picture-area size assumed for the file opened at start-up, before the window exists.
const FIT_SIDE_DEFAULT: u32 = 2560;
/// How long an image must rest on screen before its full-resolution texture is uploaded.
const FULL_TEXTURE_DELAY: Duration = Duration::from_millis(250);
/// JPEGs with at least this many pixels are first decoded at about screen size.
const LITE_MIN_PIXELS: u64 = 16_000_000;
/// How long a picture opened at screen size rests on screen before its full size is decoded.
const LITE_UPGRADE_DELAY: Duration = Duration::from_millis(400);
/// Cached thumbnail textures, in bytes.
const THUMB_BUDGET: usize = 192 << 20;

struct Shared {
    thumbs: ThumbCache,
    max_side: AtomicU32,
    /// Smallest embedded preview (longest side, px) that is sharp enough for the filmstrip.
    thumb_need: AtomicU32,
    /// Longest side of the window's picture area in physical pixels, rounded up. Bigger images get a
    /// display copy of this size, so the texture uploaded when they appear is small.
    fit_side: AtomicU32,
    /// The same side as it is, not rounded: decides how small a big photo may be decoded at first.
    view_side: AtomicU32,
    /// Instant stand-ins for the image being opened, sent before its full decode starts.
    preview_tx: mpsc::Sender<PreviewMsg>,
    ctx: egui::Context,
    /// Album names of each photo of the Google Photos export being browsed.
    albums: std::sync::Mutex<Arc<HashMap<PathBuf, String>>>,
    /// Pictures that must be decoded at full size, not at screen size.
    full_wanted: std::sync::Mutex<HashSet<PathBuf>>,
}

/// What a worker knows about an image within a millisecond or two of being asked for it.
struct PreviewMsg {
    path: PathBuf,
    /// Upright full-resolution size.
    size: [u32; 2],
    /// The camera's embedded preview, when the file has one.
    color: Option<egui::ColorImage>,
}

/// A blurry stand-in shown while the real pixels decode.
struct Preview {
    path: PathBuf,
    tex: TextureHandle,
    size: [u32; 2],
}

/// Column names of the launch benchmark file; the stage columns follow `native::STAGES`.
const BENCH_HEADER: &str = "file,width,height,window_ms,preview_ms,picture_ms,decode_ms,main_ms,first_window_ms,first_photo_ms,first_shown_ms,graphics_ms,ready_ms,frame1_ms,listed_ms,frame2_ms\n";

/// How long the first frame waits for the picture the app was launched with when the first-frame window is
/// showing it already. The picture is sent right after it is drawn there, so this is a safety net.
const HANDOVER_WAIT: Duration = Duration::from_millis(200);

/// The file named on the command line starts decoding before the window exists.
pub struct Early {
    path: PathBuf,
    rx: mpsc::Receiver<(Job, f32)>,
}

impl Early {
    pub fn start(args: &glint_cli::Args) -> Option<Self> {
        let glint_cli::Start::File(path) = glint_cli::start_target(&args.paths) else { return None };
        if glint_archive::is_archive(&path) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        let file = path.clone();
        // No window yet: a picture area as long as the screen is the most the first frame can need.
        let screen = crate::native::screen_long_side().unwrap_or(FIT_SIDE_DEFAULT);
        let sides = ((screen.div_ceil(256) * 256).clamp(1024, 4096), screen);
        std::thread::spawn(move || {
            let started = Instant::now();
            let job = catch_unwind(|| {
                let meta = glint_meta::read_metadata(&file).unwrap_or_default();
                full_job(&file, 16384, sides, &meta, None, true)
            })
            .unwrap_or_else(|_| Job::Failed("the decoder crashed on this file".to_owned()));
            if let Job::Full(full) = &job {
                // The picture can be on screen before the user interface exists.
                if !full.animated {
                    let (w, h) = full.original_size;
                    crate::first::offer([w, h], full.fit.as_ref().unwrap_or(&full.color), full.image.is_none());
                }
            }
            let _ = tx.send((job, started.elapsed().as_secs_f32() * 1000.0));
        });
        Some(Self { path, rx })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The window title this picture will get.
    pub fn title(&self) -> String {
        format!("{} - Glint", file_name(&self.path))
    }
}

struct Full {
    /// Straight-alpha pixels, kept only for images with transparency. Opaque images share `color`.
    image: Option<Arc<ImageData>>,
    color: Arc<egui::ColorImage>,
    /// Screen-sized copy of a big image: the texture that is uploaded first.
    fit: Option<egui::ColorImage>,
    /// Size of the decoded pixels (may be smaller than `original_size`).
    size: (u32, u32),
    format: ImageFormat,
    original_size: (u32, u32),
    animated: bool,
    rows: Vec<(String, String)>,
    gps: Option<(f64, f64)>,
    /// Name of the embedded colour profile when it is not plain sRGB.
    profile: Option<String>,
    /// The pixels were converted from that profile to sRGB.
    converted: bool,
    /// Pages in the file (1 for everything but a multi-page TIFF).
    pages: usize,
    /// Decoded at about screen size on purpose; the full size is one more decode away.
    lite: bool,
}

enum Job {
    Full(Box<Full>),
    Thumb(egui::ColorImage),
    Failed(String),
}

/// Results of work done on short-lived background threads.
enum Done {
    /// `saved` is the edit a Save baked into `written`, so it can be cleared from the picture.
    Task { result: glint_core::Result<()>, ok: String, written: Option<PathBuf>, saved: Option<Edit> },
    /// The first `moved` of `paths` are in `dir` now.
    /// `landed` pairs each file that moved with where it is now; `asked` counts the pictures the user chose.
    Moved { paths: Vec<PathBuf>, landed: Vec<(PathBuf, PathBuf)>, asked: usize, failed: Option<String>, dir: PathBuf, rejected: bool },
    /// Something the user should know that is neither a success nor a failure of the job itself.
    Note(String),
    /// Rejected files were put back where they came from.
    Restored { count: usize, failed: Option<String> },
    /// A batch conversion ended (finished or stopped).
    Batch { report: glint_batch::Report, total: usize },
    /// The first page of an archive is on disk.
    ArchivePage(PathBuf),
    /// An archive is fully unpacked, or could not be.
    Archive { name: String, result: Result<glint_archive::Unpacked, String> },
    Anim { path: PathBuf, anim: Option<Animation> },
    /// What unpacking a Google Photos export would involve.
    TakeoutPlan(Result<glint_takeout::ImportPlan, String>),
    /// A Google Photos export was unpacked (or the unpacking stopped).
    TakeoutImported(Result<glint_takeout::ImportReport, String>),
    /// A Google Photos export was read from disk.
    Library { result: Result<glint_takeout::Library, String>, dir: PathBuf },
    /// Another page of the file on screen was decoded.
    Page { path: PathBuf, page: usize, result: Result<Box<Full>, String>, ms: f32 },
    Edit { generation: u64, path: Option<PathBuf>, image: ImageData, color: egui::ColorImage },
}

/// RGBA8 to egui's premultiplied pixels. This runs for every image shown, so it is one memcpy plus a
/// threaded pass that only touches translucent pixels, and the buffer is handed to egui without a re-copy.
fn color_image(img: &ImageData) -> egui::ColorImage {
    color_image_hint(img, false)
}

/// `opaque` skips the alpha pass for formats that cannot carry transparency.
fn color_image_hint(img: &ImageData, opaque: bool) -> egui::ColorImage {
    if img.is_empty() {
        return egui::ColorImage::new([1, 1], egui::Color32::TRANSPARENT);
    }
    let size = [img.width as usize, img.height as usize];
    let mut bytes = Vec::<u8>::with_capacity(img.pixels.len());
    bytes.extend_from_slice(&img.pixels);
    if !opaque {
        premultiply(&mut bytes);
    }
    match bytemuck::allocation::try_cast_vec::<u8, egui::Color32>(bytes) {
        Ok(pixels) => egui::ColorImage { size, pixels },
        Err((_, bytes)) => egui::ColorImage::from_rgba_premultiplied(size, &bytes),
    }
}

fn any_translucent(bytes: &[u8]) -> bool {
    let scan = |chunk: &[u8]| chunk.chunks_exact(4).any(|p| p[3] != 255);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if threads < 2 || bytes.len() < 8 << 20 {
        return scan(bytes);
    }
    let per = (bytes.len() / 4).div_ceil(threads) * 4;
    std::thread::scope(|scope| {
        let workers: Vec<_> = bytes.chunks(per).map(|chunk| scope.spawn(move || scan(chunk))).collect();
        workers.into_iter().any(|w| w.join().unwrap_or(true))
    })
}

fn premultiply(bytes: &mut [u8]) {
    fn pass(chunk: &mut [u8]) {
        for p in chunk.chunks_exact_mut(4) {
            match p[3] {
                255 => {}
                0 => p.copy_from_slice(&[0; 4]),
                a => p.copy_from_slice(&egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], a).to_array()),
            }
        }
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    if threads < 2 || bytes.len() < 8 << 20 {
        return pass(bytes);
    }
    let per = (bytes.len() / 4).div_ceil(threads) * 4;
    std::thread::scope(|scope| {
        for chunk in bytes.chunks_mut(per) {
            scope.spawn(move || pass(chunk));
        }
    });
}

/// Like `color_image`, but never larger than the GPU accepts (egui's backend asserts on oversize textures).
fn gpu_image(img: &ImageData, max_side: u32) -> egui::ColorImage {
    if img.width.max(img.height) > max_side {
        if let Some(small) = glint_resize::downscale_to_fit(img, max_side, Filter::Bilinear) {
            return color_image(&small);
        }
    }
    color_image(img)
}

/// Half-size copy of RGBA pixels, averaging 2x2 blocks (an odd last row or column is dropped). Plain
/// integer sums over bands on all cores: about ten times faster than a general resampler, which matters
/// because this runs before a big picture can appear.
fn halve_rgba(src: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = (w / 2, h / 2);
    let mut out = vec![0u8; ow * oh * 4];
    if ow == 0 || oh == 0 {
        return (out, ow, oh);
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let band_rows = oh.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for (band, chunk) in out.chunks_mut(band_rows * ow * 4).enumerate() {
            scope.spawn(move || {
                for (i, row) in chunk.chunks_exact_mut(ow * 4).enumerate() {
                    let y = (band * band_rows + i) * 2;
                    let top = &src[y * w * 4..][..ow * 8];
                    let bottom = &src[(y + 1) * w * 4..][..ow * 8];
                    for ((o, t), b) in row.chunks_exact_mut(4).zip(top.chunks_exact(8)).zip(bottom.chunks_exact(8)) {
                        for c in 0..4 {
                            o[c] = ((u16::from(t[c]) + u16::from(t[c + 4]) + u16::from(b[c]) + u16::from(b[c + 4]) + 2) >> 2) as u8;
                        }
                    }
                }
            });
        }
    });
    (out, ow, oh)
}

/// A display copy of `color` (premultiplied pixels) for a picture area `fit_side` pixels long: the image
/// halved as often as it can be without dropping below that size, so it is never less sharp than the
/// screen. `None` when not even one halving fits.
fn fit_image(color: &egui::ColorImage, fit_side: u32) -> Option<egui::ColorImage> {
    let (w, h) = (color.size[0], color.size[1]);
    let fit = fit_side as usize;
    if fit == 0 || w.max(h) / 2 < fit || w < 2 || h < 2 {
        return None;
    }
    let (mut bytes, mut w, mut h) = halve_rgba(bytemuck::cast_slice(&color.pixels), w, h);
    while w.max(h) / 2 >= fit && w >= 2 && h >= 2 {
        (bytes, w, h) = halve_rgba(&bytes, w, h);
    }
    let size = [w, h];
    Some(match bytemuck::allocation::try_cast_vec::<u8, egui::Color32>(bytes) {
        Ok(pixels) => egui::ColorImage { size, pixels },
        Err((_, bytes)) => egui::ColorImage::from_rgba_premultiplied(size, &bytes),
    })
}

fn tex_options(nearest: bool) -> TextureOptions {
    TextureOptions {
        magnification: if nearest { TextureFilter::Nearest } else { TextureFilter::Linear },
        minification: TextureFilter::Linear,
        wrap_mode: TextureWrapMode::ClampToEdge,
        mipmap_mode: Some(TextureFilter::Linear),
    }
}

/// Change a texture's sampling without re-uploading it: a one-pixel partial update carries the new options.
fn set_filter(tex: &mut TextureHandle, corner: egui::Color32, nearest: bool) {
    let pixel = egui::ColorImage::new([1, 1], corner);
    tex.set_partial([0, 0], pixel, tex_options(nearest));
}

/// Runs on a loader thread. A decoder panic on a hostile file becomes an ordinary failure.
fn work(path: &Path, priority: Priority, shared: &Shared) -> Job {
    catch_unwind(AssertUnwindSafe(|| decode_job(path, priority, shared)))
        .unwrap_or_else(|_| Job::Failed("the decoder crashed on this file".to_owned()))
}

fn decode_job(path: &Path, priority: Priority, shared: &Shared) -> Job {
    if priority == Priority::Thumbnail {
        if let Some(thumb) = glint_thumbs::embedded_thumbnail(path, shared.thumb_need.load(Ordering::Relaxed)) {
            return Job::Thumb(color_image(&thumb));
        }
        if let Some(thumb) = shared.thumbs.get(path, THUMB_PX) {
            return Job::Thumb(color_image(&thumb));
        }
        let opts = DecodeOptions { max_dimension: Some(THUMB_PX * 4), ..Default::default() };
        return match glint_decode::decode_file(path, &opts) {
            Ok(d) => {
                let thumb = glint_thumbs::make_thumbnail(&d.image, THUMB_PX);
                let _ = shared.thumbs.put(path, THUMB_PX, &thumb);
                Job::Thumb(color_image(&thumb))
            }
            Err(e) => Job::Failed(e.to_string()),
        };
    }
    let started = Instant::now();
    let meta = glint_meta::read_metadata(path).unwrap_or_default();
    if priority == Priority::Current {
        send_preview(path, &meta, shared);
    }
    let prepared = started.elapsed();
    let albums = shared.albums.lock().ok().and_then(|map| map.get(path).cloned());
    let lite = !shared.full_wanted.lock().is_ok_and(|wanted| wanted.contains(path));
    let max_side = shared.max_side.load(Ordering::Relaxed);
    let sides = (shared.fit_side.load(Ordering::Relaxed), shared.view_side.load(Ordering::Relaxed));
    let job = full_job(path, max_side, sides, &meta, albums, lite);
    if tracing() {
        let ms = |d: Duration| d.as_secs_f32() * 1000.0;
        eprintln!("[glint] {} ({priority:?}): details and preview {:.0} ms, whole job {:.0} ms", file_name(path), ms(prepared), ms(started.elapsed()));
    }
    job
}

/// `GLINT_TRACE=1` prints timings to stderr.
fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GLINT_TRACE").is_some())
}

/// Tell the UI how big the image is and hand it the camera's embedded preview, so something is on
/// screen while the real decode runs.
fn send_preview(path: &Path, meta: &glint_meta::Metadata, shared: &Shared) {
    let Ok((w, h, _)) = glint_decode::upright_size(path, meta.orientation) else { return };
    let size = [w, h];
    let color = glint_thumbs::embedded_thumbnail(path, 64)
        .or_else(|| glint_decode::raw_thumbnail(path, 160))
        .map(|t| color_image_hint(&t, true));
    if shared.preview_tx.send(PreviewMsg { path: path.to_path_buf(), size, color }).is_ok() {
        shared.ctx.request_repaint();
    }
}

/// `GLINT_TEST_STAY_SMALL=1` keeps a picture at its screen-size decode until the user zooms in, so tests
/// can edit and save in that state.
fn stays_small() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("GLINT_TEST_STAY_SMALL").is_some())
}

/// The side to decode a big JPEG down to for its first appearance, or None to decode it whole: the picture
/// at a half or a quarter of its size, whichever is the smallest that still fills the window. Exact halves
/// and quarters are what the decoder averages down to directly, with no second pass.
fn lite_side(path: &Path, meta: &glint_meta::Metadata, view_side: u32, max_side: u32) -> Option<u32> {
    let (w, h, format) = glint_decode::upright_size(path, meta.orientation).ok()?;
    (format == ImageFormat::Jpeg).then(|| reduced_side((w, h), view_side.clamp(1024, max_side.max(1024))))?
}

/// The long side to decode a `w` x `h` picture at when the picture area is `need` pixels long: a quarter or
/// half of the picture, whichever is the smallest that still fills the area. `None` for pictures that are
/// too small to gain from it or that the area needs at more than half their size.
fn reduced_side((w, h): (u32, u32), need: u32) -> Option<u32> {
    if u64::from(w) * u64::from(h) < LITE_MIN_PIXELS {
        return None;
    }
    [4, 2].into_iter().map(|k| w.max(h) / k).find(|&side| side >= need)
}

/// Puts a copy of `from` in the place of `to`, whole or not at all: the copy is written beside `to` and
/// swapped in once it is complete. When that fails (a full disk, a locked file) `to` is as it was.
fn replace_with_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".glint-tmp");
    let tmp = to.with_file_name(name);
    let swapped = std::fs::copy(from, &tmp).and_then(|_| std::fs::rename(&tmp, to));
    if swapped.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    swapped
}

/// Moves the file `is` back to where it `was`, under the name it had there. Only when something else has
/// taken that name since does it get a numbered one.
fn put_back(is: &Path, was: &Path) -> glint_core::Result<PathBuf> {
    if was.exists() {
        return glint_fileops::move_to(is, was.parent().unwrap_or(Path::new(".")));
    }
    std::fs::rename(is, was)?;
    // The folder the reject made is only removed when nothing else is left in it.
    if let Some(folder) = is.parent().filter(|dir| dir.file_name().is_some_and(|name| name == "_Rejected")) {
        let _ = std::fs::remove_dir(folder);
    }
    Ok(was.to_path_buf())
}

/// Where each file of the list `before` is in the list `now`; `None` for one that left.
fn moved_to<'a>(before: &[PathBuf], now: impl Iterator<Item = &'a Path>) -> Vec<Option<usize>> {
    let now: HashMap<&Path, usize> = now.enumerate().map(|(i, path)| (path, i)).collect();
    before.iter().map(|path| now.get(path.as_path()).copied()).collect()
}

/// The Google Photos details file of a picture, in whatever folder it lies; `None` unless it reads as one.
fn details_file(path: &Path) -> Option<PathBuf> {
    glint_takeout::sidecar_for(path).filter(|file| glint_takeout::read_details(file).is_ok())
}

/// A path that named `old` names `new` from now on.
fn repoint(path: &mut PathBuf, old: &Path, new: &Path) {
    if path == old {
        *path = new.to_path_buf();
    }
}

/// The file types of the save window, with the type of `ext` first so that it is the one offered.
fn save_types(ext: &str) -> Vec<(&'static str, &'static [&'static str])> {
    let mut types = SaveFormat::all().to_vec();
    if let Some(at) = types.iter().position(|(_, extensions)| extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))) {
        let own = types.remove(at);
        types.insert(0, own);
    }
    types
}

/// What was at `old` in `map` is at `new` from now on.
fn rekey<V>(map: &RefCell<HashMap<PathBuf, V>>, old: &Path, new: &Path) {
    let moved = map.borrow_mut().remove(old);
    if let Some(value) = moved {
        map.borrow_mut().insert(new.to_path_buf(), value);
    }
}

fn full_job(
    path: &Path,
    max_side: u32,
    (fit_side, view_side): (u32, u32),
    meta: &glint_meta::Metadata,
    albums: Option<String>,
    lite: bool,
) -> Job {
    let reduce_to = if lite { lite_side(path, meta, view_side, max_side) } else { None };
    let opts = DecodeOptions { max_dimension: Some(reduce_to.unwrap_or(max_side)), ..Default::default() };
    let started = Instant::now();
    let decoded = glint_decode::decode_file(path, &opts);
    let how = glint_decode::how_decoded();
    if tracing() {
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        let aim = reduce_to.map_or_else(|| "full size".to_owned(), |side| format!("down to {side} px"));
        eprintln!("[glint] {}: read {:.0} ms, decode {:.0} ms ({}; {aim})", file_name(path), how.read_ms, ms - how.read_ms, how.route);
    }
    match decoded {
        Ok(d) => {
            let can_animate = matches!(d.format, ImageFormat::Gif | ImageFormat::Png | ImageFormat::WebP);
            let (profile, converted) = (d.profile.clone(), d.converted);
            let size = d.image.size();
            let never_clear = matches!(d.format, ImageFormat::Jpeg | ImageFormat::Raw);
            // RAW files are TIFF containers too, so the name has to agree before the pages are counted.
            let paged = d.format == ImageFormat::Tiff && ImageFormat::from_path(path) == ImageFormat::Tiff;
            let pages = if paged { glint_pages::count_file(path) } else { 1 };
            let mut rows = glint_meta::summary_rows(meta);
            if pages > 1 {
                rows.push(("Pages".to_owned(), pages.to_string()));
            }
            // Where the time went, for pictures that open slowly.
            let read = format!("file read in {:.0} ms", how.read_ms);
            let decoder = if how.route.is_empty() { read } else { format!("{}, {read}", how.route) };
            rows.push(("Loading".to_owned(), decoder));
            // A picture from a Google Photos export has a small file next to it with what Google knew.
            let mut gps = meta.gps;
            if let Some(details) = glint_takeout::details_for(path) {
                gps = gps.or(details.location);
                google_rows(&mut rows, &details, albums.or_else(|| folder_name(path)));
            }
            let (image, color, fit) = pack(d.image, never_clear, fit_side);
            Job::Full(Box::new(Full {
                image,
                color: Arc::new(color),
                fit,
                size,
                format: d.format,
                original_size: d.original_size,
                animated: can_animate && glint_anim::is_animated(path),
                rows,
                gps,
                profile,
                converted,
                pages,
                lite: reduce_to.is_some() && size != d.original_size,
            }))
        }
        Err(e) => Job::Failed(e.to_string()),
    }
}

/// What Google Photos knew about a picture, for the info panel.
fn google_rows(rows: &mut Vec<(String, String)>, details: &glint_takeout::Details, albums: Option<String>) {
    // The camera's own date, when the file has one, is already listed and is in local time.
    let dated = rows.iter().any(|(label, _)| label == "Taken");
    let mut push = |label: &str, text: String| rows.push((label.to_owned(), text));
    if let Some(text) = details.taken.filter(|_| !dated).and_then(utc_text) {
        push("Taken", text);
    }
    if let Some(text) = &details.description {
        push("Description", text.clone());
    }
    if !details.people.is_empty() {
        push("People", details.people.join(", "));
    }
    if let Some(albums) = albums {
        push("Album", albums);
    }
    if details.favorite {
        push("Favourite", "Yes".to_owned());
    }
    push("From", "Google Photos export".to_owned());
}

fn folder_name(path: &Path) -> Option<String> {
    Some(path.parent()?.file_name()?.to_string_lossy().into_owned())
}

/// A point in time as "2025-06-14 10:15 UTC".
fn utc_text(time: SystemTime) -> Option<String> {
    let (year, month, day, rest) = utc_date(time)?;
    Some(format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3_600, rest % 3_600 / 60))
}

/// Year, month, day and the seconds into that day, in UTC.
fn utc_date(time: SystemTime) -> Option<(i64, i64, i64, i64)> {
    let secs = i64::try_from(time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs()).ok()?;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Days since 1970 to a calendar date (proleptic Gregorian), counted from 1 March of year 0.
    let z = days + 719_468;
    let (era, day_of_era) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    Some((year, month, day, rest))
}

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// "1 photo", "26 photos".
fn counted(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

/// "7.4 GB", "512 MB": sizes as people say them.
fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{:.0} MB", mb.max(1.0))
    }
}

/// Decoded pixels in the forms the viewer keeps: a straight-alpha copy (only for pictures with
/// transparency), the texture data, and a screen-sized copy of a big picture.
fn pack(image: ImageData, never_clear: bool, fit_side: u32) -> (Option<Arc<ImageData>>, egui::ColorImage, Option<egui::ColorImage>) {
    let size = image.size();
    let opaque = !image.is_empty() && (never_clear || !any_translucent(&image.pixels));
    // An opaque image needs no premultiplying, so the decoder's buffer itself becomes the texture
    // data: no second 100 MB buffer, no copy. Images with transparency keep both forms.
    let (image, color) = if opaque {
        match bytemuck::allocation::try_cast_vec::<u8, egui::Color32>(image.pixels) {
            Ok(pixels) => (None, egui::ColorImage { size: [size.0 as usize, size.1 as usize], pixels }),
            Err((_, pixels)) => {
                let image = ImageData { width: size.0, height: size.1, pixels };
                (Some(Arc::new(image.clone())), color_image_hint(&image, true))
            }
        }
    } else {
        let color = color_image(&image);
        (Some(Arc::new(image)), color)
    };
    let fit = fit_image(&color, fit_side);
    (image, color, fit)
}

/// One page of a multi-page file, ready for upload. The file's own details stay with the caller.
fn page_job(path: &Path, page: usize, max_side: u32, fit_side: u32) -> Result<Box<Full>, String> {
    let mut image = glint_pages::decode_file(path, page).map_err(|e| e.to_string())?;
    if let Some(small) = glint_resize::downscale_to_fit(&image, max_side, glint_resize::Filter::Box) {
        image = small;
    }
    let size = image.size();
    let (image, color, fit) = pack(image, false, fit_side);
    Ok(Box::new(Full {
        image,
        color: Arc::new(color),
        fit,
        size,
        format: ImageFormat::Tiff,
        original_size: size,
        animated: false,
        rows: Vec::new(),
        gps: None,
        profile: None,
        converted: false,
        pages: 1,
        lite: false,
    }))
}

/// A decoded image plus its GPU texture, as kept in the cache.
#[derive(Clone)]
struct Slot {
    /// What is drawn first: the whole image, or a screen-sized copy of a big one.
    tex: TextureHandle,
    /// Width of `tex` relative to the image; below 1 when `tex` is a reduced copy.
    tex_scale: f32,
    /// Full-resolution texture of a big image. It exists only while the image is on screen and was needed,
    /// so at most one of these 100 MB uploads is alive.
    full: Rc<RefCell<Option<TextureHandle>>>,
    /// Sampling of the texture used when zoomed in (`full` for a big image, else `tex`).
    nearest: Rc<Cell<bool>>,
    /// Memory this slot holds: CPU pixels plus `tex`.
    bytes: usize,
    pixels: Rc<Pixels>,
    /// Size of the decoded pixels (smaller than `original_size` when shrunk to fit the GPU).
    size: (u32, u32),
    format: ImageFormat,
    original_size: (u32, u32),
    decode_ms: f32,
    rows: Arc<Vec<(String, String)>>,
    gps: Option<(f64, f64)>,
    animated: bool,
    /// The pixels were converted to sRGB from the file's own colour profile.
    converted: bool,
    /// Pages in the file (1 for everything but a multi-page TIFF).
    pages: usize,
    /// Decoded at about screen size on purpose; the full size is one more decode away.
    lite: bool,
    /// Width of the decoded pixels relative to the picture in the file; below 1 for a reduced decode.
    scale: f32,
}

/// CPU-side pixels of a decoded image. For opaque images they start out as the very buffer the texture was
/// uploaded from and are only turned into an `ImageData` when something needs them (edit, copy, save,
/// histogram), usually without copying.
struct Pixels {
    color: RefCell<Option<Arc<egui::ColorImage>>>,
    image: OnceCell<Arc<ImageData>>,
    size: (u32, u32),
}

impl Drop for Pixels {
    /// The buffers go back to the decoder for the next picture: a fresh one of this size costs tens of
    /// milliseconds in page faults.
    fn drop(&mut self) {
        if let Some(Ok(color)) = self.color.get_mut().take().map(Arc::try_unwrap) {
            if let Ok(bytes) = bytemuck::allocation::try_cast_vec::<egui::Color32, u8>(color.pixels) {
                glint_decode::recycle(bytes);
            }
        }
        if let Some(Ok(image)) = self.image.take().map(Arc::try_unwrap) {
            glint_decode::recycle(image.pixels);
        }
    }
}

impl Pixels {
    fn shared(color: Arc<egui::ColorImage>, size: (u32, u32)) -> Self {
        Self { color: RefCell::new(Some(color)), image: OnceCell::new(), size }
    }

    fn owned(image: Arc<ImageData>) -> Self {
        let size = image.size();
        Self { color: RefCell::new(None), image: OnceCell::from(image), size }
    }

    /// Straight-alpha pixels plus their premultiplied form, kept for a later full-resolution upload.
    fn both(image: Arc<ImageData>, color: Arc<egui::ColorImage>) -> Self {
        let size = image.size();
        Self { color: RefCell::new(Some(color)), image: OnceCell::from(image), size }
    }

    /// The pixels as a texture upload wants them. Free while nothing has asked for an `ImageData` yet.
    fn for_upload(&self) -> Arc<egui::ColorImage> {
        if let Some(color) = self.color.borrow().as_ref() {
            return color.clone();
        }
        Arc::new(color_image(&self.get()))
    }

    fn get(&self) -> Arc<ImageData> {
        let image = self.image.get_or_init(|| {
            let (w, h) = self.size;
            let bytes = match self.color.borrow_mut().take() {
                // egui drops its reference once the texture is on the GPU; then the buffer is ours alone.
                Some(color) => match Arc::try_unwrap(color) {
                    Ok(color) => bytemuck::allocation::try_cast_vec::<egui::Color32, u8>(color.pixels)
                        .unwrap_or_else(|(_, pixels)| bytemuck::cast_slice(&pixels).to_vec()),
                    Err(color) => bytemuck::cast_slice::<egui::Color32, u8>(&color.pixels).to_vec(),
                },
                None => Vec::new(),
            };
            Arc::new(ImageData::from_rgba(w, h, bytes).unwrap_or_else(|_| ImageData::new(w, h)))
        });
        image.clone()
    }

    /// Top-left pixel as the texture holds it.
    fn corner(&self) -> egui::Color32 {
        if let Some(p) = self.color.borrow().as_ref().and_then(|c| c.pixels.first().copied()) {
            return p;
        }
        match self.image.get().filter(|i| !i.is_empty()).map(|i| i.pixel(0, 0)) {
            Some(p) => egui::Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]),
            None => egui::Color32::TRANSPARENT,
        }
    }
}

impl Slot {
    fn image(&self) -> Arc<ImageData> {
        self.pixels.get()
    }

    fn bytes(&self) -> usize {
        self.bytes
    }

    /// The texture to draw at `zoom` (screen pixels per image pixel): the display copy is as sharp as the
    /// screen can show until the zoom passes its scale.
    fn texture(&self, zoom: f32) -> TextureHandle {
        if zoom > self.tex_scale * self.scale * 1.001 {
            if let Some(full) = self.full.borrow().as_ref() {
                return full.clone();
            }
        }
        self.tex.clone()
    }

    /// Upload the full-resolution texture now if `zoom` shows more detail than the display copy holds.
    fn need_full(&self, ctx: &egui::Context, zoom: f32, nearest: bool) {
        if self.tex_scale < 1.0 && zoom > self.tex_scale * self.scale * 1.001 && self.full.borrow().is_none() {
            let tex = ctx.load_texture("image-full", egui::ImageData::Color(self.pixels.for_upload()), tex_options(nearest));
            *self.full.borrow_mut() = Some(tex);
            self.nearest.set(nearest);
            ctx.request_repaint();
        }
    }

    /// Drop the full-resolution texture (the image left the screen).
    fn release_full(&self) {
        if self.full.borrow_mut().take().is_some() {
            self.nearest.set(false);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Edit {
    /// `[x, y, w, h]` in pixels of the original upright image; applied before rotation and flips, so
    /// turning the picture afterwards never moves the crop.
    crop: Option<[u32; 4]>,
    rot: Rotation,
    flip_h: bool,
    flip_v: bool,
    /// Final size in pixels, applied after crop, rotation and flips.
    resize: Option<[u32; 2]>,
    adj: Adjustments,
}

struct Edited {
    image: ImageData,
    tex: TextureHandle,
    nearest: bool,
}

/// Everything needed to produce the full-resolution result of the current edits on another thread.
struct Source {
    base: Arc<ImageData>,
    /// Size of the original image, which `edit.crop` is measured in.
    full: (u32, u32),
    path: Option<PathBuf>,
    /// `base` was shrunk to fit the GPU; the real pixels have to be decoded again.
    reduced: bool,
    edit: Edit,
    /// The pixels are sRGB now although the file carries another colour profile: a save must drop it.
    converted: bool,
}

impl Source {
    fn with_pixels<R>(&self, f: impl FnOnce(&ImageData) -> glint_core::Result<R>) -> glint_core::Result<R> {
        let full;
        let base = match (&self.path, self.reduced) {
            (Some(path), true) => {
                full = glint_decode::decode_file(path, &DecodeOptions { max_dimension: None, ..Default::default() })?.image;
                &full
            }
            _ => &*self.base,
        };
        if self.edit == Edit::default() {
            f(base)
        } else {
            f(&apply_edit(base, &self.edit, self.full))
        }
    }
}

struct Current {
    path: Option<PathBuf>,
    name: String,
    file_size: u64,
    modified: Option<SystemTime>,
    slot: Slot,
    /// The file changed on disk: keep showing this until the fresh decode arrives.
    stale: bool,
    edit: Edit,
    /// Bumped on every edit so late background results can be recognised and dropped.
    generation: u64,
    edited: Option<Edited>,
    preview: Option<Arc<ImageData>>,
    refine_at: Option<Instant>,
    anim: Option<Arc<Animation>>,
    player: Option<Player>,
    frames: Vec<Option<TextureHandle>>,
    frame: usize,
    /// Skip one animation tick so time spent idle before this image appeared is not counted.
    fresh: bool,
    hist: Option<[[u32; 256]; 4]>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    shown_at: Instant,
    /// Page of a multi-page file that is on screen (0-based).
    page: usize,
    /// Page the user asked for; differs from `page` while it is being decoded.
    page_wanted: usize,
    page_busy: bool,
    /// The full size of a picture opened at screen size has been asked for.
    full_asked: bool,
}

/// A Google Photos export zip was opened: what to do with it is asked before anything is unpacked.
struct TakeoutPrompt {
    /// The zip that was opened.
    opened: PathBuf,
    /// It and the other parts of the same export found beside it.
    parts: Vec<PathBuf>,
    plan: Option<Result<glint_takeout::ImportPlan, String>>,
    dest: PathBuf,
    fix_dates: bool,
}

/// A Google Photos library on screen, and what the filter bar lets through.
struct LibraryView {
    dir: PathBuf,
    /// Every photo, oldest first.
    photos: Vec<LibraryPhoto>,
    albums: Vec<(String, usize)>,
    people: Vec<(String, usize)>,
    /// Years that have photos, newest first.
    years: Vec<(i64, usize)>,
    filter: LibraryFilter,
    /// How many photos the filter lets through.
    shown: usize,
    /// Photos that left since the library was opened, kept in case an undo brings them back.
    gone: Vec<LibraryPhoto>,
}

struct LibraryPhoto {
    photo: glint_takeout::Photo,
    /// When it was taken, as (year, month); None when nothing says.
    date: Option<(i64, i64)>,
    /// Everything the search box looks through, in lower case.
    words: String,
}

impl LibraryPhoto {
    fn new(photo: glint_takeout::Photo) -> Self {
        let date = photo.taken.or(photo.modified).and_then(utc_date).map(|(year, month, ..)| (year, month));
        let mut words = file_name(&photo.path);
        for more in photo.description.iter().chain(&photo.people).chain(&photo.albums) {
            words.push(' ');
            words.push_str(more);
        }
        Self { date, words: words.to_lowercase(), photo }
    }
}

#[derive(Clone, Default, PartialEq)]
struct LibraryFilter {
    album: Option<String>,
    year: Option<i64>,
    month: Option<i64>,
    person: Option<String>,
    favorites: bool,
    text: String,
}

impl LibraryFilter {
    fn lets(&self, item: &LibraryPhoto) -> bool {
        let photo = &item.photo;
        self.album.as_ref().is_none_or(|album| photo.albums.contains(album))
            && self.year.is_none_or(|year| item.date.is_some_and(|(y, _)| y == year))
            && self.month.is_none_or(|month| item.date.is_some_and(|(_, m)| m == month))
            && self.person.as_ref().is_none_or(|person| photo.people.contains(person))
            && (!self.favorites || photo.favorite)
            && self.text.split_whitespace().all(|word| item.words.contains(&word.to_lowercase()))
    }
}

impl LibraryView {
    fn new(library: glint_takeout::Library, dir: PathBuf) -> Self {
        let mut years: HashMap<i64, usize> = HashMap::new();
        let photos: Vec<LibraryPhoto> = library
            .photos
            .into_iter()
            .map(|photo| {
                let item = LibraryPhoto::new(photo);
                if let Some((year, _)) = item.date {
                    *years.entry(year).or_default() += 1;
                }
                item
            })
            .collect();
        let mut years: Vec<_> = years.into_iter().collect();
        years.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let shown = photos.len();
        Self { dir, photos, albums: library.albums, people: library.people, years, filter: LibraryFilter::default(), shown, gone: Vec::new() }
    }

    /// A photo left the library (deleted, moved away, rejected): it is no longer listed or counted.
    fn forget(&mut self, path: &Path) {
        let Some(at) = self.photos.iter().position(|item| item.photo.path == path) else { return };
        let gone = self.photos.remove(at);
        self.count(&gone, false);
        self.gone.push(gone);
    }

    /// Photos whose files are there again (an undone delete or move) are listed again; tells whether any were.
    fn bring_back(&mut self) -> bool {
        let (back, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.gone).into_iter().partition(|item| item.photo.path.exists());
        self.gone = gone;
        for item in &back {
            self.count(item, true);
        }
        let any = !back.is_empty();
        self.photos.extend(back);
        self.shown = self.photos.iter().filter(|item| self.filter.lets(item)).count();
        any
    }

    /// Adds a photo to the counts beside the albums, people and years, or takes it out of them.
    fn count(&mut self, item: &LibraryPhoto, add: bool) {
        fn step<K: PartialEq + Clone>(counts: &mut Vec<(K, usize)>, key: &K, add: bool) {
            match counts.iter_mut().find(|(k, _)| k == key) {
                Some((_, count)) if add => *count += 1,
                Some((_, count)) => *count = count.saturating_sub(1),
                None if add => counts.push((key.clone(), 1)),
                None => {}
            }
            counts.retain(|(_, count)| *count > 0);
        }
        for album in &item.photo.albums {
            step(&mut self.albums, album, add);
        }
        for person in &item.photo.people {
            step(&mut self.people, person, add);
        }
        if let Some((year, _)) = item.date {
            step(&mut self.years, &year, add);
            self.years.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        }
        self.shown = self.photos.iter().filter(|item| self.filter.lets(item)).count();
    }

    /// The same photo in the other folders of the export; they are not listed, but what happens to the
    /// photo happens to them.
    fn copies(&self, path: &Path) -> Vec<PathBuf> {
        self.photos.iter().find(|item| item.photo.path == path).map_or_else(Vec::new, |item| item.photo.copies.clone())
    }

    /// The unedited originals an edited photo stands in for; not listed, they leave with the photo.
    fn originals(&self, path: &Path) -> Vec<PathBuf> {
        self.photos.iter().find(|item| item.photo.path == path).map_or_else(Vec::new, |item| item.photo.originals.clone())
    }

    /// A photo was renamed, with its album copies: it is found under its new name from now on.
    fn rename(&mut self, old: &Path, new: &Path, copies: Vec<PathBuf>) {
        if let Some(item) = self.photos.iter_mut().find(|item| item.photo.path == old) {
            let mut photo = item.photo.clone();
            photo.path = new.to_path_buf();
            photo.copies = copies;
            photo.originals.clear();
            *item = LibraryPhoto::new(photo);
        }
        self.shown = self.photos.iter().filter(|item| self.filter.lets(item)).count();
    }

    fn entries(&self) -> Vec<glint_core::FileEntry> {
        let entry = |item: &LibraryPhoto| glint_core::FileEntry {
            path: item.photo.path.clone(),
            name: file_name(&item.photo.path),
            size: item.photo.size,
            // The date that matters is when the photo was taken; the file's own is the export's.
            modified: item.photo.taken.or(item.photo.modified),
            format: ImageFormat::from_path(&item.photo.path),
        };
        self.photos.iter().filter(|item| self.filter.lets(item)).map(entry).collect()
    }
}

/// One drop-down of the library's filter bar: "everything", then each choice with its photo count.
fn filter_choice(ui: &mut egui::Ui, id: &str, all: &str, value: &mut Option<String>, choices: &[(String, usize)]) {
    let shown = value.clone().unwrap_or_else(|| all.to_owned());
    egui::ComboBox::from_id_salt(id).selected_text(shown).width(170.0).height(420.0).show_ui(ui, |ui| {
        ui.selectable_value(value, None, all);
        for (name, count) in choices {
            ui.selectable_value(value, Some(name.clone()), format!("{name}  ({count})"));
        }
    });
}

/// A Google Photos export is being unpacked or read.
struct TakeoutRun {
    unpacking: bool,
    done: Arc<std::sync::atomic::AtomicU64>,
    total: Arc<std::sync::atomic::AtomicU64>,
    stop: Arc<AtomicBool>,
}

/// Two pictures side by side under one camera.
struct CompareState {
    widget: Compare,
    /// The picture in the right pane; the left pane is the picture in view.
    other: PathBuf,
    /// Pane that navigation, rating and delete apply to: 0 left, 1 right.
    active: usize,
}

/// Unsaved edits of an image the user has moved away from; they come back when it is shown again.
struct Stash {
    edit: Edit,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}

impl Current {
    fn new(path: Option<PathBuf>, name: String, file_size: u64, modified: Option<SystemTime>, slot: Slot) -> Self {
        Self {
            path,
            name,
            file_size,
            modified,
            slot,
            stale: false,
            edit: Edit::default(),
            generation: 0,
            edited: None,
            preview: None,
            refine_at: None,
            anim: None,
            player: None,
            frames: Vec::new(),
            frame: 0,
            fresh: true,
            hist: None,
            undo: Vec::new(),
            redo: Vec::new(),
            shown_at: Instant::now(),
            page: 0,
            page_wanted: 0,
            page_busy: false,
            full_asked: false,
        }
    }

    fn dirty(&self) -> bool {
        self.edit != Edit::default()
    }

    fn animating(&self) -> bool {
        self.player.is_some() && self.edited.is_none()
    }

    /// Full-resolution size as shown (crop, rotation and resize applied).
    fn size(&self) -> [u32; 2] {
        self.edit.shown_size(self.slot.original_size)
    }

    /// The texture to draw at `zoom` (screen pixels per image pixel).
    fn texture(&self, zoom: f32) -> TextureHandle {
        if let Some(e) = &self.edited {
            return e.tex.clone();
        }
        if self.player.is_some() {
            if let Some(Some(tex)) = self.frames.get(self.frame) {
                return tex.clone();
            }
        }
        self.slot.texture(zoom)
    }

    fn canvas_image(&self, zoom: f32) -> CanvasImage {
        CanvasImage { texture: self.texture(zoom).id(), size: self.size() }
    }

    /// Run `f` on the pixels currently on screen (possibly a reduced preview of an edit).
    fn with_pixels<R>(&self, f: impl FnOnce(&ImageData) -> R) -> R {
        match &self.edited {
            Some(e) => f(&e.image),
            None => f(&self.slot.image()),
        }
    }

    fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        self.with_pixels(|img| self.pixel_in(img, x, y))
    }

    fn pixel_in(&self, img: &ImageData, x: u32, y: u32) -> Option<[u8; 4]> {
        let [w, h] = self.size();
        if img.is_empty() || w == 0 || h == 0 {
            return None;
        }
        let px = (x as u64 * img.width as u64 / w as u64).min(img.width as u64 - 1) as u32;
        let py = (y as u64 * img.height as u64 / h as u64).min(img.height as u64 - 1) as u32;
        Some(img.pixel(px, py))
    }

    fn source(&self) -> Source {
        Source {
            base: self.slot.image(),
            full: self.slot.original_size,
            path: self.path.clone(),
            reduced: self.slot.original_size != self.slot.size,
            edit: self.edit,
            converted: self.slot.converted,
        }
    }

    fn set_edited(&mut self, ctx: &egui::Context, image: ImageData, color: egui::ColorImage, nearest: bool) {
        match &mut self.edited {
            Some(e) => {
                e.tex.set(color, tex_options(nearest));
                e.image = image;
                e.nearest = nearest;
            }
            None => {
                let tex = ctx.load_texture("edit", color, tex_options(nearest));
                self.edited = Some(Edited { image, tex, nearest });
            }
        }
        self.hist = None;
    }
}

impl Edit {
    /// Size of the result for an original of size `full`.
    fn shown_size(&self, full: (u32, u32)) -> [u32; 2] {
        if let Some(size) = self.resize {
            return size;
        }
        let (w, h) = self.crop.map_or(full, |c| (c[2], c[3]));
        if self.rot.quarter_turns() % 2 == 1 {
            [h, w]
        } else {
            [w, h]
        }
    }
}

/// Apply `edit` to `base`, which is the original image or a reduced copy of it (`full` is the original size).
fn apply_edit(base: &ImageData, edit: &Edit, full: (u32, u32)) -> ImageData {
    let mut out: Option<ImageData> = None;
    if let Some(rect) = edit.crop {
        let [x, y, w, h] = scale_rect(rect, full, base.size());
        out = glint_edit::crop(base, x, y, w, h).ok();
    }
    if edit.rot != Rotation::R0 {
        out = Some(glint_edit::rotate(out.as_ref().unwrap_or(base), edit.rot));
    }
    if edit.flip_h {
        out = Some(glint_edit::flip_h(out.as_ref().unwrap_or(base)));
    }
    if edit.flip_v {
        out = Some(glint_edit::flip_v(out.as_ref().unwrap_or(base)));
    }
    if let Some([w, h]) = edit.resize {
        // On a reduced copy the target shrinks by the same factor.
        let k = if full.0 == 0 { 1.0 } else { f64::from(base.width) / f64::from(full.0) };
        let scaled = |v: u32| ((f64::from(v) * k).round() as u32).max(1);
        let (w, h) = if base.size() == full { (w, h) } else { (scaled(w), scaled(h)) };
        let src = out.as_ref().unwrap_or(base);
        if src.size() != (w, h) {
            out = Some(glint_resize::resize(src, w, h, Filter::Lanczos3));
        }
    }
    let mut img = out.unwrap_or_else(|| base.clone());
    if !edit.adj.is_identity() {
        glint_adjust::apply_in_place(&mut img, &edit.adj);
    }
    img
}

/// The rotation and flips of `edit` as one EXIF-style orientation (what a lossless JPEG turn writes).
fn turn_of(edit: &Edit) -> glint_core::Orientation {
    use glint_core::Orientation as O;
    let mut turn = match edit.rot {
        Rotation::R0 => O::Normal,
        Rotation::R90 => O::Rotate90,
        Rotation::R180 => O::Rotate180,
        Rotation::R270 => O::Rotate270,
    };
    if edit.flip_h {
        turn = glint_edit::compose_orientation(turn, O::FlipH);
    }
    if edit.flip_v {
        turn = glint_edit::compose_orientation(turn, O::FlipV);
    }
    turn
}

/// A rectangle given in an image of size `from`, expressed in the same image scaled to size `to`.
fn scale_rect(rect: [u32; 4], from: (u32, u32), to: (u32, u32)) -> [u32; 4] {
    if from == to || from.0 == 0 || from.1 == 0 || to.0 == 0 || to.1 == 0 {
        return rect;
    }
    let (sx, sy) = (to.0 as f64 / from.0 as f64, to.1 as f64 / from.1 as f64);
    let x = ((rect[0] as f64 * sx) as u32).min(to.0 - 1);
    let y = ((rect[1] as f64 * sy) as u32).min(to.1 - 1);
    let w = ((rect[2] as f64 * sx).round() as u32).clamp(1, to.0 - x);
    let h = ((rect[3] as f64 * sy).round() as u32).clamp(1, to.1 - y);
    [x, y, w, h]
}

/// Map a rectangle drawn on the image as displayed (cropped, rotated, flipped) back onto the original.
fn to_original(rect: [u32; 4], edit: &Edit, full: (u32, u32)) -> [u32; 4] {
    let [cx, cy, bw, bh] = edit.crop.unwrap_or([0, 0, full.0, full.1]);
    let quarter = edit.rot.quarter_turns() % 4;
    let (dw, dh) = if quarter % 2 == 1 { (bh, bw) } else { (bw, bh) };
    let rect = edit.resize.map_or(rect, |[rw, rh]| scale_rect(rect, (rw, rh), (dw, dh)));
    let (w, h) = (rect[2].clamp(1, dw.max(1)), rect[3].clamp(1, dh.max(1)));
    let (mut x, mut y) = (rect[0].min(dw.saturating_sub(w)), rect[1].min(dh.saturating_sub(h)));
    // Undo the steps in reverse: flips were applied last, the rotation before them.
    if edit.flip_h {
        x = dw - x - w;
    }
    if edit.flip_v {
        y = dh - y - h;
    }
    let (bx, by, rw, rh) = match quarter {
        1 => (y, bh - (x + w), h, w),
        2 => (bw - (x + w), bh - (y + h), w, h),
        3 => (bw - (y + h), x, h, w),
        _ => (x, y, w, h),
    };
    [cx + bx, cy + by, rw, rh]
}

/// Bytes of decoded images to keep: an eighth of the PC's memory, or the size the user chose.
fn cache_budget(settings: &Settings) -> usize {
    if settings.cache_auto {
        glint_cache::default_budget_bytes(glint_cache::total_ram_bytes())
    } else {
        (settings.cache_mb as usize) << 20
    }
}

/// Message shown in place of an image that failed to load.
fn open_error(path: &Path, reason: &str) -> String {
    let reason = reason.strip_prefix("could not decode image: ").unwrap_or(reason);
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = file_name(path);
    if !path.exists() {
        return format!("Can't open {name}\nThe file no longer exists.");
    }
    // A format this PC has no decoder for is not a damaged file: say what is missing instead.
    if let Some(missing) = reason.strip_prefix("not supported: ") {
        let missing: String = missing.chars().take(220).collect();
        return format!("Can't open {name}\n{missing}");
    }
    let reason: String = reason.chars().take(140).collect();
    format!("Can't open {name}\nThe file may be damaged or not really an image.\n({reason})")
}

const RELEASES_URL: &str = "https://github.com/likeBloodMoon/glint/releases/latest";

/// Whether to offer becoming the default viewer: on Windows, not in portable mode (which must leave no
/// traces), and not when Glint is in the "Open with" list already. `GLINT_TEST_OFFER` shows it anywhere.
fn should_offer_default() -> bool {
    std::env::var_os("GLINT_TEST_OFFER").is_some()
        || (cfg!(windows) && !glint_settings::is_portable() && !glint_shellreg::is_registered())
}

/// Where the copies handed to the print window live until the next start.
fn print_dir() -> PathBuf {
    std::env::temp_dir().join("Glint print")
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub struct App {
    settings: Settings,
    autosave: Autosave,
    keymap: Keymap,
    shortcut_rows: Vec<(String, String, String)>,
    palette_items: Vec<PaletteItem>,
    /// `--slideshow N` for this run only; never written to the settings file.
    interval_override: Option<f32>,
    start: Option<glint_cli::Start>,
    early: Option<Early>,
    preview_rx: mpsc::Receiver<PreviewMsg>,
    preview: Option<Preview>,
    /// Direction of the last step through the folder (+1, -1, or 0 for a jump): preloading leans that way.
    dir: i32,

    listing: Listing,
    /// The listing is a hand-picked set of files (drop or command line), not a folder.
    explicit: bool,
    /// The first-run question may be shown (decided once at start).
    offer_default: bool,
    /// The listing is a whole Google Photos export, in the order its photos were taken.
    library: bool,
    lib: Option<LibraryView>,
    takeout_prompt: Option<TakeoutPrompt>,
    takeout_run: Option<TakeoutRun>,
    index: usize,
    watcher: Option<Watcher>,
    loader: Loader<Job>,
    shared: Arc<Shared>,
    cache: LruCache<PathBuf, Slot>,
    /// Decoded neighbours waiting for their texture upload (one per frame keeps panning smooth).
    uploads: VecDeque<(PathBuf, Full, f32)>,
    /// Paths that must stay cached: the current image and what is preloaded around it.
    keep: Vec<PathBuf>,
    failed: HashMap<PathBuf, String>,
    thumbs: LruCache<PathBuf, TextureHandle>,
    thumb_failed: HashSet<PathBuf>,
    thumb_range: std::ops::Range<usize>,

    current: Option<Current>,
    /// Path the user asked for; differs from `current` while it is still decoding.
    want: Option<PathBuf>,
    error: Option<String>,
    view: View,
    /// Size of the image `view` was set up for (zoom lock carries the position over proportionally).
    view_img: [f32; 2],
    hovered: Option<(u32, u32)>,

    canvas: Canvas,
    filmstrip: Filmstrip,
    gallery: Gallery,
    gallery_open: bool,
    gallery_focus: usize,
    gallery_selected: usize,
    compare: Option<CompareState>,
    /// The picture named on the command line, once it is on screen (its launch time is on record).
    first_shown: Option<PathBuf>,
    launched_with_file: bool,
    palette: Palette,
    toasts: Toasts,
    autohide: AutoHide,
    slideshow: Slideshow,
    crossfade: Crossfade,
    fade: Option<(TextureHandle, [u32; 2])>,
    fade_started: bool,

    fullscreen: bool,
    dark: bool,
    theme_checked: Instant,
    show_adjust: bool,
    show_settings: bool,
    show_shortcuts: bool,
    show_about: bool,
    registered: bool,
    pending_delete: Vec<PathBuf>,
    dont_ask: bool,
    rename: Option<(PathBuf, RenameDialog)>,
    resize: Option<ResizeDialog>,
    crop: Option<CropState>,
    stash: HashMap<PathBuf, Stash>,
    /// A slider drag is in progress: it is one undo step, not one per frame.
    adjusting: bool,
    /// File the "replace the original?" question is about.
    confirm_save: Option<PathBuf>,
    confirm_close: bool,
    /// A text box had the keyboard or a list was open when the last frame ended.
    typing: bool,
    closing: bool,
    /// Star ratings read so far (from XMP sidecars or the files themselves).
    marks: RefCell<HashMap<PathBuf, glint_xmp::Mark>>,
    /// The last files sent to `_Rejected`, as (where they were, where they are), so Undo can bring them back.
    last_reject: Vec<(PathBuf, PathBuf)>,
    /// How many pictures the user rejected then; the files include their details files and album copies.
    last_reject_asked: usize,
    /// Folders that hold the unpacked pages of an archive, with the archive each came from.
    archives: HashMap<PathBuf, PathBuf>,
    /// Milliseconds after launch at which the window, a first preview and the full picture were on screen.
    launch: [Option<f32>; 3],
    launch_pending: [bool; 2],
    /// Frames begun so far.
    frame_no: u64,
    /// The real window's handle (Windows only).
    window: Option<isize>,
    /// A first-frame window is showing the picture until this window has drawn it too.
    handover: bool,
    /// Where the picture area was laid out this frame, when the plain picture view was shown.
    canvas_rect: Option<egui::Rect>,
    /// The filmstrip was shown this frame.
    strip_shown: bool,
    /// `GLINT_BENCH=<file>`: append the launch times to that file and quit.
    bench: Option<PathBuf>,
    /// The convert dialog with the files it is about.
    batch: Option<(Vec<PathBuf>, BatchDialog)>,
    batch_last: Option<glint_batch::Job>,
    /// A conversion running in the background: files done, files in all, and the switch that stops it.
    batch_run: Option<(Arc<AtomicUsize>, usize, Arc<AtomicBool>)>,
    /// Name of the archive that is being unpacked.
    unpacking: Option<String>,
    /// Files a little beyond the decoded neighbours are only read ahead of time, so that they are in the
    /// system's file cache when their turn to decode comes (it matters on hard disks and network folders).
    warm_tx: mpsc::Sender<PathBuf>,
    warmed: HashSet<PathBuf>,
    /// Files a background job is writing right now.
    saving: HashSet<PathBuf>,
    /// The window was asked to close while a save was running; close once it is done.
    quit_when_saved: bool,
    trace: bool,
    queue: Vec<Command>,
    done_tx: mpsc::Sender<Done>,
    done_rx: mpsc::Receiver<Done>,
    paste_seen: bool,
    ctrl_held_at: Option<Instant>,
    title: String,
    last_frame: Instant,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, args: glint_cli::Args, settings: Settings, early: Option<Early>) -> Self {
        crate::native::mark(Stage::Graphics);
        let ctx = cc.egui_ctx.clone();
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        glint_ui_theme::apply(&ctx, settings.theme);
        let window = crate::native::window_of(cc);
        // A first-frame window is showing the picture already: this window, still hidden, moves to the very
        // same place and will appear over it without the usual fade.
        let handover = match (window, crate::first::rect()) {
            (Some(window), Some(rect)) => {
                if !(settings.remember_window && settings.window.is_some_and(|w| w.maximized)) {
                    crate::native::place_window(window, rect);
                }
                crate::native::animate_window(window, false);
                true
            }
            _ => false,
        };

        let (keymap, warnings) = Keymap::with_overrides(&settings.keybindings);
        let (preview_tx, preview_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            thumbs: ThumbCache::new(ThumbCache::default_dir()),
            max_side: AtomicU32::new(8192),
            thumb_need: AtomicU32::new(120),
            fit_side: AtomicU32::new(FIT_SIDE_DEFAULT),
            view_side: AtomicU32::new(FIT_SIDE_DEFAULT),
            albums: Default::default(),
            full_wanted: Default::default(),
            preview_tx,
            ctx: ctx.clone(),
        });
        let loader = {
            let shared = shared.clone();
            Loader::new(glint_loader::default_threads(), move |path: &Path, priority: Priority| {
                work(path, priority, &shared)
            })
        };
        // The file from the command line is decoding on its own thread: it gets the machine to itself.
        loader.hold_background(early.is_some());
        loader.set_waker({
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        });
        {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let _ = shared.thumbs.purge_older_than(Duration::from_secs(90 * 86_400));
            });
        }

        let palette_items = Command::all()
            .into_iter()
            .map(|command| PaletteItem {
                label: command.label().to_owned(),
                hint: keymap.shortcut_text(&command).unwrap_or_default(),
                command,
            })
            .collect();
        let (done_tx, done_rx) = mpsc::channel();
        // Pages of archives opened long ago are only taking up disk space.
        std::thread::spawn(|| {
            let root = glint_settings::data_dir().join("archives");
            glint_archive::prune(&root, Duration::from_secs(14 * 24 * 3600), 4 << 30);
            let _ = std::fs::remove_dir_all(print_dir());
        });
        let (warm_tx, warm_rx) = mpsc::channel::<PathBuf>();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = vec![0u8; 1 << 20];
            while let Ok(path) = warm_rx.recv() {
                let Ok(mut file) = std::fs::File::open(&path) else { continue };
                let mut total = 0usize;
                // Reading is all it takes; the bytes themselves are not kept.
                while let Ok(n) = file.read(&mut buf) {
                    total += n;
                    if n == 0 || total > 128 << 20 {
                        break;
                    }
                }
            }
        });
        let interval = args.slideshow.unwrap_or(settings.slideshow_interval_s);

        let mut app = Self {
            autosave: Autosave::new(glint_settings::settings_path()),
            shortcut_rows: keymap.rows(),
            palette_items,
            keymap,
            interval_override: args.slideshow,
            // Opening waits for the first frame, when the GPU's texture size limit is known.
            start: Some(glint_cli::start_target(&args.paths)),
            early,
            preview_rx,
            preview: None,
            dir: 0,
            listing: Listing::empty(),
            explicit: false,
            offer_default: should_offer_default(),
            library: false,
            lib: None,
            takeout_prompt: None,
            takeout_run: None,
            index: 0,
            watcher: None,
            loader,
            shared,
            cache: LruCache::new(cache_budget(&settings)),
            uploads: VecDeque::new(),
            keep: Vec::new(),
            failed: HashMap::new(),
            thumbs: LruCache::new(THUMB_BUDGET),
            thumb_failed: HashSet::new(),
            thumb_range: 0..0,
            current: None,
            want: None,
            error: None,
            view: View::default(),
            view_img: [0.0, 0.0],
            hovered: None,
            canvas: Canvas::new(),
            filmstrip: Filmstrip::new(),
            gallery: Gallery::new(),
            gallery_open: false,
            gallery_focus: 0,
            gallery_selected: 0,
            compare: None,
            first_shown: None,
            launched_with_file: matches!(glint_cli::start_target(&args.paths), glint_cli::Start::File(_)),
            palette: Palette::new(),
            toasts: Toasts::new(),
            autohide: AutoHide::new(),
            slideshow: Slideshow::new(interval, settings.slideshow_shuffle, settings.slideshow_loop),
            crossfade: Crossfade::new(0.35),
            fade: None,
            fade_started: false,
            fullscreen: args.fullscreen,
            dark: glint_ui_theme::is_dark(settings.theme),
            theme_checked: Instant::now(),
            show_adjust: false,
            show_settings: false,
            show_shortcuts: false,
            show_about: false,
            registered: glint_shellreg::is_registered(),
            pending_delete: Vec::new(),
            dont_ask: false,
            rename: None,
            resize: None,
            crop: None,
            stash: HashMap::new(),
            adjusting: false,
            confirm_save: None,
            confirm_close: false,
            typing: false,
            closing: false,
            marks: RefCell::new(HashMap::new()),
            last_reject: Vec::new(),
            last_reject_asked: 0,
            archives: HashMap::new(),
            launch: [None; 3],
            launch_pending: [false; 2],
            frame_no: 0,
            window,
            handover,
            canvas_rect: None,
            strip_shown: false,
            bench: std::env::var_os("GLINT_BENCH").map(PathBuf::from),
            batch: None,
            batch_last: None,
            batch_run: None,
            unpacking: None,
            warm_tx,
            warmed: HashSet::new(),
            saving: HashSet::new(),
            quit_when_saved: false,
            trace: std::env::var_os("GLINT_TRACE").is_some(),
            queue: Vec::new(),
            done_tx,
            done_rx,
            paste_seen: false,
            ctrl_held_at: None,
            title: String::new(),
            last_frame: Instant::now(),
            settings,
        };
        for warning in warnings {
            app.toasts.push(ToastKind::Error, warning);
        }
        if args.slideshow.is_some() {
            app.queue.push(Command::ToggleSlideshow);
        }
        crate::native::mark(Stage::Ready);
        app
    }

    // ------------------------------------------------------------ navigation

    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        if path.is_file() && glint_archive::is_archive(path) {
            if glint_takeout::is_export_zip(path) {
                return self.takeout_ask(ctx, path);
            }
            return self.open_archive(ctx, path);
        }
        if path.is_dir() {
            let roots = glint_takeout::find_roots(path);
            if !roots.is_empty() {
                return self.open_library(ctx, roots, path.to_path_buf());
            }
        }
        self.open_plain(ctx, path, true);
    }

    /// A Google Photos export still in its zip files: ask where to unpack it.
    fn takeout_ask(&mut self, ctx: &egui::Context, zip: &Path) {
        if self.takeout_run.is_some() {
            return self.toasts.push(ToastKind::Info, "Still busy with a Google Photos export");
        }
        let parts = glint_takeout::sibling_parts(zip);
        let dest = zip.parent().unwrap_or(Path::new("")).join("Google Photos");
        self.takeout_prompt =
            Some(TakeoutPrompt { opened: zip.to_path_buf(), parts: parts.clone(), plan: None, dest, fix_dates: true });
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let plan = catch_unwind(|| glint_takeout::plan_import(&parts).map_err(|e| e.to_string()))
                .unwrap_or_else(|_| Err("these files could not be read".to_owned()));
            let _ = tx.send(Done::TakeoutPlan(plan));
            ctx.request_repaint();
        });
    }

    fn takeout_import(&mut self, ctx: &egui::Context, prompt: TakeoutPrompt) {
        let run = TakeoutRun { unpacking: true, done: Default::default(), total: Default::default(), stop: Default::default() };
        let (done, total, stop) = (run.done.clone(), run.total.clone(), run.stop.clone());
        self.takeout_run = Some(run);
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut progress = |at: glint_takeout::ImportProgress| {
                done.store(at.bytes_done, Ordering::Relaxed);
                total.store(at.bytes_total, Ordering::Relaxed);
                ctx.request_repaint_after(Duration::from_millis(200));
                !stop.load(Ordering::Relaxed)
            };
            let result = catch_unwind(AssertUnwindSafe(|| {
                glint_takeout::import(&prompt.parts, &prompt.dest, prompt.fix_dates, &mut progress).map_err(|e| e.to_string())
            }))
            .unwrap_or_else(|_| Err("something went wrong while unpacking".to_owned()));
            let stopped = stop.load(Ordering::Relaxed);
            let result = result.map_err(|e| {
                if stopped {
                    format!("Stopped. What was unpacked so far is in {}; unpack again to finish it.", prompt.dest.display())
                } else {
                    format!("Could not unpack the export: {e}")
                }
            });
            let _ = tx.send(Done::TakeoutImported(result));
            ctx.request_repaint();
        });
    }

    /// Read a whole Google Photos export in the background and browse it as one library.
    fn open_library(&mut self, ctx: &egui::Context, roots: Vec<PathBuf>, dir: PathBuf) {
        if self.takeout_run.is_some() {
            return self.toasts.push(ToastKind::Info, "Still busy with a Google Photos export");
        }
        let run = TakeoutRun { unpacking: false, done: Default::default(), total: Default::default(), stop: Default::default() };
        let (done, stop) = (run.done.clone(), run.stop.clone());
        self.takeout_run = Some(run);
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut progress = |files: usize| {
                done.store(files as u64, Ordering::Relaxed);
                ctx.request_repaint_after(Duration::from_millis(200));
                !stop.load(Ordering::Relaxed)
            };
            let result = catch_unwind(AssertUnwindSafe(|| glint_takeout::scan(&roots, &mut progress).map_err(|e| e.to_string())))
                .unwrap_or_else(|_| Err("something went wrong while reading the export".to_owned()));
            let result = result.map_err(|e| if stop.load(Ordering::Relaxed) { String::new() } else { e });
            let _ = tx.send(Done::Library { result, dir });
            ctx.request_repaint();
        });
    }

    /// The export has been read: show every photo once, in the order they were taken.
    fn show_library(&mut self, ctx: &egui::Context, library: glint_takeout::Library, dir: PathBuf) {
        if library.photos.is_empty() {
            return self.toasts.push(ToastKind::Error, "No pictures were found in this Google Photos export");
        }
        let (photos, albums) = (counted(library.photos.len(), "photo"), counted(library.albums.len(), "album"));
        let mut text = format!("Google Photos export: {photos} in {albums}, by date taken");
        if library.duplicates > 0 {
            text.push_str(&format!(". {} shown once", counted(library.duplicates, "album copy").replace("copys", "copies")));
        }
        if library.videos > 0 {
            text.push_str(&format!(". {} not shown", counted(library.videos, "video")));
        }
        let albums: HashMap<_, _> = library
            .photos
            .iter()
            .filter(|photo| !photo.albums.is_empty())
            .map(|photo| (photo.path.clone(), photo.albums.join(", ")))
            .collect();
        if let Ok(mut shared) = self.shared.albums.lock() {
            *shared = Arc::new(albums);
        }
        // Land on the newest photo, the way Google Photos opens.
        self.library_listing(ctx, LibraryView::new(library, dir));
        self.crop = None;
        self.gallery_open = true;
        self.slideshow.stop();
        self.toasts.push(ToastKind::Success, text);
    }

    /// List the photos the filter lets through, staying on the photo in view when it is still among them.
    fn library_listing(&mut self, ctx: &egui::Context, mut view: LibraryView) {
        let keep = self.listing.get(self.gallery_focus).or_else(|| self.listing.get(self.index)).map(|e| e.path.clone());
        let entries = view.entries();
        view.shown = entries.len();
        let ascending = self.settings.sort_ascending;
        let listing = Listing::from_entries(view.dir.clone(), entries, glint_core::SortKey::Modified, ascending);
        let newest = if ascending { listing.len().saturating_sub(1) } else { 0 };
        let index = keep.and_then(|path| listing.index_of(&path)).unwrap_or(newest);
        // Leaving a library clears what belongs to it; this is the same library, so it is kept.
        self.library = false;
        self.set_listing(ctx, listing, index, true);
        self.library = true;
        self.lib = Some(view);
        self.gallery_focus = index;
    }

    /// The row above the gallery of a Google Photos library: narrow it down by album, date, person or words.
    fn library_bar(&mut self, ctx: &egui::Context) {
        let Some(view) = &mut self.lib else { return };
        let before = view.filter.clone();
        egui::TopBottomPanel::top("library_filter").show(ctx, |ui| {
            ui.add_space(3.0);
            // In a narrow window the bar goes on in a second row instead of running out of the window.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                let filter = &mut view.filter;
                filter_choice(ui, "library_album", "All albums", &mut filter.album, &view.albums);
                let year_text = filter.year.map_or_else(|| "Any year".to_owned(), |year| year.to_string());
                egui::ComboBox::from_id_salt("library_year").selected_text(year_text).width(90.0).height(420.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut filter.year, None, "Any year");
                    for (year, count) in &view.years {
                        ui.selectable_value(&mut filter.year, Some(*year), format!("{year}  ({count})"));
                    }
                });
                if filter.year.is_none() {
                    filter.month = None;
                } else {
                    let month_text = filter.month.map_or("Any month", |month| MONTHS[(month - 1).clamp(0, 11) as usize]);
                    egui::ComboBox::from_id_salt("library_month").selected_text(month_text).width(100.0).height(420.0).show_ui(ui, |ui| {
                        // Thirteen rows: a little closer together they all fit without scrolling.
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.selectable_value(&mut filter.month, None, "Any month");
                        for (number, name) in (1..).zip(MONTHS) {
                            ui.selectable_value(&mut filter.month, Some(number), name);
                        }
                    });
                }
                if !view.people.is_empty() {
                    filter_choice(ui, "library_person", "Everyone", &mut filter.person, &view.people);
                }
                ui.toggle_value(&mut filter.favorites, "Favourites");
                ui.add(egui::TextEdit::singleline(&mut filter.text).hint_text("Search names, people, descriptions").desired_width(230.0));
                if *filter != LibraryFilter::default() && ui.button("Clear").clicked() {
                    *filter = LibraryFilter::default();
                }
                ui.weak(format!("{} of {}", view.shown, counted(view.photos.len(), "photo")));
            });
            ui.add_space(3.0);
        });
        if view.filter != before {
            if let Some(view) = self.lib.take() {
                self.library_listing(ctx, view);
            }
        }
    }

    /// Open a picture or folder; `remember` puts a picture on the recent list.
    fn open_plain(&mut self, ctx: &egui::Context, path: &Path, remember: bool) {
        match Listing::open_for_file(path, self.settings.sort, self.settings.sort_ascending) {
            Ok((listing, index)) => {
                if path.is_file() {
                    self.gallery_open = false;
                    if remember {
                        self.settings.push_recent(path);
                        self.mark_dirty(ctx);
                    }
                }
                self.set_listing(ctx, listing, index, false);
            }
            Err(e) => self.toasts.push(ToastKind::Error, format!("Could not open {}: {e}", path.display())),
        }
    }

    /// A zip or comic archive: its pictures are unpacked to a private folder in the background and browsed
    /// there. Page one shows as soon as it is on disk.
    fn open_archive(&mut self, ctx: &egui::Context, path: &Path) {
        if self.unpacking.is_some() {
            return self.toasts.push(ToastKind::Info, "Still opening another archive");
        }
        let name = file_name(path);
        self.unpacking = Some(name.clone());
        self.settings.push_recent(path);
        self.mark_dirty(ctx);
        let root = glint_settings::data_dir().join("archives");
        self.archives.insert(glint_archive::unpack_dir(path, &root), path.to_path_buf());
        let (tx, ctx, archive) = (self.done_tx.clone(), ctx.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            let (page_tx, page_ctx) = (tx.clone(), ctx.clone());
            let mut first = |page: &Path| {
                let _ = page_tx.send(Done::ArchivePage(page.to_path_buf()));
                page_ctx.request_repaint();
            };
            let unpacked = catch_unwind(AssertUnwindSafe(|| glint_archive::unpack(&archive, &root, &mut first, &mut |_, _| true)));
            let result = match unpacked {
                Ok(Ok(unpacked)) => Ok(unpacked),
                Ok(Err(e)) => Err(match e {
                    glint_core::GlintError::Io(e) => e.to_string(),
                    glint_core::GlintError::Decode(m)
                    | glint_core::GlintError::Unsupported(m)
                    | glint_core::GlintError::Invalid(m)
                    | glint_core::GlintError::Other(m) => m,
                }),
                Err(_) => Err("Something went wrong while opening this archive".to_owned()),
            };
            let _ = tx.send(Done::Archive { name, result });
            ctx.request_repaint();
        });
    }

    /// Convert, resize or rename `sources` as `job` says, in the background.
    fn batch_start(&mut self, ctx: &egui::Context, sources: Vec<PathBuf>, job: glint_batch::Job) {
        let total = sources.len();
        let (done, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        self.batch_run = Some((done.clone(), total, stop.clone()));
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        // Every worker holds a full-size decoded picture, and resizing uses all cores by itself.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
        std::thread::spawn(move || {
            let progress = |count: usize, _total: usize| {
                done.store(count, Ordering::Relaxed);
                ctx.request_repaint();
                !stop.load(Ordering::Relaxed)
            };
            let report = catch_unwind(AssertUnwindSafe(|| glint_batch::run(&sources, &job, threads, &progress))).unwrap_or_default();
            let _ = tx.send(Done::Batch { report, total });
            ctx.request_repaint();
        });
    }

    fn open_files(&mut self, ctx: &egui::Context, paths: &[PathBuf]) {
        let listing = Listing::from_paths(paths, self.settings.sort, self.settings.sort_ascending);
        self.set_listing(ctx, listing, 0, true);
    }

    fn set_listing(&mut self, ctx: &egui::Context, listing: Listing, index: usize, explicit: bool) {
        self.watcher = (!explicit).then(|| Watcher::new(&listing.dir));
        self.explicit = explicit;
        if std::mem::take(&mut self.library) {
            self.lib = None;
            if let Ok(mut albums) = self.shared.albums.lock() {
                *albums = Default::default();
            }
        }
        self.listing = listing;
        self.listing_changed();
        self.thumb_failed.clear();
        self.failed.clear();
        self.uploads.clear();
        self.slideshow.set_len(self.listing.len());
        if self.listing.is_empty() {
            self.clear_current(ctx);
            self.error = Some("No images in this folder".to_owned());
        } else {
            self.show(ctx, index);
            self.slideshow.manual_nav(self.index);
        }
    }

    /// Take the current image off screen, remembering its unsaved edits.
    fn retire(&mut self) {
        self.crop = None;
        self.resize = None;
        let Some(cur) = self.current.take() else { return };
        cur.slot.release_full();
        if let (Some(path), true) = (&cur.path, cur.dirty() && !cur.stale) {
            self.stash.insert(path.clone(), Stash { edit: cur.edit, undo: cur.undo, redo: cur.redo });
        }
    }

    fn unsaved(&self) -> usize {
        self.stash.len() + self.current.as_ref().is_some_and(|c| c.dirty() && c.path.is_some() && !c.stale) as usize
    }

    /// The image on screen, if it is the one the user asked for (not a stand-in while the next one loads).
    fn editable(&mut self) -> Option<&mut Current> {
        let settled = match &self.want {
            Some(want) => self.showing(want),
            None => true,
        };
        // A picture that is being written to disk must not change under the writer.
        let saving = &self.saving;
        self.current.as_mut().filter(|c| settled && !c.path.as_ref().is_some_and(|p| saving.contains(p)))
    }

    /// The listing's order or contents changed: positions remembered by the thumbnail views are void.
    fn listing_changed(&mut self) {
        self.thumb_range = 0..0;
        let len = self.listing.len();
        self.gallery.clear_selection();
        self.gallery.retain(len, &|i| (i < len).then_some(i));
        self.gallery_selected = 0;
        self.gallery_focus = self.gallery_focus.min(len.saturating_sub(1));
        self.fix_compare();
    }

    /// Files left the listing, which held `before` in this order: the grid's focus goes to the next file that
    /// stayed. Telling the grid that nothing moved would let it mistake the shifted position of the open
    /// picture for a new picture and jump there, and the next key would act on a photo nobody chose.
    fn listing_shrank(&mut self, before: &[PathBuf]) {
        self.thumb_range = 0..0;
        let len = self.listing.len();
        let now = (0..len).filter_map(|i| self.listing.get(i)).map(|e| e.path.as_path());
        let moved = moved_to(before, now);
        self.gallery.clear_selection();
        self.gallery.retain(len, &|i| moved.get(i).copied().flatten());
        self.gallery_selected = 0;
        self.gallery_focus = self.gallery_focus.min(len.saturating_sub(1));
        self.fix_compare();
    }

    /// Files a file command applies to: the gallery's selection, or the picture in view.
    fn targets(&self) -> Vec<PathBuf> {
        if self.gallery_open {
            return self.gallery.targets().into_iter().filter_map(|i| self.listing.get(i)).map(|e| e.path.clone()).collect();
        }
        self.single_target().into_iter().collect()
    }

    /// The one file a single-file command applies to.
    fn single_target(&self) -> Option<PathBuf> {
        if self.gallery_open {
            return self.listing.get(self.gallery_focus).map(|e| e.path.clone());
        }
        if let Some(compare) = self.compare.as_ref().filter(|c| c.active == 1) {
            return Some(compare.other.clone());
        }
        self.target()
    }

    // ------------------------------------------------------------ compare

    fn toggle_compare(&mut self, ctx: &egui::Context) {
        if self.compare.is_some() {
            return self.end_compare();
        }
        let neighbour = self.listing.next_index(self.index, true).filter(|&i| i != self.index);
        let Some(other) = neighbour.and_then(|i| self.listing.get(i)).map(|e| e.path.clone()) else { return };
        self.gallery_open = false;
        self.crop = None;
        self.slideshow.stop();
        // The right pane starts active: keep the best shot on the left and step through the rest beside it.
        self.compare = Some(CompareState { widget: Compare::new(), other, active: 1 });
        self.view.mode = ZoomMode::Fit;
        self.preload();
        ctx.request_repaint();
    }

    fn end_compare(&mut self) {
        let Some(compare) = self.compare.take() else { return };
        if let Some(slot) = self.cache.peek(&compare.other) {
            slot.release_full();
        }
        let (img, vp) = self.sizes();
        self.view.set_mode(ZoomMode::Fit, img, vp);
        self.preload();
    }

    /// Put another picture in the right pane.
    fn compare_show(&mut self, index: Option<usize>) {
        let Some(path) = index.filter(|&i| i != self.index).and_then(|i| self.listing.get(i)).map(|e| e.path.clone()) else {
            return;
        };
        let Some(compare) = &mut self.compare else { return };
        if let Some(slot) = self.cache.peek(&compare.other) {
            slot.release_full();
        }
        compare.other = path;
        self.preload();
    }

    /// Navigation while the right pane is the active one.
    fn compare_go(&mut self, cmd: &Command) {
        let Some(compare) = &self.compare else { return };
        let (wrap, len) = (self.settings.wrap_navigation, self.listing.len());
        let at = self.listing.index_of(&compare.other).unwrap_or(self.index);
        let forward = |i: usize| self.listing.next_index(i, wrap);
        let back = |i: usize| self.listing.prev_index(i, wrap);
        // The picture in the left pane is stepped over.
        let skip = |i: Option<usize>, step: &dyn Fn(usize) -> Option<usize>| match i {
            Some(i) if i == self.index => step(i),
            other => other,
        };
        let target = match cmd {
            Command::Next => skip(forward(at), &forward),
            Command::Prev => skip(back(at), &back),
            Command::First => skip(Some(0), &forward),
            Command::Last => skip(len.checked_sub(1), &back),
            Command::GoTo(i) => Some(*i).filter(|&i| i < len),
            _ => None,
        };
        self.compare_show(target);
    }

    /// After the listing or the left picture changed: the right pane must hold another, existing picture.
    fn fix_compare(&mut self) {
        let Some(compare) = &self.compare else { return };
        let left = self.want.clone().or_else(|| self.current.as_ref().and_then(|c| c.path.clone()));
        let valid = self.listing.index_of(&compare.other).is_some() && left.as_deref() != Some(compare.other.as_path());
        if valid {
            return;
        }
        let next = self.listing.next_index(self.index, true).filter(|&i| i != self.index);
        match next {
            Some(i) => self.compare_show(Some(i)),
            None => self.end_compare(),
        }
    }

    fn compare_ui(&mut self, ctx: &egui::Context, dark: bool, cmds: &mut Vec<Command>) {
        let Some(other) = self.compare.as_ref().map(|c| c.other.clone()) else { return };
        let (zoom, len) = (self.view.zoom, self.listing.len());
        let nearest = self.settings.pixel_grid && zoom >= NEAREST_ZOOM;
        let other_slot = self.cache.peek(&other).cloned();
        if let Some(slot) = &other_slot {
            slot.need_full(ctx, zoom, nearest);
        }
        let detail = |size: [u32; 2], index: Option<usize>| match index {
            Some(i) => format!("{} x {}  \u{b7}  {} / {len}", size[0], size[1], i + 1),
            None => format!("{} x {}", size[0], size[1]),
        };
        let left_image = self.current.as_ref().map(|c| c.canvas_image(zoom));
        let left_name = self.current.as_ref().map_or_else(String::new, |c| c.name.clone());
        let left_detail = self.current.as_ref().map_or_else(String::new, |c| detail(c.size(), Some(self.index)));
        let left_rating = self.current.as_ref().and_then(|c| c.path.as_deref()).map_or(0, |p| self.mark_of(p).rating);
        let right_image = other_slot.as_ref().map(|s| CanvasImage {
            texture: s.texture(zoom).id(),
            size: [s.original_size.0, s.original_size.1],
        });
        let right_detail = match (&other_slot, self.failed.get(&other)) {
            (Some(s), _) => detail([s.original_size.0, s.original_size.1], self.listing.index_of(&other)),
            (None, Some(reason)) => format!("Can't open: {reason}"),
            (None, None) => String::new(),
        };
        let right_name = file_name(&other);
        let right_rating = self.mark_of(&other).rating;
        let panes = [
            Pane { image: left_image.as_ref(), caption: &left_name, detail: &left_detail, rating: left_rating, loading: self.is_loading() },
            Pane {
                image: right_image.as_ref(),
                caption: &right_name,
                detail: &right_detail,
                rating: right_rating,
                loading: other_slot.is_none() && !self.failed.contains_key(&other),
            },
        ];
        let background = glint_ui_theme::canvas_color(self.settings.background, dark);
        let (pixel_grid, smooth_zoom) = (self.settings.pixel_grid, self.settings.smooth_zoom);
        let Some(compare) = &mut self.compare else { return };
        let params = CompareParams { panes: &panes, active: compare.active, background, dark, pixel_grid, smooth_zoom };
        let view = &mut self.view;
        let resp = egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ctx, |ui| compare.widget.show(ui, view, &params))
            .inner;
        if let Some(pane) = resp.activate {
            compare.active = pane.min(1);
        }
        cmds.extend(resp.commands);
        self.hovered = None;
    }

    /// Stars of `path`, read once and remembered.
    fn mark_of(&self, path: &Path) -> glint_xmp::Mark {
        if let Some(mark) = self.marks.borrow().get(path) {
            return *mark;
        }
        let mark = glint_xmp::read(path);
        self.marks.borrow_mut().insert(path.to_path_buf(), mark);
        mark
    }

    fn set_rating(&mut self, ctx: &egui::Context, rating: u8) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        let mark = glint_xmp::Mark { rating: rating.min(5), rejected: false };
        for path in &paths {
            self.marks.borrow_mut().insert(path.clone(), mark);
        }
        let text = match (rating, paths.len()) {
            (0, 1) => "Rating cleared".to_owned(),
            (0, n) => format!("Rating cleared on {n} pictures"),
            (r, 1) => format!("{} {}", r, if r == 1 { "star" } else { "stars" }),
            (r, n) => format!("{r} {} on {n} pictures", if r == 1 { "star" } else { "stars" }),
        };
        // Writing the sidecar flushes to disk: off the UI thread, and only failures need a word afterwards.
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = paths.iter().try_for_each(|path| glint_xmp::write(path, mark));
            if result.is_err() {
                let _ = tx.send(Done::Task { result, ok: String::new(), written: None, saved: None });
                ctx.request_repaint();
            }
        });
        self.toasts.push(ToastKind::Info, text);
    }

    /// Unsaved edits exist for `path` (on screen or set aside).
    fn has_edits(&self, path: &Path) -> bool {
        self.stash.contains_key(path)
            || self.current.as_ref().is_some_and(|c| c.dirty() && !c.stale && c.path.as_deref() == Some(path))
    }

    fn clear_current(&mut self, ctx: &egui::Context) {
        self.retire();
        self.preview = None;
        self.want = None;
        self.error = None;
        self.set_title(ctx);
    }

    fn show(&mut self, ctx: &egui::Context, index: usize) {
        let Some(entry) = self.listing.get(index).cloned() else { return };
        self.index = index;
        self.error = None;
        self.crop = None;
        self.want = Some(entry.path.clone());
        if self.preview.as_ref().is_some_and(|p| p.path != entry.path) {
            self.preview = None;
        }
        if self.showing(&entry.path) {
            // Already on screen (its own thumbnail was clicked, or Home on the first file): the picture,
            // its edits and the view stay as they are.
            self.preview = None;
            self.set_title(ctx);
            self.preload();
            return;
        }
        let early = self.early.as_ref().is_some_and(|e| self.listing.index_of(&e.path) == Some(index));
        let waiting = self.uploads.iter().position(|(p, ..)| *p == entry.path).and_then(|i| self.uploads.remove(i));
        if let Some(slot) = self.cache.get(&entry.path).cloned() {
            self.activate(ctx, &entry.path, slot);
        } else if let Some((path, full, ms)) = waiting {
            let slot = self.upload(ctx, &path, full, ms);
            self.activate(ctx, &path, slot);
        } else if let Some(reason) = self.failed.get(&entry.path) {
            self.error = Some(open_error(&entry.path, reason));
            self.retire();
            self.set_title(ctx);
            self.preload();
        } else {
            // The file from the command line is already decoding on its own thread.
            if !early {
                self.loader.request(entry.path.clone(), Priority::Current);
            }
            self.preload();
        }
    }

    /// Queue the neighbours for decoding and tell the cache what must not be evicted.
    fn preload(&mut self) {
        let wrap = self.settings.wrap_navigation;
        let budget = self.cache.max_bytes();
        let shown = self.current.as_ref().map_or(0, |c| c.slot.bytes());
        let radius = match shown {
            b if b > budget / 2 => 0,
            b if b > budget / 5 => 1,
            b if b > budget / 12 => 2,
            _ => 3,
        };
        let mut indices = vec![self.index];
        if self.dir == 0 {
            indices.extend(self.listing.neighbors(self.index, radius, wrap));
        } else {
            // Keep browsing the way the user is going: more ahead, one behind.
            let step = |from: usize, forward: bool| {
                if forward == (self.dir > 0) {
                    self.listing.next_index(from, wrap)
                } else {
                    self.listing.prev_index(from, wrap)
                }
            };
            let (ahead, behind) = [(0, 0), (1, 1), (3, 1), (5, 2)][radius];
            let walk = |forward: bool, count: usize| {
                let (mut out, mut at) = (Vec::with_capacity(count), self.index);
                for _ in 0..count {
                    match step(at, forward) {
                        Some(next) if next != self.index => {
                            out.push(next);
                            at = next;
                        }
                        _ => break,
                    }
                }
                out
            };
            // Nearest first: that is the order they are decoded in.
            let (fwd, back) = (walk(true, ahead), walk(false, behind));
            indices.extend(fwd.first().copied());
            indices.extend(back.first().copied());
            indices.extend(fwd.iter().skip(1).copied());
            indices.extend(back.iter().skip(1).copied());
        }
        if self.slideshow.is_running() {
            indices.extend(self.slideshow.peek_next());
        }
        if let Some(compare) = &self.compare {
            // Straight after the picture in view: it is on screen too.
            if let Some(i) = self.listing.index_of(&compare.other) {
                indices.insert(1, i);
            }
        }
        let mut keep: Vec<PathBuf> = Vec::with_capacity(indices.len());
        for i in indices {
            let Some(entry) = self.listing.get(i) else { continue };
            if !keep.contains(&entry.path) {
                keep.push(entry.path.clone());
            }
        }
        for path in keep.iter().skip(1) {
            let ready = self.cache.contains(path)
                || self.failed.contains_key(path)
                || self.uploads.iter().any(|(p, ..)| p == path);
            if !ready {
                self.loader.request(path.clone(), Priority::Neighbor);
            }
        }
        // One tier further out in the browsing direction: read the files, decode nothing yet.
        let decoded_ahead = if self.dir == 0 { radius } else { [0, 1, 3, 5][radius] };
        let mut at = self.index;
        for n in 1..=decoded_ahead + 6 {
            let next = if self.dir < 0 { self.listing.prev_index(at, wrap) } else { self.listing.next_index(at, wrap) };
            let Some(next) = next.filter(|&i| i != self.index) else { break };
            at = next;
            if n <= decoded_ahead {
                continue;
            }
            let Some(entry) = self.listing.get(next) else { break };
            if !keep.contains(&entry.path) && !self.cache.contains(&entry.path) && self.warmed.insert(entry.path.clone()) {
                let _ = self.warm_tx.send(entry.path.clone());
            }
        }
        if self.warmed.len() > 8192 {
            self.warmed.clear();
        }
        self.cache.pin(&keep);
        self.loader.cancel_queued(&|path, priority| priority == Priority::Thumbnail || keep.iter().any(|k| k == path));
        self.uploads.retain(|(p, ..)| keep.contains(p));
        self.keep = keep;
    }

    fn upload(&mut self, ctx: &egui::Context, path: &Path, full: Full, decode_ms: f32) -> Slot {
        let slot = Self::make_slot(ctx, full, decode_ms);
        self.cache.insert(path.to_path_buf(), slot.clone(), slot.bytes());
        slot
    }

    fn make_slot(ctx: &egui::Context, full: Full, decode_ms: f32) -> Slot {
        let pixel_bytes = full.size.0 as usize * full.size.1 as usize * 4;
        // A big image shows through its screen-sized copy; the full texture follows only if needed.
        let (tex_image, tex_scale, mut bytes) = match full.fit {
            Some(fit) => {
                let (scale, fit_bytes) = (fit.size[0] as f32 / full.size.0.max(1) as f32, fit.pixels.len() * 4);
                (egui::ImageData::Color(Arc::new(fit)), scale, pixel_bytes + fit_bytes)
            }
            None => (egui::ImageData::Color(full.color.clone()), 1.0, pixel_bytes * 2),
        };
        let pixels = match full.image {
            Some(image) if tex_scale < 1.0 => {
                bytes += pixel_bytes;
                Pixels::both(image, full.color)
            }
            Some(image) => Pixels::owned(image),
            None => Pixels::shared(full.color, full.size),
        };
        Slot {
            tex: ctx.load_texture("image", tex_image, tex_options(false)),
            tex_scale,
            full: Rc::new(RefCell::new(None)),
            nearest: Rc::new(Cell::new(false)),
            bytes,
            pixels: Rc::new(pixels),
            size: full.size,
            format: full.format,
            original_size: full.original_size,
            decode_ms,
            rows: Arc::new({
                let mut rows = full.rows;
                if let Some(profile) = full.profile {
                    let shown = if full.converted { format!("{profile} (shown as sRGB)") } else { profile };
                    rows.push(("Colour profile".to_owned(), shown));
                }
                rows
            }),
            gps: full.gps,
            animated: full.animated,
            converted: full.converted,
            pages: full.pages,
            lite: full.lite,
            scale: full.size.0 as f32 / full.original_size.0.max(1) as f32,
        }
    }

    /// Ask for the full size of a picture that was opened at screen size.
    fn want_full(&mut self, path: PathBuf) {
        if let Ok(mut wanted) = self.shared.full_wanted.lock() {
            wanted.insert(path.clone());
        }
        self.loader.request(path, Priority::Current);
    }

    /// A picture opened at screen size gets its full size when the user zooms past what the small decode
    /// holds, or once it has rested on screen for a moment, so that zooming in later is instant.
    fn sync_lite(&mut self, ctx: &egui::Context, now: Instant) {
        self.sync_lite_other();
        let zoom = self.view.zoom;
        let busy = self.is_loading() || ctx.input(|i| i.pointer.any_down());
        let Some(cur) = &mut self.current else { return };
        if !cur.slot.lite || cur.full_asked {
            return;
        }
        let Some(path) = cur.path.clone() else { return };
        let needed = zoom > cur.slot.scale * 1.001;
        let rested = now.duration_since(cur.shown_at);
        if !needed && (busy || rested < LITE_UPGRADE_DELAY || stays_small()) {
            ctx.request_repaint_after(LITE_UPGRADE_DELAY.saturating_sub(rested).max(Duration::from_millis(30)));
            return;
        }
        cur.full_asked = true;
        self.want_full(path);
    }

    /// The picture in the right pane of a comparison is there to be looked at closely: it gets its full
    /// size as soon as it is on screen, whatever the left pane is doing.
    fn sync_lite_other(&mut self) {
        let Some(other) = self.compare.as_ref().map(|c| c.other.clone()) else { return };
        if !self.cache.peek(&other).is_some_and(|slot| slot.lite) {
            return;
        }
        let asked = self.shared.full_wanted.lock().is_ok_and(|wanted| wanted.contains(&other));
        if !asked {
            self.want_full(other);
        }
    }

    /// The full size of the picture on screen arrived: swap it in under the same view and edits.
    fn upgrade_current(&mut self, ctx: &egui::Context, mut slot: Slot) {
        let Some(cur) = &mut self.current else { return };
        // "Opened in" and "Loading" keep telling how the picture first appeared.
        slot.decode_ms = cur.slot.decode_ms;
        slot.rows = cur.slot.rows.clone();
        cur.slot.release_full();
        cur.slot = slot;
        (cur.edited, cur.preview, cur.hist) = (None, None, None);
        let dirty = cur.dirty();
        if dirty {
            self.rebuild_edit(ctx);
        }
        ctx.request_repaint();
    }

    /// Step through the pages of a multi-page file.
    fn turn_page(&mut self, ctx: &egui::Context, step: isize) {
        let Some(cur) = &mut self.current else { return };
        let pages = cur.slot.pages;
        if pages < 2 {
            return;
        }
        if cur.dirty() {
            return self.toasts.push(ToastKind::Info, "Save or undo your changes before turning the page");
        }
        let wanted = cur.page_wanted.saturating_add_signed(step).min(pages - 1);
        if wanted != cur.page_wanted {
            cur.page_wanted = wanted;
            self.load_page(ctx);
        }
    }

    /// Decode the wanted page in the background, one page at a time however fast the key repeats.
    fn load_page(&mut self, ctx: &egui::Context) {
        let Some(cur) = &mut self.current else { return };
        let Some(path) = cur.path.clone() else { return };
        if cur.page_busy || cur.page_wanted == cur.page {
            return;
        }
        cur.page_busy = true;
        let page = cur.page_wanted;
        let (max_side, fit_side) =
            (self.shared.max_side.load(Ordering::Relaxed), self.shared.fit_side.load(Ordering::Relaxed));
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = catch_unwind(|| page_job(&path, page, max_side, fit_side))
                .unwrap_or_else(|_| Err("this page could not be read".to_owned()));
            let _ = tx.send(Done::Page { path, page, result, ms: started.elapsed().as_secs_f32() * 1000.0 });
            ctx.request_repaint();
        });
    }

    /// A page arrived: put it on screen in place of the one before.
    fn show_page(&mut self, ctx: &egui::Context, path: &Path, page: usize, result: Result<Box<Full>, String>, ms: f32) {
        let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(path)) else { return };
        cur.page_busy = false;
        let outcome = match result {
            Ok(full) if !cur.dirty() => {
                let mut slot = Self::make_slot(ctx, *full, ms);
                let mut rows: Vec<_> = cur.slot.rows.iter().filter(|(label, _)| label != "Page").cloned().collect();
                rows.push(("Page".to_owned(), format!("{} of {}", page + 1, cur.slot.pages)));
                (slot.pages, slot.rows, slot.gps) = (cur.slot.pages, Arc::new(rows), cur.slot.gps);
                let resized = slot.original_size != cur.slot.original_size;
                cur.slot.release_full();
                cur.slot = slot;
                cur.page = page;
                (cur.edited, cur.preview, cur.hist) = (None, None, None);
                cur.undo.clear();
                cur.redo.clear();
                Ok(resized.then(|| cur.size()))
            }
            Ok(_) => {
                cur.page_wanted = cur.page;
                Ok(None)
            }
            Err(e) => {
                cur.page_wanted = cur.page;
                Err(format!("Page {}: {e}", page + 1))
            }
        };
        match outcome {
            Ok(Some(size)) => self.enter_view(size),
            Ok(None) => {}
            Err(text) => self.toasts.push(ToastKind::Error, text),
        }
        self.set_title(ctx);
        // The key may have been pressed again while this page was decoding.
        self.load_page(ctx);
    }

    fn activate(&mut self, ctx: &egui::Context, path: &Path, slot: Slot) {
        // Full sizes asked for the picture that is leaving are no longer wanted.
        if let Ok(mut asked) = self.shared.full_wanted.lock() {
            asked.clear();
        }
        let entry = self.listing.index_of(path).and_then(|i| self.listing.get(i));
        let name = entry.map_or_else(|| file_name(path), |e| e.name.clone());
        let (size, modified) = (entry.map_or(0, |e| e.size), entry.and_then(|e| e.modified));
        if slot.animated {
            let (tx, ctx, path) = (self.done_tx.clone(), ctx.clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let anim = catch_unwind(|| glint_anim::decode_animation(&path, 2000, 512 << 20).ok().flatten())
                    .ok()
                    .flatten()
                    .filter(|a| a.frames.len() > 1);
                let _ = tx.send(Done::Anim { path, anim });
                ctx.request_repaint();
            });
        }
        if slot.pages > 1 {
            self.toasts.push(ToastKind::Info, format!("{} pages: press . and , to turn them", slot.pages));
        }
        let mut current = Current::new(Some(path.to_path_buf()), name, size, modified, slot);
        // Set the outgoing picture's edits aside first: it may be this very file coming back.
        self.retire();
        let restored = self.stash.remove(path).map(|st| (current.edit, current.undo, current.redo) = (st.edit, st.undo, st.redo));
        self.set_current(ctx, current);
        if restored.is_some() {
            self.rebuild_edit(ctx);
        }
        self.preload();
    }

    fn set_current(&mut self, ctx: &egui::Context, current: Current) {
        let [w, h] = current.size();
        // If a preview of this very image is on screen the user may already have zoomed or panned it.
        let previewed = self.preview.take().is_some_and(|p| current.path.as_deref() == Some(p.path.as_path()) && p.size == [w, h]);
        if !previewed {
            self.enter_view([w, h]);
        }
        self.retire();
        self.current = Some(current);
        self.error = None;
        self.set_title(ctx);
    }

    /// Point the camera at a newly shown image: afresh, or with zoom lock where it was on the last one.
    fn enter_view(&mut self, size: [u32; 2]) {
        let (img, vp, old) = ([size[0] as f32, size[1] as f32], self.canvas.viewport(), self.view_img);
        let carried = self.settings.zoom_lock && old[0] > 0.0 && old[1] > 0.0;
        match self.view.mode {
            ZoomMode::Free | ZoomMode::Actual if carried => {
                self.view.center = [self.view.center[0] / old[0] * img[0], self.view.center[1] / old[1] * img[1]];
                self.view.clamp(img, vp);
            }
            mode if carried => self.view.set_mode(mode, img, vp),
            _ => self.view = View::new(self.start_mode(), img, vp),
        }
        self.view_img = img;
    }

    fn set_title(&mut self, ctx: &egui::Context) {
        let pending = self.want.as_ref().and_then(|_| self.listing.get(self.index)).map(|e| e.name.as_str());
        let paged = self
            .current
            .as_ref()
            .filter(|c| c.slot.pages > 1)
            .map(|c| format!("{} (page {} of {})", c.name, c.page + 1, c.slot.pages));
        let title = match paged.as_deref().or(self.current.as_ref().map(|c| c.name.as_str())).or(pending) {
            Some(name) => format!("{name} - Glint"),
            None => "Glint".to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// True when `path` is on screen and up to date.
    fn showing(&self, path: &Path) -> bool {
        self.current.as_ref().is_some_and(|c| !c.stale && c.path.as_deref() == Some(path))
    }

    /// File the view refers to, even when it failed to decode (so it can still be deleted or renamed).
    fn target(&self) -> Option<PathBuf> {
        match (&self.want, &self.current) {
            (Some(want), _) => Some(want.clone()),
            (None, Some(cur)) => cur.path.clone(),
            (None, None) => None,
        }
    }

    fn is_loading(&self) -> bool {
        match &self.want {
            Some(want) => !self.showing(want) && self.error.is_none(),
            None => false,
        }
    }

    fn go(&mut self, ctx: &egui::Context, index: Option<usize>) {
        if let Some(i) = index {
            let wrap = self.settings.wrap_navigation;
            self.dir = if self.listing.next_index(self.index, wrap) == Some(i) {
                1
            } else if self.listing.prev_index(self.index, wrap) == Some(i) {
                -1
            } else {
                0
            };
            self.slideshow.manual_nav(i);
            self.show(ctx, i);
            self.fix_compare();
        }
    }

    /// Decode `path` again, keeping the old picture up until the new one arrives.
    fn refresh(&mut self, path: &Path) {
        let key = path.to_path_buf();
        self.cache.remove(&key);
        self.thumbs.remove(&key);
        self.thumb_failed.remove(&key);
        self.failed.remove(&key);
        self.uploads.retain(|(p, ..)| *p != key);
        if self.want.as_deref() == Some(path) {
            if let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(path)) {
                cur.stale = true;
            }
            self.error = None;
            self.loader.request(key, Priority::Current);
        }
    }

    // ------------------------------------------------------------ per-frame work

    fn poll_loader(&mut self, ctx: &egui::Context) {
        if let Some(early) = &self.early {
            // While the first-frame window shows the picture, this window's first frame must show it too, or
            // the picture would blink when the windows change places. It is on its way: it was drawn there
            // just before it was sent here. A picture that is not on show there yet is no longer drawn there,
            // and this window goes on as usual, with the preview and the loading bar.
            let got = if self.handover && self.frame_no == 1 && crate::first::settle() {
                early.rx.recv_timeout(HANDOVER_WAIT).map_err(|e| match e {
                    mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
                    mpsc::RecvTimeoutError::Disconnected => mpsc::TryRecvError::Disconnected,
                })
            } else {
                early.rx.try_recv()
            };
            match got {
                Ok((job, ms)) => {
                    let path = self.listing.index_of(&early.path).and_then(|i| self.listing.get(i)).map(|e| e.path.clone());
                    self.early = None;
                    self.loader.hold_background(false);
                    if let Some(path) = path {
                        self.finish(ctx, path, Priority::Current, job, ms);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(4)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.early = None;
                    self.loader.hold_background(false);
                    if let Some(path) = self.want.clone().filter(|p| !self.showing(p)) {
                        self.loader.request(path, Priority::Current);
                    }
                }
            }
        }
        while let Ok(msg) = self.preview_rx.try_recv() {
            // Not for a picture already on screen that is only being re-read (F5, changed on disk).
            let reread = self.current.as_ref().is_some_and(|c| c.path.as_deref() == Some(msg.path.as_path()));
            if self.want.as_deref() != Some(msg.path.as_path()) || self.showing(&msg.path) || reread {
                continue;
            }
            // No embedded preview? The filmstrip thumbnail does the same job.
            let tex = match msg.color {
                Some(color) => Some(ctx.load_texture("preview", color, TextureOptions::LINEAR)),
                None => self.thumbs.peek(&msg.path).cloned(),
            };
            if let Some(tex) = tex {
                self.enter_view(msg.size);
                self.preview = Some(Preview { path: msg.path, tex, size: msg.size });
            }
        }
        for done in self.loader.poll() {
            let ms = done.elapsed.as_secs_f32() * 1000.0;
            self.finish(ctx, done.path, done.priority, done.result, ms);
        }
        if let Some((path, full, ms)) = self.uploads.pop_front() {
            if self.keep.contains(&path) && !self.cache.contains(&path) {
                self.upload(ctx, &path, full, ms);
            }
        }
        if !self.uploads.is_empty() {
            ctx.request_repaint();
        }
    }

    /// A decode finished: show it, queue its texture upload, or record why it failed.
    fn finish(&mut self, ctx: &egui::Context, path: PathBuf, priority: Priority, job: Job, ms: f32) {
        match job {
            Job::Thumb(color) => {
                let bytes = color.pixels.len() * 4;
                let tex = ctx.load_texture("thumb", color, TextureOptions::LINEAR);
                self.thumbs.insert(path, tex, bytes);
            }
            Job::Full(full) => {
                if !full.lite {
                    if let Ok(mut asked) = self.shared.full_wanted.lock() {
                        asked.remove(&path);
                    }
                    // The full size of a picture that is in the cache at screen size replaces it there, and
                    // on screen when it is the one being looked at.
                    if self.cache.peek(&path).is_some_and(|slot| slot.lite) {
                        let shown = self.current.as_ref().is_some_and(|c| c.slot.lite && c.path.as_deref() == Some(path.as_path()));
                        let slot = self.upload(ctx, &path, *full, ms);
                        if shown {
                            self.upgrade_current(ctx, slot);
                        }
                        return;
                    }
                }
                let wanted = self.want.as_deref() == Some(path.as_path()) && !self.showing(&path);
                if full.size.0.max(full.size.1) > self.shared.max_side.load(Ordering::Relaxed) {
                    // Decoded before the GPU's texture limit was known and it turned out too big.
                    if wanted {
                        self.loader.request(path, Priority::Current);
                    }
                } else if wanted {
                    let slot = self.upload(ctx, &path, *full, ms);
                    self.activate(ctx, &path, slot);
                } else if self.keep.contains(&path) && !self.cache.contains(&path) {
                    self.uploads.push_back((path, *full, ms));
                }
            }
            Job::Failed(_) if priority == Priority::Thumbnail => {
                self.thumb_failed.insert(path);
            }
            Job::Failed(reason) => {
                if self.want.as_deref() == Some(path.as_path()) {
                    self.retire();
                    self.preview = None;
                    self.error = Some(open_error(&path, &reason));
                    self.set_title(ctx);
                }
                self.failed.insert(path, reason);
            }
        }
    }

    /// Zoom mode a freshly opened image starts in.
    fn start_mode(&self) -> ZoomMode {
        match self.settings.default_zoom {
            ZoomMode::Free => ZoomMode::Fit,
            mode => mode,
        }
    }

    fn poll_done(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.done_rx.try_recv() {
            match done {
                Done::Task { result, ok, written, saved } => {
                    if let Some(path) = &written {
                        self.saving.remove(path);
                    }
                    if let (Ok(()), Some(path)) = (&result, written) {
                        // Use the listing's spelling of the path (case can differ on Windows).
                        let index = self.listing.index_of(&path);
                        let path = index.and_then(|i| self.listing.get(i)).map_or(path, |e| e.path.clone());
                        // Record the new size and date, or the folder watcher would report our own write
                        // as a change a second later and reload the picture again.
                        if let (Some(entry), Ok(meta)) =
                            (index.and_then(|i| self.listing.entries.get_mut(i)), std::fs::metadata(&path))
                        {
                            entry.size = meta.len();
                            entry.modified = meta.modified().ok();
                        }
                        if saved.is_some() {
                            // The edits are in the file now; applying them to the reloaded file would double them.
                            self.stash.remove(&path);
                            if let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(path.as_path())) {
                                cur.stale = true;
                            }
                        }
                        self.refresh(&path);
                    }
                    self.report(result, &ok);
                    if self.quit_when_saved && self.saving.is_empty() {
                        self.quit_when_saved = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Done::Batch { report, total } => {
                    self.batch_run = None;
                    for path in &report.written {
                        self.cache.remove(path);
                        self.thumbs.remove(path);
                        self.thumb_failed.remove(path);
                        self.failed.remove(path);
                        self.marks.borrow_mut().remove(path);
                        if self.listing.index_of(path).is_some() {
                            self.refresh(path); // replaced in place
                        }
                    }
                    let (written, failed) = (report.written.len(), report.failed.len());
                    let stopped = written + report.skipped + failed < total;
                    let skipped = if report.skipped > 0 { format!(", {} skipped", report.skipped) } else { String::new() };
                    match report.failed.first() {
                        Some((path, reason)) => self.toasts.push(
                            ToastKind::Error,
                            format!("{written} converted, {failed} failed{skipped}. {}: {reason}", file_name(path)),
                        ),
                        None if stopped => self.toasts.push(ToastKind::Info, format!("Stopped after {written} of {total} pictures")),
                        None if written == 1 => self.toasts.push(ToastKind::Success, format!("1 picture converted{skipped}")),
                        None => self.toasts.push(ToastKind::Success, format!("{written} pictures converted{skipped}")),
                    }
                }
                Done::ArchivePage(page) => self.open_plain(ctx, &page, false),
                Done::Archive { name, result } => {
                    self.unpacking = None;
                    match result {
                        Ok(unpacked) => {
                            // Show the pages that arrived after the first one, staying on the picture in view.
                            if self.listing.dir == unpacked.dir && self.listing.len() != unpacked.files.len() {
                                if let Some(at) = self.target().or_else(|| unpacked.files.first().cloned()) {
                                    self.open_plain(ctx, &at, false);
                                }
                            }
                            let pages = unpacked.files.len();
                            let lost = match unpacked.skipped {
                                0 => String::new(),
                                n => format!(" {n} could not be read."),
                            };
                            self.toasts.push(
                                ToastKind::Info,
                                format!("{name}: {pages} pages.{lost} These are copies; changes are not written back into the archive."),
                            );
                        }
                        Err(reason) => self.toasts.push(ToastKind::Error, format!("Could not open {name}: {reason}")),
                    }
                }
                Done::Note(text) => self.toasts.push(ToastKind::Info, text),
                Done::Restored { count, failed } => {
                    // The folder watcher lists them again within a couple of seconds; a library is not a
                    // folder, so it puts them back itself.
                    if let Some(mut view) = self.lib.take() {
                        if view.bring_back() {
                            self.library_listing(ctx, view);
                        } else {
                            self.lib = Some(view);
                        }
                    }
                    match failed {
                        Some(e) => self.toasts.push(ToastKind::Error, format!("Could not bring everything back: {e}")),
                        None if count == 1 => self.toasts.push(ToastKind::Success, "Picture brought back"),
                        None => self.toasts.push(ToastKind::Success, format!("{count} pictures brought back")),
                    }
                }
                Done::Moved { paths, landed, asked, failed, dir, rejected } => {
                    for path in &paths {
                        self.saving.remove(path);
                    }
                    let count = landed.len();
                    let moved = &paths[..count.min(paths.len())];
                    for path in moved {
                        self.marks.borrow_mut().remove(path);
                    }
                    // A photo of a Google Photos library that was moved away still has its album copies.
                    let stays = !rejected && self.lib.as_ref().is_some_and(|view| moved.iter().any(|p| !view.copies(p).is_empty()));
                    if rejected && !landed.is_empty() {
                        self.last_reject = landed;
                        self.last_reject_asked = asked;
                    }
                    self.forget(ctx, moved);
                    let place = file_name(&dir);
                    match failed {
                        None if stays => self.toasts.push(
                            ToastKind::Info,
                            format!("Moved to {place}. A copy is still in its album in the export, so the photo shows again next time"),
                        ),
                        None if rejected && asked == 1 => {
                            self.toasts.push(ToastKind::Success, "Rejected (moved to _Rejected). Ctrl+Z brings it back")
                        }
                        None if rejected => self
                            .toasts
                            .push(ToastKind::Success, format!("{asked} pictures moved to _Rejected. Ctrl+Z brings them back")),
                        Some(e) if count == 0 => self.toasts.push(ToastKind::Error, format!("Could not move: {e}")),
                        Some(e) => self.toasts.push(ToastKind::Error, format!("Moved {count} to {place}, then stopped: {e}")),
                        None if asked == 1 => self.toasts.push(ToastKind::Success, format!("Moved to {place}")),
                        None => self.toasts.push(ToastKind::Success, format!("Moved {asked} pictures to {place}")),
                    }
                }
                Done::Page { path, page, result, ms } => self.show_page(ctx, &path, page, result, ms),
                Done::TakeoutPlan(plan) => {
                    if let Some(prompt) = &mut self.takeout_prompt {
                        prompt.plan = Some(plan);
                    }
                }
                Done::TakeoutImported(result) => {
                    self.takeout_run = None;
                    match result {
                        Ok(report) => {
                            let mut text = format!("Unpacked {}", counted(report.files, "file"));
                            if report.already_there > 0 {
                                text.push_str(&format!(", {} were already there", report.already_there));
                            }
                            if report.failed > 0 {
                                text.push_str(&format!(", {} could not be read", report.failed));
                            }
                            let kind = if report.failed > 0 { ToastKind::Info } else { ToastKind::Success };
                            self.toasts.push(kind, text);
                            let roots = glint_takeout::find_roots(&report.root);
                            let roots = if roots.is_empty() { vec![report.root.clone()] } else { roots };
                            self.open_library(ctx, roots, report.root);
                        }
                        Err(text) => self.toasts.push(ToastKind::Error, text),
                    }
                }
                Done::Library { result, dir } => {
                    self.takeout_run = None;
                    match result {
                        Ok(library) => self.show_library(ctx, library, dir),
                        Err(text) if text.is_empty() => {}
                        Err(text) => self.toasts.push(ToastKind::Error, format!("Could not read the export: {text}")),
                    }
                }
                Done::Anim { path, anim } => {
                    let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(path.as_path())) else {
                        continue;
                    };
                    if let Some(anim) = anim {
                        cur.frames = vec![None; anim.frames.len()];
                        cur.player = Some(Player::new(&anim));
                        cur.anim = Some(Arc::new(anim));
                        cur.frame = 0;
                        cur.fresh = true;
                    }
                }
                Done::Edit { generation, path, image, color } => {
                    let nearest = self.settings.pixel_grid && self.view.zoom >= NEAREST_ZOOM;
                    if let Some(cur) = self.current.as_mut().filter(|c| c.path == path && c.generation == generation) {
                        cur.set_edited(ctx, image, color, nearest);
                    }
                }
            }
        }
    }

    fn poll_folder(&mut self, ctx: &egui::Context) {
        let Some(watcher) = &mut self.watcher else { return };
        ctx.request_repaint_after(Duration::from_secs(2));
        if !watcher.poll() || self.listing.dir.as_os_str().is_empty() {
            return;
        }
        let (sort, ascending) = (self.settings.sort, self.settings.sort_ascending);
        let Ok(mut listing) = Listing::scan(&self.listing.dir, sort, ascending) else { return };

        // Anything that vanished or was rewritten must not be served from the caches.
        let fresh: HashMap<&Path, (u64, Option<SystemTime>)> =
            listing.entries.iter().map(|e| (e.path.as_path(), (e.size, e.modified))).collect();
        let changed: Vec<PathBuf> = self
            .listing
            .entries
            .iter()
            .filter(|old| fresh.get(old.path.as_path()) != Some(&(old.size, old.modified)))
            .map(|old| old.path.clone())
            .collect();
        drop(fresh);
        self.thumb_failed.clear();
        self.failed.clear();

        let wanted = self.want.clone();
        let mut index = wanted.as_deref().and_then(|p| listing.index_of(p));
        if let (None, Some(path)) = (index, wanted.as_deref()) {
            // Opened by hand although a folder scan skips it (hidden, or an unusual extension).
            if path.exists() {
                if let Ok((with_file, i)) = Listing::open_for_file(path, sort, ascending) {
                    listing = with_file;
                    index = Some(i);
                }
            }
        }
        self.listing = listing;
        self.listing_changed();
        // Edits set aside for a file that has since changed or gone no longer fit it.
        self.stash.retain(|path, _| !changed.contains(path));
        self.slideshow.set_len(self.listing.len());
        match (index, wanted) {
            (Some(i), _) => self.index = i,
            (None, Some(_)) if self.listing.is_empty() => self.clear_current(ctx),
            (None, Some(_)) => self.show(ctx, self.index.min(self.listing.len() - 1)),
            // A pasted image (or nothing) is on screen: leave it alone.
            (None, None) if self.current.is_none() && !self.listing.is_empty() => self.show(ctx, 0),
            (None, None) => self.index = self.index.min(self.listing.len().saturating_sub(1)),
        }
        for path in &changed {
            let on_screen = self.current.as_ref().is_some_and(|c| c.path.as_deref() == Some(path.as_path()));
            let unsaved = on_screen && (self.crop.is_some() || self.current.as_ref().is_some_and(|c| c.dirty()));
            if !unsaved {
                self.refresh(path);
            }
        }
        self.slideshow.manual_nav(self.index);
        self.preload();
    }

    fn tick_animation(&mut self, ctx: &egui::Context, dt: f32) {
        let max_side = self.shared.max_side.load(Ordering::Relaxed);
        let Some(cur) = &mut self.current else { return };
        if cur.edited.is_some() {
            return;
        }
        let (Some(anim), Some(player)) = (&cur.anim, &mut cur.player) else { return };
        if anim.frames.is_empty() {
            return;
        }
        if !std::mem::take(&mut cur.fresh) {
            player.advance(dt as f64 * 1000.0);
        }
        let wait = player.time_until_next_ms();
        if wait.is_finite() {
            ctx.request_repaint_after(Duration::from_secs_f64((wait / 1000.0).max(0.001)));
        }
        let i = player.frame_index().min(anim.frames.len() - 1);
        if cur.frames.get(i).is_some_and(|t| t.is_none()) {
            let lean = anim.frames.iter().map(|f| f.image.byte_len()).sum::<usize>() > FRAME_TEXTURE_BUDGET;
            if lean {
                cur.frames.iter_mut().for_each(|t| *t = None);
            }
            let color = gpu_image(&anim.frames[i].image, max_side);
            cur.frames[i] = Some(ctx.load_texture("frame", color, TextureOptions::LINEAR));
        }
        cur.frame = i;
    }

    fn tick_slideshow(&mut self, ctx: &egui::Context, dt: f32) {
        if !self.slideshow.is_running() {
            return;
        }
        let next = self.slideshow.peek_next().and_then(|i| self.listing.get(i)).map(|e| e.path.clone());
        let ready = match &next {
            Some(path) => {
                let ready = self.cache.contains(path)
                    || self.failed.contains_key(path)
                    || self.uploads.iter().any(|(p, ..)| p == path);
                if !ready {
                    self.loader.request(path.clone(), Priority::Neighbor);
                    if !self.keep.contains(path) {
                        self.keep.push(path.clone());
                    }
                }
                ready
            }
            None => true,
        };
        if let Some(i) = self.slideshow.tick(dt, ready) {
            self.fade = self.current.as_ref().map(|c| (c.texture(self.view.zoom), c.size()));
            self.crossfade.start();
            self.fade_started = true;
            self.show(ctx, i);
        }
        if self.slideshow.is_running() {
            ctx.request_repaint_after(Duration::from_secs_f32(self.slideshow.time_to_next_s().clamp(0.02, 0.5)));
        } else {
            self.toasts.push(ToastKind::Info, "Slideshow finished");
        }
    }

    /// Linear filtering normally, nearest once zoomed far in (when the pixel grid option is on).
    fn sync_filter(&mut self) {
        let want = self.settings.pixel_grid && self.view.zoom >= NEAREST_ZOOM;
        let Some(cur) = &mut self.current else { return };
        if cur.animating() {
            return;
        }
        match &mut cur.edited {
            Some(e) if e.nearest != want => {
                let corner = if e.image.is_empty() { [0; 4] } else { e.image.pixel(0, 0) };
                set_filter(&mut e.tex, egui::Color32::from_rgba_unmultiplied(corner[0], corner[1], corner[2], corner[3]), want);
                e.nearest = want;
            }
            None if cur.slot.nearest.get() != want => {
                let corner = cur.slot.pixels.corner();
                if cur.slot.tex_scale >= 1.0 {
                    set_filter(&mut cur.slot.tex, corner, want);
                    cur.slot.nearest.set(want);
                } else if let Some(full) = cur.slot.full.borrow_mut().as_mut() {
                    set_filter(full, corner, want);
                    cur.slot.nearest.set(want);
                }
            }
            _ => {}
        }
    }

    /// Upload the full-resolution texture of a big image once the zoom needs it, or when the picture has
    /// rested on screen for a moment, so that zooming in later starts without a hitch.
    fn sync_full(&mut self, ctx: &egui::Context, now: Instant) {
        let zoom = self.view.zoom;
        let nearest = self.settings.pixel_grid && zoom >= NEAREST_ZOOM;
        let busy = self.is_loading() || !self.uploads.is_empty() || ctx.input(|i| i.pointer.any_down());
        let Some(cur) = &self.current else { return };
        if cur.slot.tex_scale >= 1.0 || cur.edited.is_some() || cur.animating() || cur.slot.full.borrow().is_some() {
            return;
        }
        let needed = zoom > cur.slot.tex_scale * cur.slot.scale * 1.001;
        let rested = now.duration_since(cur.shown_at);
        if !needed && (busy || rested < FULL_TEXTURE_DELAY) {
            ctx.request_repaint_after(FULL_TEXTURE_DELAY.saturating_sub(rested).max(Duration::from_millis(30)));
            return;
        }
        let color = cur.slot.pixels.for_upload();
        let tex = ctx.load_texture("image-full", egui::ImageData::Color(color), tex_options(nearest));
        *cur.slot.full.borrow_mut() = Some(tex);
        cur.slot.nearest.set(nearest);
        if needed {
            ctx.request_repaint();
        }
    }

    /// Show the current edits now (on a reduced copy if the image is big) and schedule the exact result.
    fn rebuild_edit(&mut self, ctx: &egui::Context) {
        let nearest = self.settings.pixel_grid && self.view.zoom >= NEAREST_ZOOM;
        let max_side = self.shared.max_side.load(Ordering::Relaxed);
        let Some(cur) = &mut self.current else { return };
        cur.hist = None;
        cur.generation += 1;
        cur.refine_at = None;
        if !cur.dirty() {
            cur.edited = None;
            return;
        }
        let base = cur.slot.image();
        let image = if base.width as usize * base.height as usize > PREVIEW_PIXELS {
            let preview = cur
                .preview
                .get_or_insert_with(|| {
                    Arc::new(
                        glint_resize::downscale_to_fit(&base, PREVIEW_SIDE, Filter::Bilinear)
                            .unwrap_or_else(|| (*base).clone()),
                    )
                })
                .clone();
            cur.refine_at = Some(Instant::now() + Duration::from_millis(250));
            ctx.request_repaint_after(Duration::from_millis(260));
            apply_edit(&preview, &cur.edit, cur.slot.original_size)
        } else {
            apply_edit(&base, &cur.edit, cur.slot.original_size)
        };
        let color = gpu_image(&image, max_side);
        cur.set_edited(ctx, image, color, nearest);
    }

    /// Once the sliders rest, compute the full-resolution edit off the UI thread.
    fn refine_edit(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(cur) = &mut self.current else { return };
        if !cur.refine_at.is_some_and(|at| now >= at) {
            return;
        }
        cur.refine_at = None;
        let (base, edit, generation, path) = (cur.slot.image(), cur.edit, cur.generation, cur.path.clone());
        let full = cur.slot.original_size;
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        let max_side = self.shared.max_side.load(Ordering::Relaxed);
        std::thread::spawn(move || {
            let image = apply_edit(&base, &edit, full);
            let color = gpu_image(&image, max_side);
            let _ = tx.send(Done::Edit { generation, path, image, color });
            ctx.request_repaint();
        });
    }

    /// Put Glint in the "Open with" list, then hand over to Windows: only the user may pick a default app.
    fn become_default(&mut self, ctx: &egui::Context) {
        self.settings.offered_default = true;
        self.mark_dirty(ctx);
        let registered = std::env::current_exe().map_err(glint_core::GlintError::from).and_then(|exe| glint_shellreg::register(&exe));
        match registered {
            Ok(()) => {
                let _ = glint_shellreg::open_default_apps_settings();
                self.toasts.push(
                    ToastKind::Success,
                    "Glint is now in the \"Open with\" list. Windows asks you to pick it yourself: choose Glint under Default apps",
                );
            }
            Err(e) => self.toasts.push(ToastKind::Error, format!("Could not set Glint up as a photo viewer: {e}")),
        }
    }

    /// Asked once, on the first start: a small card in the corner, not a dialog in the way.
    fn first_run_offer(&mut self, ctx: &egui::Context) {
        if self.settings.offered_default || !self.offer_default {
            return;
        }
        let mut answer = None;
        egui::Area::new(egui::Id::new("first_run_offer"))
            .anchor(egui::Align2::LEFT_BOTTOM, [12.0, -110.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label("Open your photos with Glint from now on?");
                    ui.weak("It joins the \"Open with\" list; you confirm the default in Windows.");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Yes, set it up").clicked() {
                            answer = Some(true);
                        }
                        if ui.button("Not now").clicked() {
                            answer = Some(false);
                        }
                    });
                });
            });
        match answer {
            Some(true) => self.become_default(ctx),
            Some(false) => {
                self.settings.offered_default = true;
                self.mark_dirty(ctx);
                self.toasts.push(ToastKind::Info, "You can do it later from the command palette (Ctrl+K)");
            }
            None => {}
        }
    }

    fn mark_dirty(&mut self, ctx: &egui::Context) {
        self.autosave.mark_dirty();
        ctx.request_repaint_after(Duration::from_millis(1100));
    }

    fn apply_settings(&mut self, ctx: &egui::Context) {
        glint_ui_theme::apply(ctx, self.settings.theme);
        self.dark = glint_ui_theme::is_dark(self.settings.theme);
        self.slideshow.configure(
            self.interval_override.unwrap_or(self.settings.slideshow_interval_s),
            self.settings.slideshow_shuffle,
            self.settings.slideshow_loop,
        );
        self.cache.set_max_bytes(cache_budget(&self.settings));
        if (self.settings.sort, self.settings.sort_ascending) != (self.listing.sort, self.listing.ascending) {
            self.resort(ctx);
        }
        self.mark_dirty(ctx);
    }

    /// "Follow Windows" has to notice the system switching between light and dark while we run.
    fn follow_system_theme(&mut self, ctx: &egui::Context, now: Instant) {
        if self.settings.theme != ThemeMode::System {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(2));
        if now.duration_since(self.theme_checked) < Duration::from_secs(1) {
            return;
        }
        self.theme_checked = now;
        let dark = glint_ui_theme::is_dark(ThemeMode::System);
        if dark != self.dark {
            self.dark = dark;
            glint_ui_theme::apply(ctx, ThemeMode::System);
        }
    }

    fn track_window(&mut self, ctx: &egui::Context) {
        if !self.settings.remember_window || self.fullscreen {
            return;
        }
        let (outer, inner, maximized, minimized) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.maximized.unwrap_or(false), v.minimized.unwrap_or(false))
        });
        let (Some(outer), Some(inner)) = (outer, inner) else { return };
        if minimized || outer.min.x < -30_000.0 || inner.width() < 100.0 {
            return;
        }
        let state = match (maximized, self.settings.window) {
            (true, Some(prev)) => WindowState { maximized: true, ..prev },
            _ => WindowState { x: outer.min.x, y: outer.min.y, width: inner.width(), height: inner.height(), maximized },
        };
        if self.settings.window != Some(state) {
            self.settings.window = Some(state);
            self.mark_dirty(ctx);
        }
    }

    /// Remember where the window stands and where the picture area is inside it, for the next launch's first
    /// frame. Only the plain picture view counts: that is what a launch opens.
    fn track_layout(&mut self, ctx: &egui::Context) {
        let strip_shown = std::mem::take(&mut self.strip_shown);
        let (Some(window), Some(canvas)) = (self.window, self.canvas_rect.take()) else { return };
        if self.fullscreen || ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
            return;
        }
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        // A chequered background is not something the first frame draws.
        let layout = glint_ui_theme::canvas_color(self.settings.background, self.dark).and_then(|canvas_color| {
            // The filmstrip is kept apart from the other bars: a picture alone in its folder has none.
            let filmstrip = (Filmstrip::height(self.settings.thumb_size as f32) * ctx.pixels_per_point()).round() as i32;
            let mut insets = crate::first::insets_px(ctx.screen_rect(), canvas, ctx.pixels_per_point());
            if strip_shown {
                insets[3] = (insets[3] - filmstrip).max(0);
            }
            Some(glint_core::FirstFrame {
                window: crate::native::restored_rect(window)?,
                insets,
                filmstrip,
                canvas_rgb: rgb(canvas_color),
                panel_rgb: rgb(ctx.style().visuals.panel_fill),
            })
        });
        if self.settings.first_frame != layout {
            self.settings.first_frame = layout;
            self.mark_dirty(ctx);
        }
    }

    fn sizes(&self) -> ([f32; 2], [f32; 2]) {
        // While the wanted image decodes its preview is what the camera looks at.
        let preview = self.preview.as_ref().filter(|p| self.want.as_deref() == Some(p.path.as_path()) && !self.showing(&p.path));
        let [w, h] = match (preview, &self.current) {
            (Some(p), _) => p.size,
            (None, Some(c)) => c.size(),
            (None, None) => [0, 0],
        };
        let img = [w as f32, h as f32];
        match &self.compare {
            Some(compare) => (compare.widget.reference_size().unwrap_or(img), compare.widget.pane_viewport()),
            None => (img, self.canvas.viewport()),
        }
    }

    // ------------------------------------------------------------ commands

    fn run(&mut self, ctx: &egui::Context, cmd: Command) {
        use Command::*;
        // Mid-crop only viewing commands make sense; everything else would act on a half-finished edit.
        let viewing = matches!(
            cmd,
            ZoomIn | ZoomOut | ZoomFit | ZoomFill | ZoomActual | ToggleCrop | ToggleFullscreen | CommandPalette | Quit
        );
        if self.crop.is_some() && !viewing && cmd != ToggleGallery {
            return;
        }
        if let Some(compare) = &self.compare {
            match cmd {
                Next | Prev | First | Last | GoTo(_) if compare.active == 1 => return self.compare_go(&cmd),
                Undo if !self.last_reject.is_empty() => {}
                // Two pictures are on screen: commands that change one picture's pixels wait.
                RotateCw | RotateCcw | FlipH | FlipV | ToggleCrop | Undo | Redo | Save | SaveAs | Resize | SetWallpaper | Print
                | ToggleAdjust | ToggleInfo | Paste | ToggleSlideshow | ToggleAnimation | NextFrame | PrevFrame => return,
                ToggleGallery | OpenFileDialog | OpenPath(_) => self.end_compare(),
                _ => {}
            }
        }
        if self.gallery_open {
            match cmd {
                // The grid has no camera: the zoom keys resize its cells instead.
                ZoomIn | ZoomOut => {
                    let step = if cmd == ZoomIn { 24.0 } else { -24.0 };
                    self.settings.gallery_cell =
                        (self.settings.gallery_cell + step).clamp(glint_ui_gallery::MIN_CELL, glint_ui_gallery::MAX_CELL);
                    return self.mark_dirty(ctx);
                }
                Undo if !self.last_reject.is_empty() => {}
                // Commands about the one picture on the canvas make no sense while the grid covers it.
                ZoomFit | ZoomFill | ZoomActual | RotateCw | RotateCcw | FlipH | FlipV | ToggleCrop | Undo | Redo | Save
                | SaveAs | Resize | CopyImage | SetWallpaper | Print | ToggleAdjust | ToggleInfo | ToggleAnimation | NextFrame
                | PrevFrame | Paste | ToggleFilmstrip | ToggleZoomLock | TogglePixelGrid | ToggleCompare => return,
                ToggleSlideshow => self.gallery_open = false,
                _ => {}
            }
        }
        let (img, vp) = self.sizes();
        let wrap = self.settings.wrap_navigation;
        // In the grid or the compare view no single picture is being edited, so Undo means the last reject.
        let grid = self.gallery_open || self.compare.is_some();
        match cmd {
            OpenFileDialog => {
                let dir = (!self.listing.dir.as_os_str().is_empty()).then_some(self.listing.dir.as_path());
                if let Some(path) = crate::native::pick_image(dir) {
                    self.open_path(ctx, &path);
                }
            }
            OpenFolder => {
                let dir = (!self.listing.dir.as_os_str().is_empty()).then_some(self.listing.dir.as_path());
                if let Some(path) = crate::native::pick_folder(dir, "Folder to browse") {
                    self.open_path(ctx, &path);
                }
            }
            OpenPath(path) => self.open_path(ctx, &path),
            Reload => {
                if let Some(path) = self.want.clone() {
                    self.refresh(&path);
                }
            }
            Next => self.go(ctx, self.listing.next_index(self.index, wrap)),
            Prev => self.go(ctx, self.listing.prev_index(self.index, wrap)),
            First => self.go(ctx, (!self.listing.is_empty()).then_some(0)),
            Last => self.go(ctx, self.listing.len().checked_sub(1)),
            GoTo(i) => self.go(ctx, (i < self.listing.len()).then_some(i)),
            ZoomIn => self.view.step(1, img, vp),
            ZoomOut => self.view.step(-1, img, vp),
            ZoomFit => self.view.set_mode(ZoomMode::Fit, img, vp),
            ZoomFill => self.view.set_mode(ZoomMode::Fill, img, vp),
            ZoomActual => self.view.set_mode(ZoomMode::Actual, img, vp),
            RotateCw | RotateCcw => {
                let clockwise = cmd == RotateCw;
                self.change_edit(ctx, |e| {
                    // Edits are applied rotate-then-flip, so a single mirror reverses the turn the user sees.
                    let mirrored = e.flip_h != e.flip_v;
                    e.rot = if clockwise != mirrored { e.rot.cw() } else { e.rot.ccw() };
                    e.resize = e.resize.map(|[w, h]| [h, w]);
                });
            }
            FlipH => self.change_edit(ctx, |e| e.flip_h = !e.flip_h),
            FlipV => self.change_edit(ctx, |e| e.flip_v = !e.flip_v),
            ToggleCrop => {
                if self.crop.take().is_some() {
                    return;
                }
                self.gallery_open = false;
                let Some(cur) = self.editable().filter(|c| !c.slot.animated) else { return };
                let [w, h] = cur.size();
                let mut state = CropState::new([w, h]);
                // Start a little inside the edges so the selection can be moved as well as resized.
                state.set_rect([w / 10, h / 10, (w - 2 * (w / 10)).max(1), (h - 2 * (h / 10)).max(1)]);
                self.crop = Some(state);
                self.slideshow.stop();
                self.view.set_mode(ZoomMode::Fit, [w as f32, h as f32], vp);
            }
            Undo if !self.last_reject.is_empty() && (grid || self.editable().is_none_or(|c| c.undo.is_empty())) => {
                let files = std::mem::take(&mut self.last_reject);
                let asked = self.last_reject_asked;
                let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let (mut count, mut failed) = (0, None);
                    for (was, is) in &files {
                        match put_back(is, was) {
                            Ok(back) => {
                                let _ = glint_xmp::follow_rename(is, &back);
                                count += 1;
                            }
                            Err(e) => {
                                failed = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    let count = if failed.is_none() { asked } else { count };
                    let _ = tx.send(Done::Restored { count, failed });
                    ctx.request_repaint();
                });
            }
            SetRating(stars) => self.set_rating(ctx, stars),
            Reject => {
                let paths = self.targets();
                let Some(dir) = paths.first().and_then(|p| p.parent()).map(|d| d.join("_Rejected")) else { return };
                self.move_files(ctx, paths, dir, true);
            }
            ToggleCompare => self.toggle_compare(ctx),
            BatchConvert => self.batch_open(),
            Undo | Redo => {
                let Some(cur) = self.editable() else { return };
                let (from, to) = if cmd == Undo { (&mut cur.undo, &mut cur.redo) } else { (&mut cur.redo, &mut cur.undo) };
                let Some(edit) = from.pop() else { return };
                to.push(cur.edit);
                let before = cur.size();
                cur.edit = edit;
                let after = cur.size();
                self.rebuild_edit(ctx);
                if after != before {
                    self.fit_resized(after);
                }
            }
            Save => self.save(ctx, false),
            ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            ToggleFilmstrip => {
                self.settings.show_filmstrip = !self.settings.show_filmstrip;
                self.mark_dirty(ctx);
            }
            ToggleInfo => {
                self.settings.show_info = !self.settings.show_info;
                self.mark_dirty(ctx);
            }
            ToggleAdjust => self.show_adjust = !self.show_adjust,
            TogglePixelGrid => {
                self.settings.pixel_grid = !self.settings.pixel_grid;
                self.mark_dirty(ctx);
            }
            ToggleSlideshow => {
                if self.slideshow.is_running() {
                    self.slideshow.stop();
                } else if self.listing.len() > 1 {
                    self.slideshow.start(self.listing.len(), self.index);
                    self.toasts.push(ToastKind::Info, "Slideshow started. Press S or Esc to stop.");
                }
            }
            ToggleAnimation | NextFrame | PrevFrame => {
                if let Some(player) = self.current.as_mut().and_then(|c| c.player.as_mut()) {
                    match cmd {
                        ToggleAnimation => player.set_playing(!player.is_playing()),
                        NextFrame => player.step(1),
                        _ => player.step(-1),
                    }
                } else if cmd != ToggleAnimation {
                    self.turn_page(ctx, if cmd == NextFrame { 1 } else { -1 });
                }
            }
            Delete => {
                let paths = self.targets();
                if paths.is_empty() {
                    return;
                }
                if paths.iter().any(|p| self.saving.contains(p)) {
                    return self.toasts.push(ToastKind::Info, "Still saving this file");
                }
                self.slideshow.stop();
                if self.settings.confirm_delete {
                    self.dont_ask = false;
                    self.pending_delete = paths;
                } else {
                    self.delete(ctx, &paths);
                }
            }
            Rename => {
                if let Some(path) = self.single_target() {
                    if self.saving.contains(&path) {
                        return self.toasts.push(ToastKind::Info, "Still saving this file");
                    }
                    self.slideshow.stop();
                    let dialog = RenameDialog::new(&file_name(&path));
                    self.rename = Some((path, dialog));
                }
            }
            SaveAs => self.save_as(ctx),
            Resize => {
                let Some(cur) = self.editable().filter(|c| !c.slot.animated) else { return };
                let size = cur.size();
                self.slideshow.stop();
                self.resize = Some(ResizeDialog::new(size));
            }
            ToggleGallery if self.gallery_open && self.lib.is_some() && self.listing.is_empty() => {
                self.toasts.push(ToastKind::Info, "No photos match these filters. Clear them to see the library");
            }
            ToggleGallery => {
                self.crop = None;
                self.gallery_open = !self.gallery_open;
                if self.gallery_open {
                    self.slideshow.stop();
                    self.gallery_focus = self.index;
                } else {
                    self.gallery.clear_selection();
                    self.gallery_selected = 0;
                }
            }
            ToggleZoomLock => {
                self.settings.zoom_lock = !self.settings.zoom_lock;
                let text = if self.settings.zoom_lock {
                    "Zoom and position now stay the same from picture to picture"
                } else {
                    "Each picture starts fitted to the window again"
                };
                self.toasts.push(ToastKind::Info, text);
                self.mark_dirty(ctx);
            }
            CopyTo | MoveTo => self.send_to_folder(ctx, cmd == MoveTo),
            CopyImage => {
                let Some(cur) = self.editable() else { return };
                let source = cur.source();
                self.spawn(ctx, "Image copied", None, None, move || source.with_pixels(glint_clipboard::copy_image));
            }
            CopyPath => {
                if let Some(path) = self.single_target() {
                    let result = glint_clipboard::copy_text(&path.to_string_lossy());
                    self.report(result, "Path copied");
                }
            }
            Paste => self.paste(ctx),
            ShowInExplorer => {
                if let Some(path) = self.single_target() {
                    let result = glint_fileops::show_in_explorer(&path);
                    self.report(result, "");
                }
            }
            OpenWith => {
                if let Some(path) = self.single_target() {
                    let result = glint_fileops::open_with_dialog(&path);
                    self.report(result, "");
                }
            }
            SetWallpaper => self.set_wallpaper(ctx),
            Print => self.print(ctx),
            SetSort(key) => {
                self.settings.sort = key;
                self.resort(ctx);
            }
            ToggleSortOrder => {
                self.settings.sort_ascending = !self.settings.sort_ascending;
                self.resort(ctx);
            }
            SetTheme(mode) => {
                self.settings.theme = mode;
                self.apply_settings(ctx);
            }
            SetBackground(bg) => {
                self.settings.background = bg;
                self.mark_dirty(ctx);
            }
            OpenSettings => self.show_settings = true,
            ShowShortcuts => self.show_shortcuts = true,
            ShowAbout => self.show_about = true,
            SetAsDefault => self.become_default(ctx),
            CheckUpdates => {
                let result = glint_fileops::open_url(RELEASES_URL);
                let version = env!("CARGO_PKG_VERSION");
                let text = format!("This is Glint {version}. The page with the latest version is opening in your browser.");
                self.report(result, &text);
            }
            CommandPalette => self.palette.open(),
            Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    /// Change the current image's edits as one undoable step.
    fn change_edit(&mut self, ctx: &egui::Context, change: impl FnOnce(&mut Edit)) {
        let Some(cur) = self.editable() else { return };
        let (before, old_size) = (cur.edit, cur.size());
        change(&mut cur.edit);
        if cur.edit == before {
            return;
        }
        cur.undo.push(before);
        if cur.undo.len() > 200 {
            cur.undo.remove(0);
        }
        cur.redo.clear();
        let size = cur.size();
        self.rebuild_edit(ctx);
        if size != old_size {
            self.fit_resized(size);
        }
    }

    /// The image changed shape (rotation, crop, undo): keep a fixed zoom mode fitted, re-centre a free one.
    fn fit_resized(&mut self, size: [u32; 2]) {
        let (size, vp) = ([size[0] as f32, size[1] as f32], self.canvas.viewport());
        self.view_img = size;
        if self.view.mode == ZoomMode::Free {
            self.view.center = [size[0] * 0.5, size[1] * 0.5];
            self.view.clamp(size, vp);
        } else {
            self.view.set_mode(self.view.mode, size, vp);
        }
    }

    fn apply_crop(&mut self, ctx: &egui::Context) {
        let Some(state) = self.crop.take() else { return };
        if state.is_whole_image() {
            return;
        }
        let Some(full) = self.editable().map(|c| c.slot.original_size) else { return };
        let rect = state.rect();
        self.change_edit(ctx, |e| {
            e.crop = Some(to_original(rect, e, full));
            // A resized picture keeps its scale: the selection's own size becomes the new target.
            e.resize = e.resize.map(|_| [rect[2].max(1), rect[3].max(1)]);
        });
        let (img, vp) = self.sizes();
        self.view.set_mode(ZoomMode::Fit, img, vp);
    }

    /// Write the edits back to the file on screen. Formats Glint cannot write go through "Save as".
    fn save(&mut self, ctx: &egui::Context, confirmed: bool) {
        let Some(cur) = self.editable() else { return };
        let (path, dirty, animated, source) = (cur.path.clone(), cur.dirty(), cur.slot.animated, cur.source());
        let (edit, pages) = (cur.edit, cur.slot.pages);
        let Some(path) = path else { return self.save_as(ctx) };
        if !dirty {
            return self.toasts.push(ToastKind::Info, "No changes to save");
        }
        if pages > 1 {
            // Writing this page over the file would throw the other pages away.
            self.toasts.push(ToastKind::Info, "This file has several pages: the changed page is saved as a new file");
            return self.save_as(ctx);
        }
        let format = SaveFormat::from_path(&path, self.settings.jpeg_quality);
        let Some(format) = format.filter(|_| !animated) else { return self.save_as(ctx) };
        if self.settings.confirm_overwrite && !confirmed {
            self.dont_ask = false;
            self.slideshow.stop();
            self.confirm_save = Some(path);
            return;
        }
        let ok = format!("Saved {}", file_name(&path));
        // A JPEG that was only turned or mirrored is saved by rewriting its orientation tag: instant, and
        // the picture data is not re-compressed.
        let only_turned = edit.crop.is_none() && edit.resize.is_none() && edit.adj.is_identity();
        let lossless = (only_turned && matches!(format, SaveFormat::Jpeg { .. })).then(|| turn_of(&edit));
        // In a Google Photos library the photo's album copies are the same photo: they get the saved version
        // too, or the next start would show the old one beside the new one.
        let copies = self.lib.as_ref().map_or_else(Vec::new, |view| view.copies(&path));
        let note = self.done_tx.clone();
        self.spawn(ctx, ok, Some(path.clone()), Some(edit), move || {
            let copies: Vec<_> = copies.into_iter().filter(|copy| glint_takeout::same_file(&path, copy)).collect();
            let saved = (|| {
                if let Some(turn) = lossless {
                    if glint_edit::rotate_jpeg_lossless(&path, turn)? {
                        return Ok(());
                    }
                }
                let keep_profile = !source.converted;
                source.with_pixels(|pixels| glint_edit::save_with_options(pixels, &path, format, Some(&path), keep_profile))
            })();
            if saved.is_ok() {
                let stale = copies.iter().filter(|copy| replace_with_copy(&path, copy).is_err()).count();
                if stale > 0 {
                    let text = "Saved, but a copy of this photo in an album of the export could not be replaced and keeps the old version";
                    let _ = note.send(Done::Note(text.to_owned()));
                }
            }
            saved
        });
    }

    /// Run slow work (encoding, clipboard, shell calls) on its own thread; the outcome arrives as a toast.
    /// `written` names a file the job creates or replaces, so stale cached copies of it are dropped.
    /// `saved` is the edit being baked into `written` by an in-place Save.
    fn spawn(
        &mut self,
        ctx: &egui::Context,
        ok: impl Into<String>,
        written: Option<PathBuf>,
        saved: Option<Edit>,
        job: impl FnOnce() -> glint_core::Result<()> + Send + 'static,
    ) {
        if let Some(path) = &written {
            self.saving.insert(path.clone());
        }
        let (tx, ctx, ok) = (self.done_tx.clone(), ctx.clone(), ok.into());
        std::thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(job))
                .unwrap_or_else(|_| Err(glint_core::GlintError::other("Something went wrong while working on this picture")));
            let _ = tx.send(Done::Task { result, ok, written, saved });
            ctx.request_repaint();
        });
    }

    /// Convert, resize or rename the selected pictures: opens the dialog that asks how.
    fn batch_open(&mut self) {
        if self.batch_run.is_some() {
            return self.toasts.push(ToastKind::Info, "A conversion is still running");
        }
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        self.slideshow.stop();
        let mut dialog = BatchDialog::new(paths.clone(), self.batch_last.clone());
        // Pages of an archive live in a cache that is cleaned up later: offer a folder beside the archive instead.
        if let Some(archive) = paths[0].parent().and_then(|dir| self.archives.get(dir)) {
            if let (Some(home), Some(stem)) = (archive.parent(), archive.file_stem()) {
                dialog.set_folder(home.join(stem));
            }
        }
        self.batch = Some((paths, dialog));
    }

    /// Copy or move the selected files into a folder the user picks (the last one used is offered first).
    fn send_to_folder(&mut self, ctx: &egui::Context, moving: bool) {
        let paths = self.targets();
        if paths.is_empty() {
            return;
        }
        self.slideshow.stop();
        let remembered = if moving { &self.settings.move_dir } else { &self.settings.copy_dir };
        let start = remembered.clone().filter(|d| d.is_dir()).or_else(|| paths[0].parent().map(Path::to_path_buf));
        let title = match (moving, paths.len()) {
            (true, 1) => "Move to folder".to_owned(),
            (true, n) => format!("Move {n} files to folder"),
            (false, 1) => "Copy to folder".to_owned(),
            (false, n) => format!("Copy {n} files to folder"),
        };
        let Some(dir) = crate::native::pick_folder(start.as_deref(), &title) else { return };
        if moving && (paths.iter().any(|p| self.saving.contains(p)) || paths.iter().any(|p| self.has_edits(p))) {
            return self.move_files(ctx, paths, dir, false); // says why it cannot be done
        }
        if moving && paths.iter().all(|p| p.parent() == Some(dir.as_path())) {
            return self.toasts.push(ToastKind::Info, "The files are already in that folder");
        }
        if moving {
            self.settings.move_dir = Some(dir.clone());
        } else {
            self.settings.copy_dir = Some(dir.clone());
        }
        self.mark_dirty(ctx);
        if moving {
            self.move_files(ctx, paths, dir, false);
        } else {
            let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
            let place = file_name(&dir);
            let ok = match paths.len() {
                1 => format!("Copied to {place}"),
                n => format!("Copied {n} files to {place}"),
            };
            std::thread::spawn(move || {
                let result = paths.iter().try_for_each(|path| {
                    let copy = glint_fileops::copy_to(path, &dir)?;
                    // The stars travel with the picture.
                    let _ = glint_xmp::follow_copy(path, &copy);
                    Ok(())
                });
                let _ = tx.send(Done::Task { result, ok, written: None, saved: None });
                ctx.request_repaint();
            });
        }
    }

    /// Move `paths` into `dir` on a background thread; the listing follows when it is done. Rejected files
    /// go to the `_Rejected` folder beside each of them instead, and take their album copies along.
    fn move_files(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, dir: PathBuf, rejected: bool) {
        if paths.is_empty() {
            return;
        }
        let asked = paths.len();
        let paths = self.with_partners(&paths, rejected);
        if paths.iter().any(|p| self.saving.contains(p)) {
            return self.toasts.push(ToastKind::Info, "Still saving this file");
        }
        if paths.iter().any(|p| self.has_edits(p)) {
            return self.toasts.push(ToastKind::Info, "Save or undo your changes before moving this picture");
        }
        self.slideshow.stop();
        self.saving.extend(paths.iter().cloned());
        let (tx, ctx) = (self.done_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (mut landed, mut failed) = (Vec::new(), None);
            for path in &paths {
                let to = if rejected { path.parent().unwrap_or(Path::new(".")).join("_Rejected") } else { dir.clone() };
                let moved = std::fs::create_dir_all(&to).map_err(glint_core::GlintError::from).and_then(|()| glint_fileops::move_to(path, &to));
                match moved {
                    Ok(now) => {
                        let _ = glint_xmp::follow_rename(path, &now);
                        landed.push((path.clone(), now));
                    }
                    Err(e) => {
                        failed = Some(e.to_string());
                        break;
                    }
                }
            }
            let _ = tx.send(Done::Moved { paths, landed, asked, failed, dir, rejected });
            ctx.request_repaint();
        });
    }

    fn report(&mut self, result: glint_core::Result<()>, ok: &str) {
        match result {
            Ok(()) if ok.is_empty() => {}
            Ok(()) => self.toasts.push(ToastKind::Success, ok),
            Err(e) => self.toasts.push(ToastKind::Error, e.to_string()),
        }
    }

    fn resort(&mut self, ctx: &egui::Context) {
        if !self.listing.is_empty() {
            self.index = self.listing.resort(self.settings.sort, self.settings.sort_ascending, self.index);
            self.listing_changed();
            self.slideshow.manual_nav(self.index);
            self.preload();
        }
        self.mark_dirty(ctx);
    }

    /// After the listing changed under us, point `index` back at the file on screen.
    fn reindex(&mut self) {
        if let Some(i) = self.want.as_deref().and_then(|p| self.listing.index_of(p)) {
            self.index = i;
        } else {
            self.index = self.index.min(self.listing.len().saturating_sub(1));
        }
        self.slideshow.set_len(self.listing.len());
        self.slideshow.manual_nav(self.index);
    }

    fn delete(&mut self, ctx: &egui::Context, paths: &[PathBuf]) {
        let (mut gone, mut failed) = (Vec::new(), None);
        let asked = paths.len();
        let paths = self.with_partners(paths, true);
        let pictures = paths.iter().filter(|p| glint_core::is_supported_path(p)).count();
        for path in &paths {
            match glint_fileops::delete_to_recycle_bin(path) {
                Ok(()) => {
                    let _ = glint_xmp::remove(path);
                    self.marks.borrow_mut().remove(path);
                    gone.push(path.clone())
                }
                Err(e) => {
                    failed = Some(e.to_string());
                    break;
                }
            }
        }
        let count = gone.len();
        self.forget(ctx, &gone);
        let copies = if pictures > asked { " (with the copies of it in the export)" } else { "" };
        match failed {
            Some(e) => self.toasts.push(ToastKind::Error, format!("Could not delete: {e}")),
            None if asked == 1 => self.toasts.push(ToastKind::Success, format!("Moved to the Recycle Bin{copies}")),
            None => self.toasts.push(ToastKind::Success, format!("{asked} pictures moved to the Recycle Bin")),
        }
        let _ = count;
    }

    /// The pictures in `paths` with what belongs to them and has to share their fate, pictures first. In any
    /// folder of a Google Photos export that is each picture's details file. In a library, with `all`, it is
    /// also the album copies (only those that are the same file byte for byte) and the unedited original an
    /// edited photo stands in for: left behind, they would bring the photo back at the next start.
    fn with_partners(&self, paths: &[PathBuf], all: bool) -> Vec<PathBuf> {
        let mut files = paths.to_vec();
        let mut keeps_details = HashSet::new();
        if let Some(view) = &self.lib {
            for path in paths {
                let originals = view.originals(path);
                if all {
                    files.extend(view.copies(path).into_iter().filter(|copy| glint_takeout::same_file(path, copy)));
                    files.extend(originals);
                } else if !originals.is_empty() {
                    // The original stays and still needs the details file the two share.
                    keeps_details.insert(path.clone());
                }
            }
        }
        let details: Vec<_> = files.iter().filter(|p| !keeps_details.contains(*p)).filter_map(|p| details_file(p)).collect();
        files.extend(details);
        let mut seen = HashSet::new();
        files.retain(|file| seen.insert(file.clone()));
        files
    }

    /// `paths` left the folder (deleted or moved away): drop everything known about them and move on.
    fn forget(&mut self, ctx: &egui::Context, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let mut next_shown = None;
        let mut emptied = false;
        let before: Vec<PathBuf> = (0..self.listing.len()).filter_map(|i| self.listing.get(i)).map(|e| e.path.clone()).collect();
        for path in paths {
            self.cache.remove(path);
            self.thumbs.remove(path);
            self.failed.remove(path);
            self.stash.remove(path);
            if let Some(view) = &mut self.lib {
                view.forget(path);
            }
            if let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(path.as_path())) {
                cur.stale = true; // gone from disk: its edits must not be kept for later
            }
            let on_screen = self.target().as_deref() == Some(path.as_path());
            if let Some(i) = self.listing.index_of(path) {
                let next = self.listing.remove(i);
                if on_screen {
                    // Point at the neighbour for now; it is loaded once, after the last removal.
                    self.want = next.and_then(|n| self.listing.get(n)).map(|e| e.path.clone());
                    next_shown = next;
                    emptied = next.is_none();
                } else if let Some(shown) = &mut next_shown {
                    if i < *shown {
                        *shown -= 1;
                    }
                }
            }
        }
        self.listing_shrank(&before);
        self.slideshow.set_len(self.listing.len());
        match next_shown {
            Some(next) => {
                self.show(ctx, next.min(self.listing.len().saturating_sub(1)));
                self.slideshow.manual_nav(self.index);
            }
            None if emptied => self.clear_current(ctx),
            None => self.reindex(),
        }
        if self.listing.is_empty() && self.lib.is_some() {
            // The last match of a library's filter left: back to the grid, which says so and has the filter.
            self.error = None;
            self.gallery_open = true;
        } else if self.listing.is_empty() && self.error.is_none() && self.current.is_none() {
            self.error = Some("No images in this folder".to_owned());
        }
    }

    fn do_rename(&mut self, ctx: &egui::Context, old: &Path, new_name: &str) {
        // In a Google Photos library the details live in a file beside the picture, and the same photo sits
        // in every album it is in: both follow the new name, or the photo would come back changed next time.
        // An edited photo shares its details file with the original it stands in for: that one is copied.
        let (copies, shared) = match &self.lib {
            Some(view) => (
                view.copies(old).into_iter().filter(|copy| glint_takeout::same_file(old, copy)).collect(),
                !view.originals(old).is_empty(),
            ),
            None => (Vec::new(), false),
        };
        let sidecars: Vec<_> = std::iter::once(old).chain(copies.iter().map(PathBuf::as_path)).map(details_file).collect();
        let new_path = match glint_fileops::rename(old, new_name) {
            Ok(path) => path,
            Err(e) => return self.toasts.push(ToastKind::Error, format!("Could not rename: {e}")),
        };
        let _ = glint_xmp::follow_rename(old, &new_path);
        let mut renamed_copies = Vec::new();
        let mut left_behind = 0;
        for copy in &copies {
            match glint_fileops::rename(copy, new_name) {
                Ok(now) => renamed_copies.push(now),
                Err(_) => {
                    left_behind += 1;
                    renamed_copies.push(copy.clone());
                }
            }
        }
        for (sidecar, now) in sidecars.iter().zip(std::iter::once(&new_path).chain(&renamed_copies)) {
            if let Some(sidecar) = sidecar {
                left_behind += usize::from(glint_takeout::rename_sidecar(sidecar, now, shared).is_err());
            }
        }
        if left_behind > 0 {
            self.toasts.push(ToastKind::Info, "Renamed, but not every album copy or details file could follow");
        } else if shared {
            self.toasts.push(ToastKind::Info, "Renamed. Its unedited original is a photo of its own from now on");
        }
        let key = old.to_path_buf();
        rekey(&self.marks, old, &new_path);
        if let Some(view) = &mut self.lib {
            view.rename(old, &new_path, renamed_copies);
        }
        if let Some(compare) = &mut self.compare {
            repoint(&mut compare.other, old, &new_path);
        }
        if let Some(slot) = self.cache.remove(&key) {
            let bytes = slot.bytes();
            self.cache.insert(new_path.clone(), slot, bytes);
        }
        self.thumbs.remove(&key);
        if let Some(reason) = self.failed.remove(&key) {
            self.failed.insert(new_path.clone(), reason);
        }
        if let Some(stash) = self.stash.remove(&key) {
            self.stash.insert(new_path.clone(), stash);
        }
        if let Some(i) = self.listing.index_of(old) {
            self.listing.rename(i, new_path.clone());
        }
        if let Some(cur) = self.current.as_mut().filter(|c| c.path.as_deref() == Some(old)) {
            cur.name = file_name(&new_path);
            cur.path = Some(new_path.clone());
        }
        if self.want.as_deref() == Some(old) {
            // Still decoding under its old name? That result will not be recognised, so ask again.
            if !self.showing(&new_path) && !self.cache.contains(&new_path) && self.error.is_none() {
                self.loader.request(new_path.clone(), Priority::Current);
            }
            self.want = Some(new_path);
        }
        self.listing_changed();
        self.reindex();
        self.preload();
        self.set_title(ctx);
    }

    fn save_as(&mut self, ctx: &egui::Context) {
        let quality = self.settings.jpeg_quality;
        let Some(cur) = self.editable() else { return };
        let (dir, suggested) = match &cur.path {
            Some(path) => {
                let ext = SaveFormat::from_path(path, quality).map_or("png", |f| f.extension());
                let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                (path.parent(), format!("{stem}-edited.{ext}"))
            }
            None => (None, "clipboard.png".to_owned()),
        };
        let (source, original, edit, pages) = (cur.source(), cur.path.clone(), cur.edit, cur.slot.pages);
        let own = suggested.rsplit('.').next().unwrap_or_default().to_owned();
        let Some(mut target) = crate::native::save_image(dir, &suggested, &save_types(&own)) else { return };
        let format = SaveFormat::from_path(&target, quality).unwrap_or_else(|| {
            // An extension Glint cannot write: the bytes will be PNG, so the name has to say so.
            let mut name = target.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            name.push(".png");
            target.set_file_name(name);
            SaveFormat::Png
        });
        if self.saving.contains(&target) {
            return self.toasts.push(ToastKind::Info, "Still saving this file");
        }
        // Saving over the file on screen is a plain Save: its edits end up in the file.
        let same = |a: &Path, b: &Path| a == b || self.listing.index_of(a).is_some_and(|i| self.listing.index_of(b) == Some(i));
        let in_place = original.as_deref().is_some_and(|o| same(o, &target));
        if in_place && pages > 1 {
            return self.toasts.push(ToastKind::Error, "Pick another name: saving over this file would drop its other pages");
        }
        let ok = format!("Saved {}", file_name(&target));
        self.spawn(ctx, ok, Some(target.clone()), in_place.then_some(edit), move || {
            let keep_profile = !source.converted;
            source.with_pixels(|pixels| glint_edit::save_with_options(pixels, &target, format, original.as_deref(), keep_profile))
        });
    }

    /// Hand the picture to Windows' print window: the file itself when that shows what is on screen,
    /// otherwise a temporary copy with the edits in it.
    fn print(&mut self, ctx: &egui::Context) {
        let Some(cur) = &self.current else { return };
        let printable = |p: &Path| {
            matches!(
                ImageFormat::from_path(p),
                ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Bmp | ImageFormat::Tiff | ImageFormat::Gif
            )
        };
        if let Some(path) = cur.path.clone().filter(|p| !cur.dirty() && cur.page == 0 && printable(p)) {
            let result = glint_fileops::print(&path);
            return self.report(result, "");
        }
        let stem = Path::new(&cur.name).file_stem().map_or_else(|| "picture".to_owned(), |s| s.to_string_lossy().into_owned());
        let (source, dir) = (cur.source(), print_dir());
        self.spawn(ctx, "", None, None, move || {
            std::fs::create_dir_all(&dir)?;
            let target = dir.join(format!("{stem}.jpg"));
            let format = SaveFormat::Jpeg { quality: 95 };
            source.with_pixels(|pixels| glint_edit::save_with_options(pixels, &target, format, None, true))?;
            glint_fileops::print(&target)
        });
    }

    fn set_wallpaper(&mut self, ctx: &egui::Context) {
        let Some(cur) = self.editable() else { return };
        let direct = cur.path.clone().filter(|_| !cur.dirty());
        let source = cur.source();
        self.spawn(ctx, "Desktop background set", None, None, move || {
            if let Some(path) = &direct {
                if glint_fileops::set_wallpaper(path).is_ok() {
                    return Ok(());
                }
            }
            // Edited, pasted or in a format Windows will not take as wallpaper: write a PNG copy first.
            let target = glint_settings::config_dir().join("wallpaper.png");
            source.with_pixels(|pixels| glint_edit::save(pixels, &target, SaveFormat::Png))?;
            glint_fileops::set_wallpaper(&target)
        });
    }

    fn paste(&mut self, ctx: &egui::Context) {
        if let Some(path) = glint_clipboard::pasted_file_paths().into_iter().find(|p| glint_core::is_supported_path(p)) {
            return self.open_path(ctx, &path);
        }
        match glint_clipboard::paste_image() {
            Ok(Some(image)) => {
                let max_side = self.shared.max_side.load(Ordering::Relaxed);
                let size = image.size();
                let slot = Slot {
                    tex: ctx.load_texture("clipboard", gpu_image(&image, max_side), tex_options(false)),
                    tex_scale: 1.0,
                    full: Rc::new(RefCell::new(None)),
                    nearest: Rc::new(Cell::new(false)),
                    bytes: image.byte_len() * 2,
                    pixels: Rc::new(Pixels::owned(Arc::new(image))),
                    size,
                    format: ImageFormat::Unknown,
                    original_size: size,
                    decode_ms: 0.0,
                    rows: Arc::new(Vec::new()),
                    gps: None,
                    animated: false,
                    converted: false,
                    pages: 1,
                    lite: false,
                    scale: 1.0,
                };
                self.want = None;
                self.gallery_open = false;
                self.set_current(ctx, Current::new(None, "Clipboard".to_owned(), 0, None, slot));
            }
            Ok(None) => self.toasts.push(ToastKind::Info, "No image on the clipboard"),
            Err(e) => self.toasts.push(ToastKind::Error, e.to_string()),
        }
    }

    // ------------------------------------------------------------ ui

    fn ui(&mut self, ctx: &egui::Context, dt: f32, cmds: &mut Vec<Command>) {
        let dark = self.dark;
        let fullscreen = self.fullscreen;

        let near_top = ctx.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y < glint_ui_toolbar::HEIGHT + 16.0));
        let opacity = self.autohide.update(near_top, !fullscreen || glint_ui_toolbar::menu_open(ctx), dt);
        if let Some(after) = self.autohide.repaint_after() {
            ctx.request_repaint_after(Duration::from_secs_f32(after.max(0.0)));
        }
        let bare = egui::Frame::new().fill(ctx.style().visuals.panel_fill);
        if !fullscreen || opacity > 0.02 {
            let loading = self.is_loading();
            let cur = self.current.as_ref();
            // While the next image decodes, the bar already describes it, not the one still on screen.
            let settled = cur.filter(|_| !loading);
            let pending_name = self.listing.get(self.index).map_or("", |e| e.name.as_str());
            let focused_name = self.listing.get(self.gallery_focus).map_or("", |e| e.name.as_str());
            let focus_mark = self.single_target().map(|p| self.mark_of(&p));
            // A multi-page file says which page is up, where the title bar may be hidden.
            let paged_name = settled
                .filter(|c| c.slot.pages > 1)
                .map(|c| format!("{}  \u{b7}  page {} of {}", c.name, c.page_wanted + 1, c.slot.pages));
            // With the right-hand compare pane active the bar describes that picture.
            let compared = self.compare.as_ref().filter(|c| c.active == 1).map(|c| (file_name(&c.other), self.listing.index_of(&c.other)));
            let state = ToolbarState {
                has_image: cur.is_some() || self.preview.is_some(),
                file_name: match (settled, &compared) {
                    _ if self.gallery_open => focused_name,
                    (_, Some((name, _))) => name.as_str(),
                    (Some(c), None) => paged_name.as_deref().unwrap_or(c.name.as_str()),
                    (None, None) => pending_name,
                },
                index: match &compared {
                    _ if self.gallery_open => self.gallery_focus,
                    Some((_, Some(i))) => *i,
                    _ => self.index,
                },
                count: self.listing.len(),
                zoom_percent: self.view.percent(),
                fullscreen,
                filmstrip_open: self.settings.show_filmstrip,
                info_open: self.settings.show_info,
                adjust_open: self.show_adjust,
                slideshow_running: self.slideshow.is_running(),
                is_animated: settled.is_some_and(|c| c.player.is_some()),
                animation_playing: settled.and_then(|c| c.player.as_ref()).is_some_and(|p| p.is_playing()),
                dirty: settled.is_some_and(|c| c.dirty()),
                sort: if self.library { self.listing.sort } else { self.settings.sort },
                sort_ascending: self.settings.sort_ascending,
                theme: self.settings.theme,
                background: self.settings.background,
                pixel_grid: self.settings.pixel_grid,
                recent: &self.settings.recent,
                crop_active: self.crop.is_some(),
                can_undo: settled.is_some_and(|c| !c.undo.is_empty()),
                can_redo: settled.is_some_and(|c| !c.redo.is_empty()),
                can_save: settled.is_some_and(|c| c.dirty()) && self.crop.is_none(),
                gallery_active: self.gallery_open,
                zoom_lock: self.settings.zoom_lock,
                selected: if self.gallery_open { self.gallery_selected } else { 0 },
                rating: focus_mark.map(|m| m.rating),
                rejected: focus_mark.is_some_and(|m| m.rejected),
                compare_active: self.compare.is_some(),
            };
            let keymap = &self.keymap;
            egui::TopBottomPanel::top("toolbar").frame(bare).exact_height(glint_ui_toolbar::HEIGHT).show(ctx, |ui| {
                if fullscreen {
                    ui.set_opacity(opacity);
                }
                cmds.extend(glint_ui_toolbar::show(ui, &state, &|c: &Command| keymap.shortcut_text(c)));
            });
        }

        let mut crop_bar = glint_ui_crop::CropResponse::default();
        if let Some(state) = &mut self.crop {
            crop_bar = egui::TopBottomPanel::bottom("crop")
                .frame(bare)
                .exact_height(glint_ui_crop::BAR_HEIGHT)
                .show(ctx, |ui| glint_ui_crop::bar(ui, state))
                .inner;
        }

        if self.gallery_open {
            self.library_bar(ctx);
            return self.gallery_ui(ctx, dark);
        }

        let cropping = self.crop.is_some();
        if self.settings.show_filmstrip && !fullscreen && !cropping && self.listing.len() > 1 {
            let size = self.settings.thumb_size as f32;
            self.strip_shown = true;
            self.shared.thumb_need.store((size * ctx.pixels_per_point() * 1.1) as u32, Ordering::Relaxed);
            let (listing, thumbs, index) = (&self.listing, &self.thumbs, self.index);
            let filmstrip = &mut self.filmstrip;
            let resp = egui::TopBottomPanel::bottom("filmstrip")
                .frame(bare)
                .exact_height(Filmstrip::height(size))
                .show(ctx, |ui| {
                    filmstrip.show(
                        ui,
                        listing.len(),
                        index,
                        size,
                        &mut |i| listing.get(i).and_then(|e| thumbs.peek(&e.path)).map(|t| (t.id(), t.size_vec2())),
                        &|i| listing.get(i).map(|e| e.name.clone()).unwrap_or_default(),
                    )
                })
                .inner;
            if let Some(i) = resp.clicked {
                cmds.push(Command::GoTo(i));
            }
            self.request_thumbs(resp.visible);
        }

        if self.compare.is_some() {
            return self.compare_ui(ctx, dark, cmds);
        }

        if self.settings.show_info && !fullscreen && !cropping {
            if let Some(cur) = &mut self.current {
                if cur.hist.is_none() {
                    // Not while flicking through pictures, and for a big one not before its full texture is
                    // up: until then the pixels can be handed over without copying 100 MB.
                    let big = cur.slot.tex_scale < 1.0 && cur.edited.is_none();
                    let wait = if big { FULL_TEXTURE_DELAY + Duration::from_millis(80) } else { Duration::from_millis(60) };
                    let rested = cur.shown_at.elapsed();
                    if rested >= wait {
                        cur.hist = Some(cur.with_pixels(|pixels| glint_adjust::histogram(pixels).as_arrays()));
                    } else {
                        ctx.request_repaint_after(wait - rested);
                    }
                }
                let cur = &*cur;
                let [w, h] = cur.size();
                let mut rows = (*cur.slot.rows).clone();
                let known = cur.path.as_deref().and_then(|p| self.marks.borrow().get(p).copied());
                let mark = known.or_else(|| {
                    let path = cur.path.as_deref()?;
                    let mark = glint_xmp::read(path);
                    self.marks.borrow_mut().insert(path.to_path_buf(), mark);
                    Some(mark)
                });
                if let Some(mark) = mark.filter(|m| m.rating > 0) {
                    rows.insert(0, ("Rating".to_owned(), "\u{2605}".repeat(mark.rating as usize)));
                }
                let photo_ms = crate::native::marked(Stage::FirstShown).or(self.launch[2]);
                if let (Some(ms), true) = (photo_ms, self.first_shown.as_deref() == cur.path.as_deref()) {
                    rows.push(("On screen".to_owned(), format!("{ms:.0} ms after launch")));
                }
                let data = glint_ui_infopanel::InfoData {
                    file_name: &cur.name,
                    path: cur.path.as_deref().unwrap_or(Path::new("")),
                    file_size: cur.file_size,
                    // In a Google Photos library the listing carries the day the photo was taken, shown as "Taken" below.
                    modified: cur.modified.filter(|_| !self.library),
                    dimensions: Some((w, h)),
                    format_name: cur.slot.format.name(),
                    decode_ms: (cur.slot.decode_ms > 0.0).then_some(cur.slot.decode_ms),
                    rows: &rows,
                    gps: cur.slot.gps,
                    histogram: cur.hist.as_ref(),
                    hovered_pixel: self.hovered.filter(|_| cur.hist.is_some()).and_then(|(x, y)| cur.pixel_at(x, y).map(|p| ((x, y), p))),
                };
                egui::SidePanel::right("info").resizable(false).exact_width(290.0).show(ctx, |ui| {
                    cmds.extend(glint_ui_infopanel::show(ui, &data));
                });
            }
        }

        let mut rebuild = false;
        if self.show_adjust && !fullscreen && !cropping {
            // The panel keeps its place while the next picture decodes or a save runs, but takes no input.
            let busy = self.is_loading()
                || self.current.as_ref().and_then(|c| c.path.as_ref()).is_some_and(|p| self.saving.contains(p));
            if let Some(cur) = &mut self.current {
                let mut adj = cur.edit.adj;
                let mut r = egui::SidePanel::right("adjust")
                    .resizable(false)
                    .exact_width(270.0)
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical()
                            .show(ui, |ui| ui.add_enabled_ui(!busy, |ui| glint_ui_adjust::show(ui, &mut adj)).inner)
                            .inner
                    })
                    .inner;
                if busy {
                    (r.changed, r.auto, r.reset, r.save_copy) = (false, false, false, false);
                    adj = cur.edit.adj;
                }
                if r.auto {
                    // Auto only sets the tone controls; colour choices such as grayscale stay as they are.
                    let auto = glint_adjust::auto_contrast(&cur.slot.image());
                    (adj.exposure, adj.brightness, adj.contrast) = (auto.exposure, auto.brightness, auto.contrast);
                }
                if (r.changed || r.auto || r.reset) && adj != cur.edit.adj {
                    if !self.adjusting {
                        // One undo step per slider drag or button press.
                        cur.undo.push(cur.edit);
                        cur.redo.clear();
                        self.adjusting = true;
                    }
                    cur.edit.adj = adj;
                    rebuild = true;
                }
                if r.save_copy {
                    cmds.push(Command::SaveAs);
                }
                if r.close {
                    self.show_adjust = false;
                }
            }
        }
        if rebuild {
            self.rebuild_edit(ctx);
        }

        // The frame a fade starts on has been waiting for the next image; do not count that as fade time.
        let alpha = self.crossfade.tick(if std::mem::take(&mut self.fade_started) { 0.0 } else { dt.min(0.05) });
        if self.crossfade.is_active() {
            ctx.request_repaint();
        } else {
            self.fade = None;
        }
        // While the wanted image decodes, show its preview (embedded thumbnail) instead of the previous image.
        let preview = self.preview.as_ref().filter(|p| self.want.as_deref() == Some(p.path.as_path()) && !self.showing(&p.path));
        let previewing = preview.is_some();
        let image = match preview {
            Some(p) => Some(CanvasImage { texture: p.tex.id(), size: p.size }),
            None => self.current.as_ref().map(|c| c.canvas_image(self.view.zoom)),
        };
        let fade_image = self.fade.as_ref().map(|(tex, size)| CanvasImage { texture: tex.id(), size: *size });
        let message = match (&self.error, &self.current, &self.want) {
            (Some(e), _, _) => Some(e.as_str()),
            (None, None, None) => Some("Drop an image here or press Ctrl+O"),
            _ => None,
        };
        let params = CanvasParams {
            image: image.as_ref(),
            fade_from: fade_image.as_ref().map(|f| (f, alpha)),
            background: glint_ui_theme::canvas_color(self.settings.background, dark),
            dark,
            pixel_grid: self.settings.pixel_grid,
            smooth_zoom: self.settings.smooth_zoom,
            loading: self.is_loading(),
            message,
        };
        let (canvas, view, crop) = (&mut self.canvas, &mut self.view, &mut self.crop);
        let ppp = ctx.pixels_per_point();
        let (resp, crop_overlay) = egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let resp = canvas.show(ui, view, &params);
                let overlay = crop.as_mut().map(|state| {
                    // The view works in physical pixels; the overlay wants the image's place in points.
                    let [w, h] = state.image();
                    let r = view.image_rect([w as f32, h as f32], canvas.viewport());
                    let on_screen = egui::Rect::from_min_size(
                        resp.rect.min + egui::vec2(r[0], r[1]) / ppp,
                        egui::vec2(r[2], r[3]) / ppp,
                    );
                    glint_ui_crop::overlay(ui, resp.rect, on_screen, state)
                });
                (resp, overlay.unwrap_or_default())
            })
            .inner;
        cmds.extend(resp.commands);
        if self.crop.is_none() && !self.show_adjust {
            self.canvas_rect = Some(resp.rect);
        }
        self.hovered = resp.hovered_pixel.filter(|_| !previewing);
        // Decodes from now on make their display copy for a picture area of this size.
        let vp = self.canvas.viewport();
        let view = vp[0].max(vp[1]).ceil() as u32;
        self.shared.fit_side.store((view.div_ceil(256) * 256).clamp(1024, 4096), Ordering::Relaxed);
        self.shared.view_side.store(view.max(1), Ordering::Relaxed);
        if crop_bar.apply || crop_overlay.apply {
            self.apply_crop(ctx);
        } else if crop_bar.cancel || crop_overlay.cancel {
            self.crop = None;
        }
    }

    /// Ask for the thumbnails of the listing entries in `visible`, dropping queued ones that scrolled away.
    fn request_thumbs(&mut self, visible: std::ops::Range<usize>) {
        if visible != self.thumb_range {
            self.thumb_range = visible.clone();
            let keep: HashSet<&Path> = visible.clone().filter_map(|i| self.listing.get(i)).map(|e| e.path.as_path()).collect();
            self.loader.cancel_queued(&|path, priority| priority != Priority::Thumbnail || keep.contains(path));
        }
        for i in visible {
            let Some(entry) = self.listing.get(i) else { continue };
            if !self.thumbs.contains(&entry.path)
                && !self.thumb_failed.contains(&entry.path)
                && !self.loader.is_pending(&entry.path)
            {
                self.loader.request(entry.path.clone(), Priority::Thumbnail);
            }
        }
    }

    /// The thumbnail grid, in place of the canvas and its side panels.
    fn gallery_ui(&mut self, ctx: &egui::Context, dark: bool) {
        use glint_ui_gallery::{MAX_CELL, MIN_CELL};
        let cell = self.settings.gallery_cell.clamp(MIN_CELL, MAX_CELL);
        self.shared.thumb_need.store((cell * ctx.pixels_per_point()) as u32, Ordering::Relaxed);
        let modal = self.modal_open();
        // While the search box has the keyboard the pictures stay as they are; only the keys are not theirs.
        if self.typing || ctx.wants_keyboard_input() {
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))));
        }
        let fill = glint_ui_theme::canvas_color(self.settings.background, dark).unwrap_or(ctx.style().visuals.panel_fill);
        let filtered = self.lib.is_some();
        let (listing, thumbs, index, marks) = (&self.listing, &self.thumbs, self.index, &self.marks);
        let gallery = &mut self.gallery;
        let resp = egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(fill))
            .show(ctx, |ui| {
                if listing.is_empty() {
                    let why = if filtered { "No photos match these filters" } else { "No images in this folder" };
                    ui.centered_and_justified(|ui| ui.label(why));
                    return None;
                }
                let resp = ui.add_enabled_ui(!modal, |ui| {
                    gallery.show_marked(
                        ui,
                        listing.len(),
                        index,
                        cell,
                        &mut |i| listing.get(i).and_then(|e| thumbs.peek(&e.path)).map(|t| (t.id(), t.size_vec2())),
                        &|i| listing.get(i).map(|e| e.name.clone()).unwrap_or_default(),
                        &|i| {
                            let entry = listing.get(i)?;
                            let known = marks.borrow().get(&entry.path).copied();
                            let mark = known.unwrap_or_else(|| {
                                let mark = glint_xmp::read(&entry.path);
                                marks.borrow_mut().insert(entry.path.clone(), mark);
                                mark
                            });
                            (mark.rating > 0 || mark.rejected)
                                .then_some(glint_ui_gallery::CellMark { rating: mark.rating, rejected: mark.rejected })
                        },
                    )
                });
                Some(resp.inner)
            })
            .inner;
        self.hovered = None;
        let Some(resp) = resp else { return };
        self.gallery_focus = resp.focus;
        if resp.selection_changed {
            self.gallery_selected = self.gallery.selection().len();
        }
        if resp.cell_size_delta != 0.0 {
            self.settings.gallery_cell = (cell + resp.cell_size_delta).clamp(MIN_CELL, MAX_CELL);
            self.mark_dirty(ctx);
        }
        self.request_thumbs(resp.visible);
        if let Some(i) = resp.open {
            self.gallery_open = false;
            self.gallery.clear_selection();
            self.gallery_selected = 0;
            self.go(ctx, Some(i));
        }
    }

    /// Benchmark runs (`GLINT_BENCH=<csv file>`) record how long the launch took and quit.
    fn finish_bench(&mut self, ctx: &egui::Context) {
        let Some(file) = &self.bench else { return };
        let cur = self.current.as_ref();
        let name = cur.map_or_else(String::new, |c| c.name.replace(',', "_"));
        let [w, h] = cur.map_or([0, 0], |c| c.size());
        let ms = |v: Option<f32>| v.map_or_else(String::new, |v| format!("{v:.1}"));
        let stages: String = crate::native::STAGES.iter().map(|&stage| format!(",{}", ms(crate::native::marked(stage)))).collect();
        let line = format!(
            "{name},{w},{h},{},{},{},{:.1}{stages}\n",
            ms(self.launch[0]),
            ms(self.launch[1]),
            ms(self.launch[2]),
            cur.map_or(0.0, |c| c.slot.decode_ms)
        );
        let header = if file.exists() { "" } else { BENCH_HEADER };
        use std::io::Write;
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .and_then(|mut f| f.write_all(format!("{header}{line}").as_bytes()));
        if let Err(e) = written {
            eprintln!("could not write the benchmark file: {e}");
        }
        self.closing = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// A small note in the corner while a conversion or an archive is being worked on in the background.
    fn background_badge(&mut self, ctx: &egui::Context) {
        let converting = self.batch_run.as_ref().map(|(done, total, _)| (done.load(Ordering::Relaxed), *total));
        if converting.is_none() && self.unpacking.is_none() && self.takeout_run.is_none() {
            return;
        }
        let mut stop = false;
        let mut stop_export = false;
        egui::Area::new(egui::Id::new("background-work"))
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 52.0])
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    if let Some(name) = &self.unpacking {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("Opening {name}"));
                        });
                    }
                    if let Some((done, total)) = converting {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("Converting {done} / {total}"));
                            stop = ui.button("Stop").clicked();
                        });
                    }
                    if let Some(run) = &self.takeout_run {
                        let (done, total) = (run.done.load(Ordering::Relaxed), run.total.load(Ordering::Relaxed));
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(match (run.unpacking, total) {
                                (true, 0) => "Unpacking Google Photos export".to_owned(),
                                (true, _) => format!("Unpacking Google Photos export  {} of {}", size_text(done), size_text(total)),
                                (false, _) => format!("Reading Google Photos export  {done} files"),
                            });
                            stop_export = ui.button("Stop").clicked();
                        });
                    }
                });
            });
        if stop {
            if let Some((_, _, switch)) = &self.batch_run {
                switch.store(true, Ordering::Relaxed);
            }
        }
        if stop_export {
            if let Some(run) = &self.takeout_run {
                run.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    /// The question asked when a Google Photos export zip is opened.
    fn takeout_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &mut self.takeout_prompt else { return };
        enum Choice {
            Unpack,
            LookInside,
            PickFolder,
            Cancel,
        }
        let mut choice = None;
        egui::Window::new("Google Photos export")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                let name = file_name(&prompt.opened);
                match prompt.parts.len() {
                    0 | 1 => ui.label(name),
                    n => ui.label(format!("{name} and {} more part{} found next to it", n - 1, if n == 2 { "" } else { "s" })),
                };
                match &prompt.plan {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Looking inside…");
                        });
                    }
                    Some(Ok(plan)) => {
                        let mut text = counted(plan.photos, "picture file");
                        if plan.videos > 0 {
                            text.push_str(&format!(", {}", counted(plan.videos, "video")));
                        }
                        ui.label(format!("{text}, {} to unpack", size_text(plan.bytes)));
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().error_fg_color, format!("Could not read it: {e}"));
                    }
                }
                ui.add_space(8.0);
                ui.label("Unpack to");
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(prompt.dest.display().to_string()).monospace()).truncate());
                });
                if ui.button("Choose another folder…").clicked() {
                    choice = Some(Choice::PickFolder);
                }
                ui.add_space(4.0);
                ui.checkbox(&mut prompt.fix_dates, "Set each file's date to when the photo was taken");
                ui.add_space(4.0);
                ui.weak("All parts are merged into one folder per album. The zip files are not changed.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = matches!(prompt.plan, Some(Ok(_)));
                    if ui.add_enabled(ready, egui::Button::new("Unpack and open")).clicked() {
                        choice = Some(Choice::Unpack);
                    }
                    if ui.button("Only look inside this zip").clicked() {
                        choice = Some(Choice::LookInside);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            choice = Some(Choice::Cancel);
        }
        match choice {
            None => {}
            Some(Choice::PickFolder) => {
                let start = prompt.dest.parent().map(Path::to_path_buf);
                if let Some(folder) = crate::native::pick_folder(start.as_deref(), "Folder for the Google Photos export") {
                    if let Some(prompt) = &mut self.takeout_prompt {
                        prompt.dest = folder;
                    }
                }
            }
            Some(Choice::Cancel) => self.takeout_prompt = None,
            Some(Choice::LookInside) => {
                if let Some(prompt) = self.takeout_prompt.take() {
                    self.open_archive(ctx, &prompt.opened);
                }
            }
            Some(Choice::Unpack) => {
                if let Some(prompt) = self.takeout_prompt.take() {
                    self.takeout_import(ctx, prompt);
                }
            }
        }
    }

    fn modal_open(&self) -> bool {
        self.palette.is_open()
            || self.rename.is_some()
            || self.resize.is_some()
            || self.batch.is_some()
            || self.takeout_prompt.is_some()
            || !self.pending_delete.is_empty()
            || self.confirm_save.is_some()
            || self.confirm_close
    }

    fn windows(&mut self, ctx: &egui::Context, cmds: &mut Vec<Command>) {
        if self.show_settings {
            let r = glint_ui_dialogs::settings_window(ctx, &mut self.show_settings, &mut self.settings, self.registered);
            if r.changed || r.reset_clicked {
                self.apply_settings(ctx);
            }
            if r.register_clicked || r.unregister_clicked {
                let result = if r.register_clicked {
                    std::env::current_exe()
                        .map_err(glint_core::GlintError::from)
                        .and_then(|exe| glint_shellreg::register(&exe))
                } else {
                    glint_shellreg::unregister()
                };
                self.registered = glint_shellreg::is_registered();
                let ok = if r.register_clicked { "Added to \"Open with\"" } else { "Removed from \"Open with\"" };
                self.report(result, ok);
            }
            if r.clear_thumbs_clicked {
                let result = self.shared.thumbs.purge_older_than(Duration::ZERO).map(|_| ());
                self.report(result, "Thumbnail cache cleared");
            }
        }
        if self.show_shortcuts {
            glint_ui_dialogs::shortcuts_window(ctx, &mut self.show_shortcuts, &self.shortcut_rows);
        }
        if self.show_about {
            let _ = glint_ui_dialogs::about_window(ctx, &mut self.show_about, env!("CARGO_PKG_VERSION"));
        }
        if let Some(path) = self.confirm_save.clone() {
            let copies = self.lib.as_ref().is_some_and(|view| !view.copies(&path).is_empty());
            let also = if copies { "\nThe copies of this photo in the albums of the export get the new version too." } else { "" };
            let body = format!("{} will be replaced with the edited picture.{also}\nThis cannot be undone.", file_name(&path));
            let spec = ConfirmSpec {
                title: "Replace the original?",
                body: &body,
                confirm_label: "Replace",
                cancel_label: "Cancel",
                alt_label: Some("Save as\u{2026}"),
                danger: false,
                dont_ask_label: Some("Don't ask again"),
            };
            match glint_ui_dialogs::confirm(ctx, "save", &spec, &mut self.dont_ask) {
                Choice::Pending => {}
                Choice::Cancel => self.confirm_save = None,
                Choice::Alt => {
                    self.confirm_save = None;
                    if self.target().as_deref() == Some(path.as_path()) {
                        cmds.push(Command::SaveAs);
                    }
                }
                Choice::Confirm => {
                    self.confirm_save = None;
                    if self.dont_ask {
                        self.settings.confirm_overwrite = false;
                        self.mark_dirty(ctx);
                    }
                    // Only if the picture the question was about is still the one on screen.
                    if self.target().as_deref() == Some(path.as_path()) {
                        self.save(ctx, true);
                    }
                }
            }
        }
        if self.confirm_close {
            let n = self.unsaved();
            let body = match n {
                1 => "One picture has changes that were not saved.".to_owned(),
                n => format!("{n} pictures have changes that were not saved."),
            };
            let spec = ConfirmSpec {
                title: "Close without saving?",
                body: &body,
                confirm_label: "Close",
                cancel_label: "Cancel",
                alt_label: None,
                danger: true,
                dont_ask_label: None,
            };
            let mut unused = false;
            match glint_ui_dialogs::confirm(ctx, "close", &spec, &mut unused) {
                Choice::Pending | Choice::Alt => {}
                Choice::Cancel => self.confirm_close = false,
                Choice::Confirm => {
                    self.confirm_close = false;
                    self.closing = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if !self.pending_delete.is_empty() {
            // In a Google Photos library a photo's album copies and the original behind an edited photo go too.
            let more = self.lib.as_ref().is_some_and(|view| {
                self.pending_delete.iter().any(|p| !view.copies(p).is_empty() || !view.originals(p).is_empty())
            });
            let answer = match self.pending_delete.as_slice() {
                [one] if !more => glint_ui_dialogs::confirm_delete(ctx, &file_name(one), &mut self.dont_ask),
                many => {
                    let title = match many {
                        [one] => format!("Delete {}?", file_name(one)),
                        _ => format!("Delete {} files?", many.len()),
                    };
                    let body = match (many.len(), more) {
                        (1, _) => "It will be moved to the Recycle Bin, with the copies of this photo in the export's albums.",
                        (_, true) => "They will be moved to the Recycle Bin, with the copies of these photos in the export's albums.",
                        (_, false) => "They will be moved to the Recycle Bin.",
                    };
                    let spec = ConfirmSpec {
                        title: &title,
                        body,
                        confirm_label: "Delete",
                        cancel_label: "Cancel",
                        alt_label: None,
                        danger: true,
                        dont_ask_label: Some("Don't ask again"),
                    };
                    match glint_ui_dialogs::confirm(ctx, "delete-many", &spec, &mut self.dont_ask) {
                        Choice::Pending | Choice::Alt => Confirm::Pending,
                        Choice::Cancel => Confirm::No,
                        Choice::Confirm => Confirm::Yes,
                    }
                }
            };
            match answer {
                Confirm::Pending => {}
                Confirm::No => self.pending_delete.clear(),
                Confirm::Yes => {
                    let paths = std::mem::take(&mut self.pending_delete);
                    if self.dont_ask {
                        self.settings.confirm_delete = false;
                        self.mark_dirty(ctx);
                    }
                    self.delete(ctx, &paths);
                }
            }
        }
        self.takeout_window(ctx);
        match self.batch.as_mut().map(|(_, dialog)| dialog.show(ctx)) {
            None | Some(BatchResult::Pending) => {}
            Some(BatchResult::Cancelled) => self.batch = None,
            Some(BatchResult::PickFolder) => {
                let start = self.batch.as_ref().and_then(|(sources, _)| sources.first()).and_then(|p| p.parent().map(Path::to_path_buf));
                if let Some(folder) = crate::native::pick_folder(start.as_deref(), "Folder for the converted pictures") {
                    if let Some((_, dialog)) = &mut self.batch {
                        dialog.set_folder(folder);
                    }
                }
            }
            Some(BatchResult::Start(job)) => {
                if let Some((sources, _)) = self.batch.take() {
                    self.batch_last = Some(job.clone());
                    self.batch_start(ctx, sources, job);
                }
            }
        }
        if let Some(dialog) = &mut self.resize {
            match dialog.show(ctx) {
                ResizeResult::Pending => {}
                ResizeResult::Cancelled => self.resize = None,
                ResizeResult::Apply([w, h]) => {
                    self.resize = None;
                    if u64::from(w) * u64::from(h) > 400_000_000 {
                        self.toasts.push(ToastKind::Error, "That is more than 400 megapixels, which is too large to resize to");
                    } else {
                        self.change_edit(ctx, |e| e.resize = Some([w.max(1), h.max(1)]));
                    }
                }
            }
        }
        if let Some((_, dialog)) = &mut self.rename {
            match dialog.show(ctx, &|name| glint_fileops::validate_filename(name)) {
                RenameResult::Pending => {}
                RenameResult::Cancelled => self.rename = None,
                RenameResult::Renamed(name) => {
                    if let Some((path, _)) = self.rename.take() {
                        self.do_rename(ctx, &path, &name);
                    }
                }
            }
        }
        if self.palette.is_open() {
            if let Some(command) = self.palette.show(ctx, &self.palette_items) {
                cmds.push(command);
            }
        }
    }

    /// Keyboard handling that the keymap cannot express.
    fn keys(&mut self, ctx: &egui::Context, now: Instant, cmds: &mut Vec<Command>) {
        // egui-winit turns Ctrl+V into a Paste event only when the clipboard holds text. With an image on
        // the clipboard nothing arrives but the key release, so that is what triggers the paste.
        let (paste_event, v_released, ctrl) = ctx.input(|i| {
            let paste = i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)));
            let released = i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::V, pressed: false, .. }));
            (paste, released, i.modifiers.command || i.modifiers.ctrl)
        });
        if ctrl {
            self.ctrl_held_at = Some(now);
        }
        self.paste_seen |= paste_event;
        if v_released {
            let with_ctrl = self.ctrl_held_at.is_some_and(|at| now.duration_since(at) < Duration::from_millis(400));
            if with_ctrl && !self.paste_seen && !cmds.contains(&Command::Paste) && !ctx.wants_keyboard_input() {
                cmds.push(Command::Paste);
            }
            self.paste_seen = false;
        }

        let overlay = self.show_settings || self.show_shortcuts || self.show_about;
        let escape = !overlay
            && !ctx.wants_keyboard_input()
            && !glint_ui_toolbar::menu_open(ctx)
            && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if escape {
            if self.slideshow.is_running() {
                self.slideshow.stop();
            } else if self.gallery_open {
                cmds.push(Command::ToggleGallery);
            } else if self.compare.is_some() {
                cmds.push(Command::ToggleCompare);
            } else if self.fullscreen {
                cmds.push(Command::ToggleFullscreen);
            } else if self.show_adjust {
                self.show_adjust = false;
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        // Real elapsed time: the app sleeps between repaints, so timers must see the whole gap.
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        self.shared.max_side.store(ctx.input(|i| i.max_texture_side).clamp(2048, 16384) as u32, Ordering::Relaxed);
        // A frame that drew something is on screen by the time the next one starts.
        let since_launch = crate::native::since_launch_ms();
        self.frame_no += 1;
        match self.frame_no {
            1 => crate::native::mark(Stage::Frame1),
            2 => {
                crate::native::mark(Stage::Frame2);
                // This window's first frame is on screen: the first-frame window can go, and this one may
                // animate again when it is minimized or closed.
                if std::mem::take(&mut self.handover) {
                    crate::first::close();
                    if let Some(window) = self.window {
                        crate::native::animate_window(window, true);
                    }
                }
            }
            _ => {}
        }
        self.launch[0].get_or_insert(since_launch);
        if std::mem::take(&mut self.launch_pending[0]) {
            self.launch[1].get_or_insert(since_launch);
        }
        if std::mem::take(&mut self.launch_pending[1]) && self.launch[2].is_none() {
            self.launch[2] = Some(since_launch);
            self.finish_bench(ctx);
        }
        if let Some(fullscreen) = ctx.input(|i| i.viewport().fullscreen) {
            self.fullscreen = fullscreen;
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            self.adjusting = false;
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            if !self.saving.is_empty() {
                // Let the file being written finish; the window closes right after.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.quit_when_saved {
                    self.toasts.push(ToastKind::Info, "Finishing the save, then closing");
                }
                self.quit_when_saved = true;
            } else {
                // Edits set aside for files that no longer exist are nothing to ask about.
                self.stash.retain(|path, _| path.exists());
                if self.unsaved() > 0 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm_close = true;
                }
            }
        }
        match self.start.take() {
            Some(glint_cli::Start::File(p) | glint_cli::Start::Folder(p)) => self.open_path(ctx, &p),
            Some(glint_cli::Start::Files(paths)) => self.open_files(ctx, &paths),
            Some(glint_cli::Start::Nothing) | None => {}
        }
        if self.frame_no == 1 {
            crate::native::mark(Stage::Listed);
        }

        self.poll_loader(ctx);
        self.poll_done(ctx);
        self.poll_folder(ctx);
        self.follow_system_theme(ctx, now);
        self.tick_animation(ctx, dt);
        self.tick_slideshow(ctx, dt);
        self.refine_edit(ctx, now);

        let mut cmds = std::mem::take(&mut self.queue);
        self.windows(ctx, &mut cmds);
        // Keys typed into a text box (the library's search) or an open list are not shortcuts. That holds for
        // the key that ends the typing too: Enter and Escape take the keyboard away from the box before
        // anything here can ask, so what the last frame saw counts as well.
        let modal = self.modal_open() || self.typing || ctx.wants_keyboard_input();
        // The panels come first: the gallery takes the arrow keys and Enter before the shortcuts see them.
        self.ui(ctx, dt, &mut cmds);
        self.typing = ctx.wants_keyboard_input() || ctx.memory(|m| m.any_popup_open());
        if !modal {
            let keyed = self.keymap.triggered(ctx);
            if self.crop.is_some() {
                // The crop overlay owns Enter, Escape and the arrow keys.
                use Command::*;
                let viewing = |c: &Command| matches!(c, ZoomIn | ZoomOut | ZoomFit | ZoomFill | ZoomActual | ToggleCrop | CommandPalette | Quit);
                cmds.extend(keyed.into_iter().filter(viewing));
            } else {
                cmds.extend(keyed);
                self.keys(ctx, now, &mut cmds);
            }
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        match dropped.as_slice() {
            [] => {}
            [one] => cmds.push(Command::OpenPath(one.clone())),
            many => self.open_files(ctx, many),
        }

        self.toasts.show(ctx);
        self.background_badge(ctx);
        self.first_run_offer(ctx);
        if !cmds.is_empty() {
            ctx.request_repaint();
        }
        for cmd in cmds {
            self.run(ctx, cmd);
        }
        self.sync_full(ctx, now);
        self.sync_lite(ctx, now);
        self.sync_filter();
        self.track_window(ctx);
        self.track_layout(ctx);
        if self.launched_with_file && self.launch[2].is_none() {
            if self.launch[1].is_none() && (self.current.is_some() || self.preview.is_some()) {
                self.launch_pending[0] = true;
                ctx.request_repaint();
            }
            if self.current.is_some() && !self.is_loading() {
                self.launch_pending[1] = true;
                self.first_shown = self.current.as_ref().and_then(|c| c.path.clone());
                ctx.request_repaint();
            }
        }
        if self.trace {
            if let Some(ms) = _frame.info().cpu_usage.map(|s| s * 1000.0).filter(|ms| *ms > 8.0) {
                eprintln!("[glint] slow frame: {ms:.1} ms");
            }
        }
        if let Err(e) = self.autosave.tick(&self.settings, now) {
            self.toasts.push(ToastKind::Error, format!("Could not save settings: {e}"));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.autosave.flush(&self.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: u32, h: u32) -> ImageData {
        let mut img = ImageData::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.set_pixel(x, y, [x as u8, y as u8, (x * 31 + y * 7) as u8, 255]);
            }
        }
        img
    }

    /// Cropping what is on screen must equal cropping the original at the mapped rectangle and then
    /// replaying the rotation and flips, for every orientation and on top of an earlier crop.
    #[test]
    fn crop_maps_back_through_every_rotation_and_flip() {
        let (base, full) = (numbered(7, 5), (7, 5));
        for earlier in [None, Some([1, 1, 5, 3])] {
            for turns in 0..4 {
                for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                    let edit = Edit { crop: earlier, rot: Rotation::from_quarter_turns(turns), flip_h, flip_v, ..Edit::default() };
                    let shown = apply_edit(&base, &edit, full);
                    for rect in [[0, 0, 1, 1], [1, 0, 2, 3], [0, 1, shown.width, 1], [shown.width - 1, shown.height - 2, 1, 2]] {
                        let [x, y, w, h] = rect;
                        let expected = glint_edit::crop(&shown, x, y, w, h).expect("rect inside the shown image");
                        let cropped = Edit { crop: Some(to_original(rect, &edit, full)), ..edit };
                        assert_eq!(apply_edit(&base, &cropped, full), expected, "{edit:?} {rect:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn resize_sets_the_shown_size_and_follows_a_reduced_copy() {
        let edit = Edit { resize: Some([300, 200]), ..Edit::default() };
        assert_eq!(edit.shown_size((600, 400)), [300, 200]);
        assert_eq!(apply_edit(&numbered(600, 400), &edit, (600, 400)).size(), (300, 200));
        // A half-size preview of the same picture is resized to half the target.
        assert_eq!(apply_edit(&numbered(300, 200), &edit, (600, 400)).size(), (150, 100));
        // Rotated first, then resized: the target is the final size.
        let turned = Edit { rot: Rotation::R90, resize: Some([200, 300]), ..Edit::default() };
        assert_eq!(turned.shown_size((600, 400)), [200, 300]);
        assert_eq!(apply_edit(&numbered(600, 400), &turned, (600, 400)).size(), (200, 300));
    }

    #[test]
    fn crop_drawn_on_a_resized_picture_maps_to_original_pixels() {
        let edit = Edit { resize: Some([300, 200]), ..Edit::default() };
        assert_eq!(to_original([150, 100, 150, 100], &edit, (600, 400)), [300, 200, 300, 200]);
        assert_eq!(to_original([0, 0, 300, 200], &edit, (600, 400)), [0, 0, 600, 400]);
    }

    #[test]
    fn display_copies_are_made_only_for_images_well_beyond_the_window() {
        let big = egui::ColorImage::new([4000, 3000], egui::Color32::from_rgb(10, 200, 30));
        let fit = fit_image(&big, 1000).expect("needs a display copy");
        assert_eq!(fit.size, [1000, 750]);
        assert!(fit.pixels.iter().all(|p| *p == egui::Color32::from_rgb(10, 200, 30)));
        // Halving would drop below the window's size: no copy, the image itself is uploaded.
        assert!(fit_image(&egui::ColorImage::new([1900, 900], egui::Color32::WHITE), 1000).is_none());
        assert_eq!(fit_image(&egui::ColorImage::new([2101, 101], egui::Color32::WHITE), 1000).map(|f| f.size), Some([1050, 50]));
        // Averaging, not picking: a checkerboard of black and white comes out mid-grey.
        let mut checks = egui::ColorImage::new([4, 4], egui::Color32::BLACK);
        for (i, p) in checks.pixels.iter_mut().enumerate() {
            if (i % 4 + i / 4) % 2 == 0 {
                *p = egui::Color32::WHITE;
            }
        }
        let grey = fit_image(&checks, 2).expect("halves once");
        assert!(grey.pixels.iter().all(|p| *p == egui::Color32::from_rgb(128, 128, 128)));
    }

    #[test]
    #[ignore = "timing, run by hand: cargo test --release -p glint -- --ignored decode_buffer_reuse_timing --nocapture"]
    fn decode_buffer_reuse_timing() {
        let Some(path) = std::env::var_os("GLINT_BENCH_IMAGE").map(PathBuf::from) else { return };
        let opts = glint_decode::DecodeOptions::default();
        let time = |reuse: bool| {
            let mut best = f64::MAX;
            for _ in 0..8 {
                let start = std::time::Instant::now();
                let decoded = glint_decode::decode_file(&path, &opts).unwrap();
                best = best.min(start.elapsed().as_secs_f64() * 1e3);
                if reuse {
                    glint_decode::recycle(decoded.image.pixels);
                }
            }
            best
        };
        let fresh = time(false);
        let reused = time(true);
        eprintln!("decode with a fresh buffer each time: {fresh:.1} ms, with the buffer recycled: {reused:.1} ms");
    }

    #[test]
    #[ignore = "timing, run by hand: cargo test --release -p glint -- --ignored display_copy_timing --nocapture"]
    fn display_copy_timing() {
        let mut big = egui::ColorImage::new([6000, 4000], egui::Color32::BLACK);
        for (i, p) in big.pixels.iter_mut().enumerate() {
            *p = egui::Color32::from_rgb(i as u8, (i >> 8) as u8, (i >> 16) as u8);
        }
        for side in [1280, 2560, 3840] {
            let (mut best, mut size) = (f64::MAX, [0, 0]);
            for _ in 0..5 {
                let start = std::time::Instant::now();
                let Some(fit) = fit_image(&big, side) else { break };
                best = best.min(start.elapsed().as_secs_f64() * 1e3);
                size = fit.size;
            }
            eprintln!("24 MP, window {side} px -> {}x{} display copy: {best:.1} ms", size[0], size[1]);
        }
    }

    /// Saving a turned JPEG rewrites its orientation tag: that tag must describe exactly what the edit shows.
    #[test]
    fn the_orientation_written_for_a_turn_matches_the_edit() {
        let base = numbered(7, 5);
        for turns in 0..4 {
            for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                let edit = Edit { rot: Rotation::from_quarter_turns(turns), flip_h, flip_v, ..Edit::default() };
                let expected = glint_edit::apply_orientation(base.clone(), turn_of(&edit));
                assert_eq!(apply_edit(&base, &edit, (7, 5)), expected, "{edit:?}");
            }
        }
    }

    #[test]
    fn edits_of_a_picture_opened_at_screen_size_are_made_on_the_whole_picture() {
        let dir = std::env::temp_dir().join(format!("glint-screen-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.png");
        glint_edit::save(&numbered(400, 300), &path, glint_edit::SaveFormat::Png).unwrap();
        // On screen is a quarter-size decode, as right after a big photo opens.
        let opts = DecodeOptions { max_dimension: Some(100), ..Default::default() };
        let small = glint_decode::decode_file(&path, &opts).unwrap().image;
        assert_eq!((small.width, small.height), (100, 75));
        let source = |edit| Source { base: Arc::new(small.clone()), full: (400, 300), path: Some(path.clone()), reduced: true, edit, converted: false };
        let untouched = source(Edit::default()).with_pixels(|img| Ok(img.clone())).unwrap();
        assert_eq!(untouched, numbered(400, 300));
        let crop = Edit { crop: Some([40, 20, 320, 240]), ..Edit::default() };
        let cut = source(crop).with_pixels(|img| Ok(img.clone())).unwrap();
        assert_eq!((cut.width, cut.height), (320, 240));
        assert_eq!(cut.pixel(0, 0), numbered(400, 300).pixel(40, 20));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renaming_moves_what_is_known_about_a_picture() {
        let marks = RefCell::new(HashMap::from([(PathBuf::from("a.jpg"), 3), (PathBuf::from("b.jpg"), 5)]));
        rekey(&marks, Path::new("a.jpg"), Path::new("c.jpg"));
        rekey(&marks, Path::new("missing.jpg"), Path::new("d.jpg"));
        let mut known: Vec<_> = marks.into_inner().into_iter().collect();
        known.sort();
        assert_eq!(known, [(PathBuf::from("b.jpg"), 5), (PathBuf::from("c.jpg"), 3)]);
    }

    #[test]
    fn big_photos_are_first_decoded_at_the_smallest_size_that_fills_the_picture_area() {
        assert_eq!(reduced_side((8192, 6144), 2048), Some(2048));
        assert_eq!(reduced_side((6144, 8192), 1280), Some(2048));
        // A common 50-megapixel phone size on a 1920-pixel screen: a quarter is enough.
        assert_eq!(reduced_side((8160, 6120), 1920), Some(2040));
        assert_eq!(reduced_side((8160, 6120), 2041), Some(4080));
        // Sizes that do not divide evenly are reduced as well.
        assert_eq!(reduced_side((6001, 4001), 1400), Some(1500));
        // Too small to gain, or needed at more than half its size.
        assert_eq!(reduced_side((4000, 3000), 1024), None);
        assert_eq!(reduced_side((8192, 6144), 4097), None);
    }

    fn library_photo(name: &str, album: &str, favorite: bool) -> glint_takeout::Photo {
        glint_takeout::Photo {
            path: PathBuf::from(name),
            size: 1,
            taken: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            modified: None,
            albums: vec![album.to_owned()],
            people: Vec::new(),
            favorite,
            description: None,
            copies: Vec::new(),
            originals: Vec::new(),
        }
    }

    #[test]
    fn files_that_stayed_keep_their_place_when_others_leave() {
        let list = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let (before, now) = (list(&["a", "b", "c", "d", "e"]), list(&["a", "c", "e"]));
        assert_eq!(moved_to(&before, now.iter().map(PathBuf::as_path)), [Some(0), None, Some(1), None, Some(2)]);
        assert_eq!(moved_to(&before, std::iter::empty()), [None; 5]);
        assert!(moved_to(&[], now.iter().map(PathBuf::as_path)).is_empty());
    }

    #[test]
    fn an_album_copy_is_replaced_whole_or_left_as_it_was() {
        let dir = std::env::temp_dir().join(format!("glint-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (saved, copy) = (dir.join("saved.jpg"), dir.join("copy.jpg"));
        std::fs::write(&saved, b"the new version").unwrap();
        std::fs::write(&copy, b"old").unwrap();
        // A reader that opened the old copy before the swap still has all of it: the new version arrives
        // as a different file under the same name, never by writing into the old one.
        #[cfg(unix)]
        let old = std::fs::File::open(&copy).unwrap();
        replace_with_copy(&saved, &copy).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"the new version");
        #[cfg(unix)]
        {
            use std::io::Read;
            let mut still = String::new();
            (&old).read_to_string(&mut still).unwrap();
            assert_eq!(still, "old");
        }
        // A copy that cannot be made leaves the old file whole and nothing else behind.
        std::fs::write(&copy, b"old").unwrap();
        assert!(replace_with_copy(&dir.join("missing.jpg"), &copy).is_err());
        assert_eq!(std::fs::read(&copy).unwrap(), b"old");
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["copy.jpg", "saved.jpg"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_undone_reject_comes_back_under_its_own_name() {
        let dir = std::env::temp_dir().join(format!("glint-put-back-{}", std::process::id()));
        let rejected = dir.join("_Rejected");
        std::fs::create_dir_all(&rejected).unwrap();
        // An older reject of the same name made this one land as "(2)".
        std::fs::write(rejected.join("IMG_4806 (2).jpg"), b"mine").unwrap();
        let back = put_back(&rejected.join("IMG_4806 (2).jpg"), &dir.join("IMG_4806.jpg")).unwrap();
        assert_eq!(back, dir.join("IMG_4806.jpg"));
        assert_eq!(std::fs::read(&back).unwrap(), b"mine");
        assert!(!rejected.exists(), "the emptied folder goes with the undo");
        std::fs::create_dir_all(&rejected).unwrap();
        // A name that was taken meanwhile is never written over.
        std::fs::write(rejected.join("IMG_4806.jpg"), b"other").unwrap();
        let second = put_back(&rejected.join("IMG_4806.jpg"), &dir.join("IMG_4806.jpg")).unwrap();
        assert_ne!(second, dir.join("IMG_4806.jpg"));
        assert_eq!(std::fs::read(dir.join("IMG_4806.jpg")).unwrap(), b"mine");
        assert_eq!(std::fs::read(&second).unwrap(), b"other");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_points_at_a_renamed_picture_follows_it() {
        let (mut right_pane, mut other) = (PathBuf::from("p04.jpg"), PathBuf::from("p05.jpg"));
        repoint(&mut right_pane, Path::new("p04.jpg"), Path::new("keeper.jpg"));
        repoint(&mut other, Path::new("p04.jpg"), Path::new("keeper.jpg"));
        assert_eq!((right_pane, other), (PathBuf::from("keeper.jpg"), PathBuf::from("p05.jpg")));
    }

    #[test]
    fn the_save_window_offers_the_pictures_own_type_first() {
        assert_eq!(save_types("jpg")[0].0, "JPEG");
        assert_eq!(save_types("JPEG")[0].0, "JPEG");
        assert_eq!(save_types("tif")[0].0, "TIFF");
        assert_eq!(save_types("png")[0].0, "PNG");
        // A type Glint cannot write keeps the usual order; nothing is lost either way.
        assert_eq!(save_types("heic")[0].0, "PNG");
        assert_eq!(save_types("webp").len(), SaveFormat::all().len());
    }

    #[test]
    fn a_library_photo_knows_its_album_copies() {
        let mut photo = library_photo("a.jpg", "Alps", false);
        photo.copies = vec![PathBuf::from("Alps/a.jpg")];
        photo.originals = vec![PathBuf::from("a-original.jpg")];
        let library = glint_takeout::Library { photos: vec![photo, library_photo("b.jpg", "Sea", false)], ..Default::default() };
        let mut view = LibraryView::new(library, PathBuf::from("lib"));
        assert_eq!(view.copies(Path::new("a.jpg")), [PathBuf::from("Alps/a.jpg")]);
        assert_eq!(view.originals(Path::new("a.jpg")), [PathBuf::from("a-original.jpg")]);
        assert!(view.copies(Path::new("b.jpg")).is_empty() && view.originals(Path::new("b.jpg")).is_empty());
        view.rename(Path::new("a.jpg"), Path::new("c.jpg"), vec![PathBuf::from("Alps/c.jpg")]);
        assert_eq!(view.copies(Path::new("c.jpg")), [PathBuf::from("Alps/c.jpg")]);
        assert!(view.copies(Path::new("a.jpg")).is_empty());
        // The renamed photo no longer hides the original; that one is a photo of its own next time.
        assert!(view.originals(Path::new("c.jpg")).is_empty());
    }

    #[test]
    fn a_library_forgets_photos_that_left_and_follows_renames() {
        let photos = vec![library_photo("a.jpg", "Alps", true), library_photo("b.jpg", "Alps", false), library_photo("c.jpg", "Sea", false)];
        let library = glint_takeout::Library {
            albums: vec![("Alps".to_owned(), 2), ("Sea".to_owned(), 1)],
            photos,
            ..Default::default()
        };
        let mut view = LibraryView::new(library, PathBuf::from("lib"));
        assert_eq!((view.shown, view.years.clone()), (3, vec![(2023, 3)]));

        view.forget(Path::new("c.jpg"));
        assert_eq!(view.shown, 2);
        assert_eq!(view.entries().len(), 2);
        assert_eq!(view.albums, [("Alps".to_owned(), 1 + 1)]);
        assert_eq!(view.years, [(2023, 2)]);
        view.forget(Path::new("not there.jpg"));
        assert_eq!(view.photos.len(), 2);

        view.filter.favorites = true;
        view.forget(Path::new("a.jpg"));
        assert_eq!((view.shown, view.photos.len()), (0, 1));

        // Nothing comes back while its file is still missing; an undo that restores the file lists it again.
        assert!(!view.bring_back());
        let dir = std::env::temp_dir().join(format!("glint-library-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (kept, back) = (library_photo("b.jpg", "Alps", false), dir.join("back.jpg"));
        let mut view = LibraryView::new(
            glint_takeout::Library {
                albums: vec![("Alps".to_owned(), 1), ("Sea".to_owned(), 1)],
                photos: vec![kept, glint_takeout::Photo { path: back.clone(), ..library_photo("back.jpg", "Sea", false) }],
                ..Default::default()
            },
            dir.clone(),
        );
        view.forget(&back);
        assert_eq!((view.shown, view.albums.clone()), (1, vec![("Alps".to_owned(), 1)]));
        std::fs::write(&back, b"x").unwrap();
        assert!(view.bring_back());
        assert_eq!((view.shown, view.photos.len(), view.years.clone()), (2, 2, vec![(2023, 2)]));
        assert!(view.albums.contains(&("Sea".to_owned(), 1)));
        assert!(!view.bring_back());
        let _ = std::fs::remove_dir_all(&dir);

        view.filter = LibraryFilter { text: "renamed".to_owned(), ..LibraryFilter::default() };
        view.rename(Path::new("b.jpg"), Path::new("renamed.jpg"), Vec::new());
        assert_eq!(view.shown, 1);
        assert_eq!(view.entries()[0].path, PathBuf::from("renamed.jpg"));
    }

    #[test]
    fn crop_scales_onto_a_reduced_copy() {
        assert_eq!(scale_rect([100, 50, 400, 200], (1000, 500), (500, 250)), [50, 25, 200, 100]);
        assert_eq!(scale_rect([999, 499, 1, 1], (1000, 500), (10, 5)), [9, 4, 1, 1]);
        assert_eq!(scale_rect([3, 4, 5, 6], (10, 10), (10, 10)), [3, 4, 5, 6]);
    }

    #[test]
    fn fast_colour_conversion_matches_egui() {
        let mut img = numbered(9, 4);
        img.set_pixel(0, 0, [200, 100, 50, 0]);
        img.set_pixel(1, 0, [200, 100, 50, 128]);
        img.set_pixel(2, 0, [10, 20, 30, 1]);
        let slow = egui::ColorImage::from_rgba_unmultiplied([9, 4], &img.pixels);
        assert_eq!(color_image(&img).pixels, slow.pixels);
        let opaque = numbered(5, 3);
        assert_eq!(color_image_hint(&opaque, true).pixels, egui::ColorImage::from_rgba_unmultiplied([5, 3], &opaque.pixels).pixels);
    }

    /// Timing only: `cargo test -p glint -- --ignored --nocapture pixel_handoff`.
    #[test]
    #[ignore]
    fn pixel_handoff_timing() {
        let img = numbered(6000, 4000);
        let best = |f: &dyn Fn() -> egui::ColorImage| {
            (0..5).map(|_| { let t = Instant::now(); std::hint::black_box(f()); t.elapsed().as_secs_f32() * 1000.0 }).fold(f32::MAX, f32::min)
        };
        let old = best(&|| egui::ColorImage::from_rgba_unmultiplied([6000, 4000], &img.pixels));
        let new = best(&|| color_image(&img));
        let jpeg = best(&|| color_image_hint(&img, true));
        println!("24 MP pixel hand-off: egui {old:.1} ms, new {new:.1} ms, new (opaque format) {jpeg:.1} ms");
    }
}
