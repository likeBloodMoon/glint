use glint_core::{GlintError, Result};
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(from, to)
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

pub fn show_in_explorer(path: &Path) -> Result<()> {
    xdg_open(path.parent().unwrap_or(path).as_os_str())
}

pub fn open_with_dialog(_path: &Path) -> Result<()> {
    Err(GlintError::unsupported("the \"Open with\" picker needs Windows"))
}

pub fn print(_path: &Path) -> Result<()> {
    Err(GlintError::unsupported("printing needs Windows"))
}

pub fn open_default(path: &Path) -> Result<()> {
    xdg_open(path.as_os_str())
}

pub fn open_url(url: &str) -> Result<()> {
    xdg_open(OsStr::new(url))
}

pub fn set_wallpaper(_path: &Path) -> Result<()> {
    Err(GlintError::unsupported("setting the desktop background needs Windows"))
}

fn xdg_open(target: &OsStr) -> Result<()> {
    let mut child = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap the child so it does not linger as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
