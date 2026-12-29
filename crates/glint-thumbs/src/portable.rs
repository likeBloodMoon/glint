// Kept in sync with crates/glint-settings/src/portable.rs: the two crates do not depend on each other,
// but must agree on where Glint's data lives.
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MARKER: &str = "glint.portable";
const DATA_DIR: &str = "GlintData";

/// This process's portable data folder, or `None` when data lives in the per-user folders.
pub fn portable_dir() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| portable_root(&std::env::current_exe().ok()?)).as_deref()
}

/// `GlintData` next to `exe` if portable mode is asked for there and the folder can be written.
fn portable_root(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent().filter(|p| !p.as_os_str().is_empty())?;
    let data = folder.join(DATA_DIR);
    let wanted = data.is_dir() || folder.join(MARKER).is_file();
    (wanted && fs::create_dir_all(&data).is_ok() && is_writable(&data)).then_some(data)
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".{}-{}.probe", env!("CARGO_PKG_NAME"), std::process::id()));
    let created = File::create(&probe).is_ok();
    let _ = fs::remove_file(&probe);
    created
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("glint-thumbs-portable-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn marker_file_creates_the_data_folder() {
        let dir = TempDir::new("marker");
        fs::write(dir.path().join(MARKER), b"").unwrap();
        let data = dir.path().join(DATA_DIR);
        assert_eq!(portable_root(&dir.path().join("glint.exe")), Some(data.clone()));
        assert_eq!(fs::read_dir(&data).unwrap().count(), 0);
    }

    #[test]
    fn data_folder_alone_is_enough() {
        let dir = TempDir::new("folder");
        let data = dir.path().join(DATA_DIR);
        fs::create_dir(&data).unwrap();
        assert_eq!(portable_root(&dir.path().join("glint.exe")), Some(data));
    }

    #[test]
    fn not_portable_without_either() {
        let dir = TempDir::new("neither");
        assert_eq!(portable_root(&dir.path().join("glint.exe")), None);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn exe_without_parent_is_not_portable() {
        for exe in ["", "glint.exe", "/"] {
            assert_eq!(portable_root(Path::new(exe)), None);
        }
    }

    #[test]
    fn unusable_data_folder_falls_back() {
        let dir = TempDir::new("unusable");
        fs::write(dir.path().join(MARKER), b"").unwrap();
        fs::write(dir.path().join(DATA_DIR), b"a file, not a folder").unwrap();
        assert_eq!(portable_root(&dir.path().join("glint.exe")), None);
        assert!(!is_writable(&dir.path().join("missing")));
    }
}
