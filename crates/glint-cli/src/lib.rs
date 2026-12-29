//! Command-line parsing for Glint.

use glint_core::APP_NAME;
use std::path::PathBuf;

const DEFAULT_SLIDESHOW_S: f32 = 4.0;
const MIN_SLIDESHOW_S: f32 = 0.5;
const MAX_SLIDESHOW_S: f32 = 3600.0;

/// What the process was asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Run,
    Help,
    Version,
    Register,
    Unregister,
}

/// Parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub action: Action,
    pub paths: Vec<PathBuf>,
    pub fullscreen: bool,
    /// Seconds per image when a slideshow was requested.
    pub slideshow: Option<f32>,
}

/// Parse the arguments, without `argv[0]`. With several action flags the first wins, except that help always wins.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> std::result::Result<Args, String> {
    let mut out = Args { action: Action::Run, paths: Vec::new(), fullscreen: false, slideshow: None };
    let mut args = args.into_iter().peekable();
    let mut flags_done = false;

    while let Some(arg) = args.next() {
        if flags_done {
            out.paths.extend(to_path(&arg));
            continue;
        }
        match arg.as_str() {
            "--" => flags_done = true,
            "-h" | "--help" | "/?" => out.action = Action::Help,
            "-V" | "--version" => set_action(&mut out.action, Action::Version),
            "--register" => set_action(&mut out.action, Action::Register),
            "--unregister" => set_action(&mut out.action, Action::Unregister),
            "-f" | "--fullscreen" => out.fullscreen = true,
            "-s" | "--slideshow" => {
                let seconds = match args.next_if(|next| looks_numeric(next)) {
                    Some(value) => parse_seconds(&value)?,
                    None => DEFAULT_SLIDESHOW_S,
                };
                out.slideshow = Some(seconds);
            }
            other => {
                if let Some(value) = other.strip_prefix("--slideshow=").or_else(|| other.strip_prefix("-s=")) {
                    out.slideshow = Some(parse_seconds(value)?);
                } else if other.starts_with('-') && other.len() > 1 {
                    return Err(format!(
                        "unknown option '{other}'. Run 'glint --help' for the list, or put '--' before a file name that starts with '-'."
                    ));
                } else {
                    out.paths.extend(to_path(other));
                }
            }
        }
    }
    Ok(out)
}

fn set_action(current: &mut Action, new: Action) {
    if *current == Action::Run {
        *current = new;
    }
}

/// Rejects the words `f32::from_str` accepts ("inf", "nan"), which are more likely to be paths.
fn looks_numeric(s: &str) -> bool {
    !s.contains(|c: char| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) && s.parse::<f32>().is_ok()
}

fn parse_seconds(value: &str) -> std::result::Result<f32, String> {
    match value.parse::<f32>() {
        Ok(s) if (MIN_SLIDESHOW_S..=MAX_SLIDESHOW_S).contains(&s) => Ok(s),
        _ => Err(format!(
            "invalid slideshow interval '{value}': expected {MIN_SLIDESHOW_S} to {MAX_SLIDESHOW_S} seconds."
        )),
    }
}

/// `None` for an empty argument. Quotes are trimmed one-sided too: Windows turns `"C:\pics\"` into `C:\pics"`.
fn to_path(arg: &str) -> Option<PathBuf> {
    let arg = arg.trim_matches('"');
    if arg.is_empty() {
        return None;
    }
    Some(file_url_to_path(arg).unwrap_or_else(|| PathBuf::from(arg)))
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let scheme = url.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let decoded = percent_decode(url.get(7..)?);
    let (host, path) = decoded.split_at(decoded.find('/')?);
    let path = if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        format!("//{decoded}")
    } else {
        let b = path.as_bytes();
        let has_drive = b.len() >= 3 && b[1].is_ascii_alphabetic() && b[2] == b':';
        path[usize::from(has_drive)..].to_owned()
    };
    Some(PathBuf::from(if cfg!(windows) { path.replace('/', "\\") } else { path }))
}

