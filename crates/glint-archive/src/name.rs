use glint_core::is_supported_path;
use glint_folder::natural_cmp;
use std::cmp::Ordering;
use std::path::Path;

/// Longest full path of an unpacked picture. Windows stops at 259; the rest is left for sidecar files.
const MAX_PATH: usize = 239;
const MIN_DIGITS: usize = 4;

/// Folders and file name of an entry. Some archivers write backslashes; parts that only navigate are dropped.
pub fn split(path: &str) -> Vec<String> {
    path.split(['/', '\\']).filter(|p| !matches!(*p, "" | "." | "..")).map(str::to_owned).collect()
}

/// False for other files and for the resource forks macOS adds next to every picture.
pub fn is_picture(parts: &[String]) -> bool {
    let Some(file) = parts.last() else { return false };
    is_supported_path(Path::new(file))
        && !file.starts_with("._")
        && !parts.iter().any(|p| p.eq_ignore_ascii_case("__MACOSX"))
}

/// Natural order, folder level by folder level.
pub fn reading_order(a: &[String], b: &[String]) -> Ordering {
    a.iter().zip(b).map(|(a, b)| natural_cmp(a, b)).find(|o| o.is_ne()).unwrap_or(a.len().cmp(&b.len()))
}

/// Names for the unpacked files: `0001 folder - original.jpg`.
///
/// The number keeps reading order in any name-sorted listing. It also means that a device name such as
/// `CON.jpg` can never be the whole name.
pub struct Names {
    digits: usize,
    /// Longest file name that fits, see `len`.
    room: usize,
}

impl Names {
    pub fn new(dir: &Path, count: usize) -> Self {
        let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
        Self {
            digits: count.to_string().len().max(MIN_DIGITS),
            room: MAX_PATH.saturating_sub(len(&dir.to_string_lossy()) + 1),
        }
    }

    /// Name a picture has while it is being written; not a picture as far as the viewer is concerned.
    pub fn partial(&self, number: usize) -> String {
        format!("{number:0width$}.part", width = self.digits)
    }

    pub fn page(&self, number: usize, parts: &[String]) -> String {
        let full = clean(&parts.join(" - "));
        let (full, ext) = full.rsplit_once('.').unwrap_or((&full, ""));
        let number = format!("{number:0width$}", width = self.digits);
        let room = self.room.saturating_sub(len(&number) + len(ext) + 2);

        let stem = if len(full) <= room {
            full.to_owned()
        } else {
            // The folders go first: the file name says more about the page.
            let file = parts.last().map(|f| clean(f)).unwrap_or_default();
            shorten(file.rsplit_once('.').map_or("", |(stem, _)| stem), room).trim_end().to_owned()
        };
        if stem.is_empty() {
            format!("{number}.{ext}")
        } else {
            format!("{number} {stem}.{ext}")
        }
    }
}

fn clean(name: &str) -> String {
    let forbidden = |c: char| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
    name.chars().map(|c| if forbidden(c) { '_' } else { c }).collect()
}

/// Length the way the file system counts it: UTF-16 units on Windows, bytes elsewhere.
fn len(s: &str) -> usize {
    s.chars().map(char_len).sum()
}

fn char_len(c: char) -> usize {
    if cfg!(windows) {
        c.len_utf16()
    } else {
        c.len_utf8()
    }
}

fn shorten(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += char_len(c);
        if used > max {
            return &s[..i];
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(room: usize) -> Names {
        Names { digits: 4, room }
    }

    fn page(path: &str) -> String {
        names(200).page(7, &split(path))
    }

    #[test]
    fn names_stay_recognisable_and_legal() {
        assert_eq!(page("cover.jpg"), "0007 cover.jpg");
        assert_eq!(page("Vol 1/Ch 2/p.03.PNG"), "0007 Vol 1 - Ch 2 - p.03.PNG");
        assert_eq!(page("a<b>:\"|?*\u{7}.png"), "0007 a_b_______.png");
        assert_eq!(page("CON.jpg"), "0007 CON.jpg");
        assert_eq!(page("NUL/COM1.png"), "0007 NUL - COM1.png");
    }

    #[test]
    fn navigation_is_dropped() {
        assert_eq!(page("../../evil.png"), "0007 evil.png");
        assert_eq!(page("/abs.png"), "0007 abs.png");
        assert_eq!(page("C:\\x.png"), "0007 C_ - x.png");
        assert_eq!(page("..\\.\\up.png"), "0007 up.png");
    }

    #[test]
    fn long_names_lose_folders_then_their_end() {
        let parts = split("a long folder name/page 12.jpeg");
        assert_eq!(names(30).page(7, &parts), "0007 page 12.jpeg");
        assert_eq!(names(14).page(7, &parts), "0007 page.jpeg");
        assert_eq!(names(0).page(7, &parts), "0007.jpeg");
        let wide = split(&format!("{}.png", "ページ😀".repeat(100)));
        assert!(len(&names(60).page(7, &wide)) <= 60);
    }

    #[test]
    fn counter_grows_with_the_archive() {
        let dir = Path::new("x");
        assert_eq!(Names::new(dir, 12).page(3, &split("a.png")), "0003 a.png");
        assert_eq!(Names::new(dir, 12_345).page(3, &split("a.png")), "00003 a.png");
    }

    #[test]
    fn only_real_pictures_count() {
        for path in ["a.jpg", "x/B.WebP", "x\\c.png"] {
            assert!(is_picture(&split(path)), "{path}");
        }
        for path in ["ComicInfo.xml", "Thumbs.db", "__MACOSX/a.jpg", "x/._a.jpg", ".jpg", "jpg", "", "../"] {
            assert!(!is_picture(&split(path)), "{path}");
        }
    }
}
