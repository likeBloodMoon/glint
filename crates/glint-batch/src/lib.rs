//! Converts, resizes and renames many pictures in one go.

mod names;
mod run;
#[cfg(test)]
mod tests;

pub use names::plan;
pub use run::run;

use glint_core::ImageFormat;
use glint_edit::SaveFormat;
use names::{Names, Token};
use std::collections::HashSet;
use std::mem::discriminant;
use std::path::{Path, PathBuf};

/// Largest percentage a job may enlarge by.
pub const MAX_PERCENT: u32 = 1000;

const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Output format. WebP is written lossless.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// The format of the source, or JPEG (PNG for a transparent picture) when Glint cannot write that one.
    Keep,
    Jpeg,
    Png,
    WebP,
    Bmp,
    Tiff,
}

impl Format {
    /// Every choice, in the order to offer them.
    pub const ALL: [Self; 6] = [Self::Keep, Self::Jpeg, Self::Png, Self::WebP, Self::Bmp, Self::Tiff];

    pub fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep",
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
        }
    }
}

/// Output size in pixels. The aspect ratio is always kept, and only `Percent` above 100 enlarges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Keep,
    LongSide(u32),
    Percent(u32),
    /// Largest width and height.
    Within(u32, u32),
}

impl Size {
    /// The size a `w` x `h` picture ends up with.
    fn apply(self, w: u32, h: u32) -> (u32, u32) {
        match self {
            Self::Keep => (w, h),
            Self::LongSide(side) => glint_resize::fit_within(w, h, side, side),
            Self::Within(max_w, max_h) => glint_resize::fit_within(w, h, max_w, max_h),
            Self::Percent(percent) => {
                let scale = |v: u32| {
                    let scaled = (u64::from(v) * u64::from(percent) + 50) / 100;
                    u32::try_from(scaled.max(1)).unwrap_or(u32::MAX)
                };
                (scale(w), scale(h))
            }
        }
    }

    fn never_changes(self) -> bool {
        matches!(self, Self::Keep | Self::Percent(100))
    }
}

/// Where the new files go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    SameFolder,
    /// A folder of this name next to each source.
    Subfolder(String),
    Folder(PathBuf),
}

impl Destination {
    fn folder_for(&self, source: &Path) -> PathBuf {
        let parent = source.parent().unwrap_or(Path::new(""));
        match self {
            Self::SameFolder => parent.to_path_buf(),
            Self::Subfolder(name) => parent.join(name),
            Self::Folder(folder) => folder.clone(),
        }
    }
}

/// What to do when the target already exists. Pictures of one batch never replace each other: whatever the
/// choice here, a name taken by another of them gets a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Write "name (2).jpg" instead.
    Number,
    Overwrite,
    Skip,
}

/// Everything the user chose for a batch.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub format: Format,
    /// 1 to 100.
    pub jpeg_quality: u8,
    pub size: Size,
    pub destination: Destination,
    /// File name without extension. `{name}` is the original one, `{n}` a counter (`{n:3}` gives 001), `{w}` and
    /// `{h}` the output size.
    pub name: String,
    /// First value of `{n}`.
    pub start_number: u32,
    /// Without it only a star rating is carried over.
    pub keep_metadata: bool,
    pub conflict: Conflict,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            format: Format::Keep,
            jpeg_quality: 90,
            size: Size::Keep,
            destination: Destination::Subfolder("Converted".to_owned()),
            name: "{name}".to_owned(),
            start_number: 1,
            keep_metadata: true,
            conflict: Conflict::Number,
        }
    }
}

/// One source and the file it becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub source: PathBuf,
    pub target: PathBuf,
}

/// What [`run`] did. After a cancelled run the three do not add up to the number of sources.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// New or replaced files, in the order of their sources.
    pub written: Vec<PathBuf>,
    /// Pictures whose target existed (`Conflict::Skip`), or that would have replaced themselves unchanged.
    pub skipped: usize,
    /// Sources with the reason they failed. A picture that was written but whose rating could not be saved is
    /// listed here too.
    pub failed: Vec<(PathBuf, String)>,
}

/// Format `source` is written in. `None` when that depends on whether the picture turns out to be transparent.
fn output_format(source: &Path, job: &Job) -> Option<SaveFormat> {
    let quality = job.jpeg_quality.clamp(1, 100);
    match job.format {
        Format::Keep => SaveFormat::from_path(source, quality),
        Format::Jpeg => Some(SaveFormat::Jpeg { quality }),
        Format::Png => Some(SaveFormat::Png),
        Format::WebP => Some(SaveFormat::WebP),
        Format::Bmp => Some(SaveFormat::Bmp),
        Format::Tiff => Some(SaveFormat::Tiff),
    }
}

/// [`output_format`] with a guess, from the kind of file alone, where only the pixels can tell.
fn expected_format(source: &Path, job: &Job) -> SaveFormat {
    use ImageFormat::*;
    output_format(source, job).unwrap_or_else(|| match ImageFormat::from_path(source) {
        Gif | Ico | Svg | Psd | Dds | Tga | Farbfeld => SaveFormat::Png,
        _ => SaveFormat::Jpeg { quality: job.jpeg_quality.clamp(1, 100) },
    })
}