fn percent_decode(s: &str) -> String {
    let hex = |b: Option<&u8>| b.and_then(|&b| (b as char).to_digit(16));
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match (b, hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text for `--help`.
pub fn help_text() -> String {
    format!(
        "\
{} - a fast photo viewer

Usage: glint [OPTIONS] [FILE | FOLDER]...

Options:
  -f, --fullscreen           Start in full screen
  -s, --slideshow [SECONDS]  Start a slideshow ({MIN_SLIDESHOW_S} to {MAX_SLIDESHOW_S} s per image, default {DEFAULT_SLIDESHOW_S})
      --register             Add Glint to the Windows \"Open with\" list
      --unregister           Remove Glint from the \"Open with\" list
  -h, --help                 Show this help
  -V, --version              Show the version
      --                     Treat everything after this as a path

Shortcuts:
  Left / Right               Previous / next image
  Mouse wheel, + / -         Zoom
  0 / 1                      Fit to window / actual size
  R / Shift+R                Rotate right / left
  F11 / S                    Full screen / slideshow
  C / Ctrl+Z                 Crop / undo
  Ctrl+O / Ctrl+S            Open / save
  Delete                     Move to the Recycle Bin
  F1                         All shortcuts
",
        version_text()
    )
}

/// Name and version, e.g. "Glint 0.5.0".
pub fn version_text() -> String {
    format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"))
}

/// What to show first.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    Nothing,
    File(PathBuf),
    Folder(PathBuf),
    Files(Vec<PathBuf>),
}

/// Pick the start target from command-line paths, dropping missing ones. Files take precedence over folders;
/// with folders only, the first one is used.
pub fn start_target(paths: &[PathBuf]) -> Start {
    let mut files = Vec::new();
    let mut folder = None;
    for path in paths {
        match std::fs::metadata(path) {
            Ok(m) if m.is_dir() => {
                folder.get_or_insert(path);
            }
            Ok(_) => files.push(path.clone()),
            Err(_) => {}
        }
    }
    match (files.len(), folder) {
        (0, None) => Start::Nothing,
        (0, Some(folder)) => Start::Folder(folder.clone()),
        (1, _) => Start::File(files.remove(0)),
        _ => Start::Files(files),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> std::result::Result<Args, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    fn paths(args: &[&str]) -> Vec<PathBuf> {
        p(args).unwrap().paths
    }

    #[test]
    fn no_args_runs() {
        let expected = Args { action: Action::Run, paths: vec![], fullscreen: false, slideshow: None };
        assert_eq!(p(&[]).unwrap(), expected);
    }

    #[test]
    fn action_flags() {
        for (flag, action) in [
            ("-h", Action::Help),
            ("--help", Action::Help),
            ("/?", Action::Help),
            ("-V", Action::Version),
            ("--version", Action::Version),
            ("--register", Action::Register),
            ("--unregister", Action::Unregister),
        ] {
            assert_eq!(p(&[flag]).unwrap().action, action, "{flag}");
        }
        assert_eq!(p(&["--register", "--help", "-V"]).unwrap().action, Action::Help);
        assert_eq!(p(&["--register", "--unregister"]).unwrap().action, Action::Register);
    }

    #[test]
    fn fullscreen_flags() {
        assert!(p(&["-f"]).unwrap().fullscreen);
        assert!(p(&["a.png", "--fullscreen"]).unwrap().fullscreen);
    }

    #[test]
    fn slideshow_values() {
        for (args, seconds) in [
            (&["-s"][..], 4.0),
            (&["--slideshow"], 4.0),
            (&["-s", "7"], 7.0),
            (&["--slideshow", "2.5"], 2.5),
            (&["--slideshow=2.5"], 2.5),
            (&["-s=3"], 3.0),
            (&["-s", "0.5"], 0.5),
            (&["-s", "3600"], 3600.0),
            (&["-s", "-f"], 4.0),
        ] {
            let a = p(args).unwrap();
            assert_eq!(a.slideshow, Some(seconds), "{args:?}");
            assert!(a.paths.is_empty(), "{args:?}");
        }
    }

    #[test]
    fn slideshow_leaves_paths_alone() {
        for path in ["pics", "nan", "inf", "2024-05.jpg", "e"] {
            let a = p(&["-s", path]).unwrap();
            assert_eq!((a.slideshow, a.paths), (Some(4.0), vec![PathBuf::from(path)]));
        }
    }

    #[test]
    fn slideshow_bounds() {
        for args in [
            &["-s", "0.49"][..],
            &["-s", "3601"],
            &["-s", "0"],
            &["-s", "-5"],
            &["--slideshow="],
            &["--slideshow=abc"],
            &["--slideshow=nan"],
            &["--slideshow=inf"],
        ] {
            assert!(p(args).unwrap_err().contains("slideshow"), "{args:?}");
        }
    }

    #[test]
    fn unknown_flags_are_errors() {
        for flag in ["-x", "--nope", "--fullscreen=1", "---"] {
            assert!(p(&[flag]).unwrap_err().contains(flag));
        }
        assert_eq!(paths(&["-"]), [PathBuf::from("-")]);
    }

    #[test]
    fn double_dash_ends_flags() {
        let a = p(&["-f", "--", "-x.png", "--help", "--"]).unwrap();
        assert_eq!(a.action, Action::Run);
        assert_eq!(a.paths, ["-x.png", "--help", "--"].map(PathBuf::from));
    }

    #[test]
    fn plain_paths() {
        assert_eq!(paths(&["a b.jpg", "../c.png"]), ["a b.jpg", "../c.png"].map(PathBuf::from));
        assert_eq!(paths(&["\"C:\\my pics\\a.jpg\"", "C:\\pics\""]), ["C:\\my pics\\a.jpg", "C:\\pics"].map(PathBuf::from));
        assert!(paths(&["", "\"\""]).is_empty());
        assert_eq!(paths(&["100%25.jpg"]), [PathBuf::from("100%25.jpg")]);
        assert_eq!(paths(&["képek€€.jpg"]), [PathBuf::from("képek€€.jpg")]);
    }

    #[test]
    fn file_urls() {
        for (url, path) in [
            ("file:///C:/x.jpg", "C:/x.jpg"),
            ("FILE:///C:/my%20pics/%C3%A9.jpg", "C:/my pics/é.jpg"),
            ("file://localhost/D:/x.jpg", "D:/x.jpg"),
            ("file:///home/me/x.jpg", "/home/me/x.jpg"),
            ("file://server/share/x.jpg", "//server/share/x.jpg"),
            ("file:///C:/100%.jpg", "C:/100%.jpg"),
            ("file:///C:/a%2", "C:/a%2"),
            ("file:///C:/%zz+é", "C:/%zz+é"),
        ] {
            assert_eq!(paths(&[url]), [PathBuf::from(path)], "{url}");
        }
    }

    #[test]
    fn texts() {
        assert_eq!(version_text(), concat!("Glint ", env!("CARGO_PKG_VERSION")));
        let help = help_text();
        for flag in ["--help", "--version", "--fullscreen", "--slideshow", "--register", "--unregister"] {
            assert!(help.contains(flag), "{flag}");
        }
        assert!(help.lines().all(|l| l.len() <= 100));
    }

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn start_targets() {
        let dir = TempDir(std::env::temp_dir().join(format!("glint-cli-test-{}", std::process::id())));
        let root = &dir.0;
        let (a, b, sub, gone) = (root.join("a.png"), root.join("b.png"), root.join("sub"), root.join("gone.png"));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();

        assert_eq!(start_target(&[]), Start::Nothing);
        assert_eq!(start_target(&[gone.clone()]), Start::Nothing);
        assert_eq!(start_target(&[gone.clone(), a.clone()]), Start::File(a.clone()));
        assert_eq!(start_target(&[sub.clone()]), Start::Folder(sub.clone()));
        assert_eq!(start_target(&[sub.clone(), root.clone()]), Start::Folder(sub.clone()));
        assert_eq!(start_target(&[sub.clone(), a.clone()]), Start::File(a.clone()));
        assert_eq!(start_target(&[b.clone(), gone, sub, a.clone()]), Start::Files(vec![b, a]));
    }
}
