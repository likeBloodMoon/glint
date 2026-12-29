use crate::names::split_ext;
use std::path::{Path, PathBuf};

/// Longest file name, in UTF-16 units or bytes. File systems stop at 255; the rest is for ` (2)` and the like.
const MAX_NAME: usize = 230;

/// Folders and file name of an entry. Parts that only navigate are dropped.
pub fn split(path: &str) -> Vec<String> {
    path.split(['/', '\\']).filter(|p| !matches!(*p, "" | "." | "..")).map(str::to_owned).collect()
}

/// A name Windows accepts. The same change is made to a photo and its sidecar, so they still match.
pub fn clean(name: &str) -> String {
    let forbidden = |c: char| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
    let mut clean: String = name.chars().map(|c| if forbidden(c) { '_' } else { c }).collect();
    let kept = clean.trim_end_matches(['.', ' ']).len();
    let trailing = clean.len() - kept;
    clean.truncate(kept);
    clean.extend(std::iter::repeat_n('_', trailing));

    let device = clean.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = device.strip_prefix("COM").or(device.strip_prefix("LPT")).unwrap_or_default();
    let mut digits = numbered.chars();
    let port = matches!((digits.next(), digits.next()), (Some('0'..='9' | '¹' | '²' | '³'), None));
    if port || matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        clean.insert(0, '_');
    }
    shorten(clean)
}

fn shorten(name: String) -> String {
    if name.len() <= MAX_NAME {
        return name;
    }
    let (stem, ext) = split_ext(&name);
    let ext = if ext.len() > 16 { "" } else { ext };
    let mut end = (MAX_NAME - ext.len()).min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ext}", stem[..end].trim_end())
}

/// `photo.jpg` for the first copy, `photo (2).jpg` for the second.
pub fn numbered(name: &str, copy: u32) -> String {
    if copy < 2 {
        return name.to_owned();
    }
    let (stem, ext) = split_ext(name);
    format!("{stem} ({copy}){ext}")
}

/// The name a file has while it is being written.
pub fn partial(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".glint-part");
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_legal_everywhere() {
        for (name, expected) in [
            ("Trip.", "Trip_"),
            ("What? 1:2 .. ", "What_ 1_2____"),
            ("C:", "C_"),
            ("con", "_con"),
            ("NUL.jpg.json", "_NUL.jpg.json"),
            ("com1 .jpg", "_com1 .jpg"),
            ("com10.jpg", "com10.jpg"),
            ("a\0b.jpg", "a_b.jpg"),
            ("Fényképek 📷.jpg", "Fényképek 📷.jpg"),
        ] {
            assert_eq!(clean(name), expected);
        }
        let long = clean(&format!("{}.jpeg", "é".repeat(400)));
        assert!(long.len() <= MAX_NAME && long.ends_with("é.jpeg"));
        assert!(clean(&"x".repeat(5000)).len() <= MAX_NAME);
    }

    #[test]
    fn navigation_is_dropped() {
        assert_eq!(split("/a/../..\\b/./c.jpg"), ["a", "b", "c.jpg"]);
        assert!(split("../").is_empty());
    }
}