/// The source's own extension if it already stands for `format` (".JPG", ".jpeg"), else the usual one.
fn extension_for(source: &Path, format: SaveFormat) -> String {
    SaveFormat::from_path(source, 90)
        .filter(|own| discriminant(own) == discriminant(&format))
        .and_then(|_| source.extension()?.to_str().map(str::to_owned))
        .unwrap_or_else(|| format.extension().to_owned())
}

/// Whether the quality setting matters: some of the files are expected to be written as JPEG.
pub fn writes_jpeg(sources: &[PathBuf], job: &Job) -> bool {
    sources.iter().any(|s| matches!(expected_format(s, job), SaveFormat::Jpeg { .. }))
}

/// The first resulting name, e.g. `IMG_0001.jpg -> Converted\holiday-001.jpg`; empty without sources.
/// `{w}` and `{h}` are shown as they are, since the size is only known once the picture is read.
pub fn preview(sources: &[PathBuf], job: &Job) -> String {
    let Some(source) = sources.first() else { return String::new() };
    let target = Names::new(sources).target(source, 0, job);
    let file = Path::new(target.file_name().unwrap_or_default());
    let shown = match &job.destination {
        Destination::SameFolder => file.to_path_buf(),
        Destination::Subfolder(name) => Path::new(name).join(file),
        Destination::Folder(folder) => Path::new(folder.file_name().unwrap_or(folder.as_os_str())).join(file),
    };
    format!("{} -> {}", source.file_name().unwrap_or_default().to_string_lossy(), shown.display())
}

/// Check a job before starting it. The error is a sentence for the user.
pub fn validate(sources: &[PathBuf], job: &Job) -> Result<(), String> {
    let Some(first) = sources.first() else { return Err("No pictures selected.".to_owned()) };
    match job.size {
        Size::LongSide(0) | Size::Within(0, _) | Size::Within(_, 0) => return Err("Enter a size.".to_owned()),
        Size::Percent(p) if !(1..=MAX_PERCENT).contains(&p) => {
            return Err(format!("Enter a percentage from 1 to {MAX_PERCENT}."));
        }
        _ => {}
    }
    validate_pattern(first, job)?;
    validate_destination(sources, &job.destination)?;

    let keeps_format = |source: &PathBuf| {
        let own = SaveFormat::from_path(source, 90);
        own.zip(output_format(source, job)).is_some_and(|(a, b)| discriminant(&a) == discriminant(&b))
    };
    let in_place = job.destination == Destination::SameFolder && job.name == "{name}";
    let same_format = || job.format == Format::Keep || sources.iter().all(keeps_format);
    if in_place && job.size.never_changes() && job.keep_metadata && same_format() {
        return Err("Nothing would change. Choose a format, size, name or folder.".to_owned());
    }
    Ok(())
}

fn validate_pattern(first: &Path, job: &Job) -> Result<(), String> {
    if job.name.trim().is_empty() {
        return Err("Enter a name.".to_owned());
    }
    let tokens = names::parse(&job.name);
    for token in &tokens {
        match token {
            Token::Text(text) => check_characters(text, "File names")?,
            Token::Unknown(text) => return Err(format!("{text} is not a known placeholder.")),
            _ => {}
        }
    }
    let name = names::expand(&tokens, first, job.start_number.into(), None);
    if is_reserved_device(&name) {
        return Err(format!("\"{name}\" is a name reserved by Windows."));
    }
    Ok(())
}

fn validate_destination(sources: &[PathBuf], destination: &Destination) -> Result<(), String> {
    match destination {
        Destination::SameFolder => return Ok(()),
        Destination::Subfolder(name) => {
            if name.trim().is_empty() {
                return Err("Enter a name for the subfolder.".to_owned());
            }
            check_characters(name, "Folder names")?;
            if name.ends_with(['.', ' ']) {
                return Err("Folder names cannot end with a dot or a space.".to_owned());
            }
            if is_reserved_device(name) {
                return Err(format!("\"{name}\" is a name reserved by Windows."));
            }
        }
        Destination::Folder(folder) if folder.as_os_str().is_empty() => return Err("Choose a folder.".to_owned()),
        Destination::Folder(folder) => return check_folder(folder),
    }
    let parents: HashSet<&Path> = sources.iter().filter_map(|s| s.parent()).collect();
    parents.iter().try_for_each(|parent| check_folder(&destination.folder_for(&parent.join("x"))))
}

/// Whether `folder` exists or could be created, judged by its nearest existing ancestor.
fn check_folder(folder: &Path) -> Result<(), String> {
    match folder.ancestors().find(|a| a.as_os_str().is_empty() || a.exists()) {
        Some(a) if a.as_os_str().is_empty() || a.is_dir() => Ok(()),
        Some(a) => Err(format!("\"{}\" is a file, not a folder.", a.display())),
        None => Err(format!("\"{}\" cannot be reached.", folder.display())),
    }
}

fn check_characters(text: &str, what: &str) -> Result<(), String> {
    match text.chars().find(|c| c.is_control() || FORBIDDEN.contains(c)) {
        Some(c) if c.is_control() => Err(format!("{what} cannot contain control characters.")),
        Some(c) => Err(format!("{what} cannot contain {c}")),
        None => Ok(()),
    }
}

fn is_reserved_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}
