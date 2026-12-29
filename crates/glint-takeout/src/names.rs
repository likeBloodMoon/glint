use glint_core::is_supported_path;
use std::path::Path;

/// Names at least this long (in bytes) may have been cut by the export. Google keeps 46 characters.
pub const CUT_MIN: usize = 40;

const SUPPLEMENT: &str = "supplemental-metadata";

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "m4v", "3gp", "3g2", "avi", "mkv", "webm", "mp", "mv", "mpg", "mpeg", "wmv", "mts", "m2ts",
];

/// What Google Photos appends to the name of an edited copy, as far as known.
const EDITED_WORDS: &[&str] = &[
    "edited", "bearbeitet", "editada", "editado", "modifié", "modificato", "modificata", "bewerkt", "szerkesztve",
    "edytowane", "upraveno", "upravené", "redigerad", "redigeret", "redigert", "muokattu", "editat", "düzenlendi",
    "изменено", "измененный", "отредактировано", "змінено", "编辑", "已编辑", "已編輯", "編集済み", "수정됨", "đã chỉnh sửa",
];

/// True for the video types found in an export, including the clips of motion photos (.MP, .MV).
pub fn is_video(path: &Path) -> bool {
    path.extension().is_some_and(|e| VIDEO_EXTENSIONS.iter().any(|v| e.eq_ignore_ascii_case(v)))
}

pub fn is_media(name: &str) -> bool {
    let path = Path::new(name);
    is_supported_path(path) || is_video(path)
}

/// The name without `.json`, or `None` for other files.
pub fn json_body(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(5)?;
    let (body, ext) = (name.get(..at)?, name.get(at..)?);
    (!body.is_empty() && ext.eq_ignore_ascii_case(".json")).then_some(body)
}

/// Splits `IMG_1(2)` into `IMG_1` and `(2)`; a space before the bracket belongs to the number.
pub fn split_number(s: &str) -> (&str, &str) {
    let Some(open) = s.rfind('(') else { return (s, "") };
    let Some(digits) = s[open + 1..].strip_suffix(')') else { return (s, "") };
    if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return (s, "");
    }
    let base = &s[..open];
    let base = base.strip_suffix(' ').unwrap_or(base);
    if base.is_empty() {
        (s, "")
    } else {
        s.split_at(base.len())
    }
}

/// Splits at the last dot, which stays with the extension.
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Removes `.supplemental-metadata`, however much of it is left.
fn strip_supplement(s: &str) -> Option<&str> {
    let (name, tail) = split_ext(s);
    let tail = tail.strip_prefix('.')?;
    let cut = SUPPLEMENT.get(..tail.len()).is_some_and(|p| p.eq_ignore_ascii_case(tail));
    let abbreviated = tail.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("sup"))
        && tail.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-');
    (cut || abbreviated).then_some(name)
}

/// Splits `IMG_1-edited` into `IMG_1` and `edited`. The word may be cut and is in the user's language.
pub fn split_edited(stem: &str) -> Option<(&str, &str)> {
    let (root, word) = stem.rsplit_once('-')?;
    let letters = word.chars().all(|c| c.is_alphabetic() || (!c.is_ascii() && !c.is_numeric()));
    let plausible = if word.is_empty() { root.len() >= CUT_MIN - 5 } else { letters || is_edited_word(word) };
    (!root.is_empty() && plausible).then_some((root, word))
}

pub fn is_edited_word(word: &str) -> bool {
    EDITED_WORDS.contains(&word.to_lowercase().as_str())
}

/// True for the beginning of an edited word as well: long names lose their end.
pub fn is_cut_edited_word(word: &str) -> bool {
    let word = word.to_lowercase();
    EDITED_WORDS.iter().any(|w| w.starts_with(&word))
}

/// One way to understand the name of a sidecar.
pub struct Reading<'a> {
    /// The media name it stands for, lower case, possibly cut.
    pub name: String,
    pub raw: &'a str,
    /// `(1)` of a numbered duplicate, else empty.
    pub number: &'a str,
    /// The name may have lost its end.
    pub cut: bool,
}

/// Every way to understand the name of a sidecar. Empty for an album's `metadata.json`.
pub fn readings<'a>(json: &'a str) -> Vec<Reading<'a>> {
    let mut list = Vec::with_capacity(3);
    let Some(body) = json_body(json).filter(|b| !b.eq_ignore_ascii_case("metadata")) else { return list };
    let mut add = |raw: &'a str, number, cut| {
        // A cut in the middle of a character leaves a replacement character behind.
        let raw = raw.trim_end_matches('\u{fffd}');
        if !raw.is_empty() {
            list.push(Reading { name: raw.to_lowercase(), raw, number, cut: cut && !is_media(raw) });
        }
    };
    let (base, number) = split_number(body);
    let name = strip_supplement(base);
    if let Some(name) = name {
        add(name, number, false);
    }
    add(base, number, name.is_none());
    if !number.is_empty() {
        add(body, "", false);
    }
    list
}

/// True when the name alone shows that this .json describes a media file.
pub fn is_sidecar_name(json: &str) -> bool {
    readings(json).iter().any(|r| is_media(r.raw))
}
