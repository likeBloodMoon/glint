use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("glint-fileops-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn filename_rules() {
    let longest = "a".repeat(255);
    for ok in ["a.jpg", ".hidden", "Übung 1.png", "CONSOLE.jpg", "COM0", "COM10.txt", "my.con", "a b", "🌲.png", &longest] {
        assert_eq!(validate_filename(ok), Ok(()), "{ok:?}");
    }
    let (too_long, too_long_utf16) = ("a".repeat(256), "🌲".repeat(128));
    for bad in [
        "", "   ", ".", "..", "a<b", "a>b", "a:b", "a\"b", "a/b", "a\\b", "a|b", "a?b", "a*b", "a\nb", "a\0b", "a.", "a ",
        "CON", "con.jpg", "Prn", "aux.tar.gz", "NUL", "NUL .txt", "com1", "COM9.png", "lpt1", "LPT9.x", "COM¹", "conin$", "CONOUT$.txt",
        &too_long, &too_long_utf16,
    ] {
        assert!(validate_filename(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn unique_path_counts_up() {
    let t = TempDir::new();
    assert_eq!(unique_path(&t.0, "a.jpg"), t.0.join("a.jpg"));
    t.file("a.jpg", "");
    assert_eq!(unique_path(&t.0, "a.jpg"), t.0.join("a (2).jpg"));
    t.file("a (2).jpg", "");
    assert_eq!(unique_path(&t.0, "a.jpg"), t.0.join("a (3).jpg"));
    t.file("plain", "");
    assert_eq!(unique_path(&t.0, "plain"), t.0.join("plain (2)"));
    t.file("x.tar.gz", "");
    assert_eq!(unique_path(&t.0, "x.tar.gz"), t.0.join("x.tar (2).gz"));
}

#[test]
fn rename_keeps_or_changes_extension() {
    let t = TempDir::new();
    let mut path = t.file("a.jpg", "pic");
    for (new_name, expected) in [
        ("holiday", "holiday.jpg"),
        ("holiday.jpeg", "holiday.jpeg"),
        ("Trip 12.05.2024", "Trip 12.05.2024.jpeg"),
        ("Mr. Smith", "Mr. Smith.jpeg"),
        ("Mr. Smith.jpeg", "Mr. Smith.jpeg"),
    ] {
        let renamed = rename(&path, new_name).unwrap();
        assert_eq!(renamed, t.0.join(expected));
        assert_eq!(read(&renamed), "pic");
        path = renamed;
    }
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
}

#[test]
fn rename_can_change_only_the_case() {
    let t = TempDir::new();
    let path = t.file("a.jpg", "pic");
    assert_eq!(read(&rename(&path, "A.jpg").unwrap()), "pic");
}

#[test]
fn rename_refuses_overwrite_and_bad_names() {
    let t = TempDir::new();
    let (a, b) = (t.file("a.jpg", "a"), t.file("b.jpg", "b"));
    assert!(matches!(rename(&a, "b"), Err(GlintError::Invalid(_))));
    for bad in ["", "../b", "x?", "NUL", "end."] {
        assert!(matches!(rename(&a, bad), Err(GlintError::Invalid(_))), "{bad:?}");
    }
    assert!(matches!(rename(&a, &"a".repeat(254)), Err(GlintError::Invalid(_))));
    assert_eq!((read(&a), read(&b)), ("a".into(), "b".into()));
    assert!(matches!(rename(&t.0.join("gone.jpg"), "x"), Err(GlintError::Io(_))));
}

#[test]
fn copy_never_overwrites() {
    let t = TempDir::new();
    let (src, dir) = (t.file("a.jpg", "new"), t.dir("out"));
    fs::write(dir.join("a.jpg"), "old").unwrap();
    let copied = copy_to(&src, &dir).unwrap();
    assert_eq!(copied, dir.join("a (2).jpg"));
    assert_eq!((read(&copied), read(&dir.join("a.jpg")), read(&src)), ("new".into(), "old".into(), "new".into()));
    assert_eq!(copy_to(&src, &t.0).unwrap(), t.0.join("a (2).jpg"));
}

#[test]
fn copy_and_move_report_bad_input() {
    let t = TempDir::new();
    let (src, dir) = (t.file("a.jpg", "a"), t.dir("out"));
    assert!(copy_to(&t.0.join("gone.jpg"), &dir).is_err());
    assert!(copy_to(&src, &t.0.join("nowhere")).is_err());
    assert!(move_to(&src, &t.0.join("nowhere")).is_err());
    assert!(matches!(copy_to(&dir, &t.0), Err(GlintError::Invalid(_))));
    assert!(src.exists());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
}

#[test]
fn move_picks_a_free_name() {
    let t = TempDir::new();
    let (src, dir) = (t.file("a.jpg", "new"), t.dir("out"));
    fs::write(dir.join("a.jpg"), "old").unwrap();
    let moved = move_to(&src, &dir).unwrap();
    assert_eq!(moved, dir.join("a (2).jpg"));
    assert_eq!((read(&moved), read(&dir.join("a.jpg"))), ("new".into(), "old".into()));
    assert!(!src.exists());
    assert_eq!(move_to(&moved, &t.0.join("out").join(".")).unwrap(), moved);
}

#[test]
fn cross_volume_move_copies_then_deletes() {
    let t = TempDir::new();
    let (src, dir) = (t.file("a.jpg", "a"), t.dir("out"));
    let moved = copy_then_delete(&src, &dir).unwrap();
    assert_eq!(read(&moved), "a");
    assert!(!src.exists());
}

#[test]
fn only_web_urls_are_accepted() {
    for ok in ["http://example.com", "HTTPS://example.com/a?b=c#d"] {
        assert!(is_web_url(ok), "{ok}");
    }
    for bad in [
        "", "example.com", "file:///C:/Windows/notepad.exe", "ftp://example.com", "javascript:alert(1)", "calc.exe",
        "http://", "https:///x", "https:example.com", " https://example.com", "https://a b", "https://a\0b",
    ] {
        assert!(matches!(open_url(bad), Err(GlintError::Invalid(_))), "{bad:?}");
    }
}

#[test]
fn wallpaper_rejects_formats_windows_cannot_use() {
    for name in ["a.webp", "a.gif", "a.tiff", "a"] {
        assert!(matches!(set_wallpaper(Path::new(name)), Err(GlintError::Unsupported(_))), "{name}");
    }
}

#[test]
fn missing_files_are_reported_before_reaching_the_shell() {
    let gone = std::env::temp_dir().join("glint-fileops-does-not-exist.jpg");
    for op in [delete_to_recycle_bin, show_in_explorer, open_with_dialog, open_default, set_wallpaper] {
        assert!(matches!(op(&gone), Err(GlintError::Io(e)) if e.kind() == ErrorKind::NotFound));
    }
}

#[test]
fn shell_length_limit_counts_the_terminator() {
    assert!(wide::fits_max_path(&[b'a'.into(); 259]));
    assert!(!wide::fits_max_path(&[b'a'.into(); 260]));
}

#[test]
fn verbatim_prefixes() {
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let long = "x".repeat(300);
    assert_eq!(wide::extend_if_long(w(r"C:\a.jpg")), w(r"C:\a.jpg"));
    assert_eq!(wide::extend_if_long(w(&format!(r"C:\{long}"))), w(&format!(r"\\?\C:\{long}")));
    assert_eq!(wide::extend_if_long(w(&format!(r"\\srv\s\{long}"))), w(&format!(r"\\?\UNC\srv\s\{long}")));
    assert_eq!(wide::extend_if_long(w(&format!(r"\\?\C:\{long}"))), w(&format!(r"\\?\C:\{long}")));
    assert_eq!(wide::strip_verbatim(w(r"\\?\C:\a.jpg")), w(r"C:\a.jpg"));
    assert_eq!(wide::strip_verbatim(w(r"\\?\UNC\srv\s\a.jpg")), w(r"\\srv\s\a.jpg"));
    assert_eq!(wide::strip_verbatim(w(r"\\srv\s\a.jpg")), w(r"\\srv\s\a.jpg"));
}
