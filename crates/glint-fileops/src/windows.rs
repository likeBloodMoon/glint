use crate::wide::{extend_if_long, fits_max_path, strip_verbatim};
use glint_core::{GlintError, Result};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Storage::FileSystem::{GetShortPathNameW, MoveFileExW};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::UI::Shell::{
    ILFree, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW, SE_ERR_NOASSOC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER, SW_SHOWNORMAL,
};

/// COM on the current thread for as long as the value lives.
struct Com {
    owned: bool,
}

impl Com {
    fn init() -> Self {
        let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
        // SAFETY: plain call; a failure (thread already in another mode) leaves COM usable and is not balanced.
        Self { owned: unsafe { CoInitializeEx(null(), flags) } >= 0 }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: balances the successful CoInitializeEx on this same thread.
            unsafe { CoUninitialize() }
        }
    }
}

fn nul_terminated(mut wide: Vec<u16>) -> io::Result<Vec<u16>> {
    if wide.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL character"));
    }
    wide.push(0);
    Ok(wide)
}

fn file_path(path: &Path) -> io::Result<Vec<u16>> {
    nul_terminated(extend_if_long(std::path::absolute(path)?.as_os_str().encode_wide().collect()))
}

/// The plain form of `path`, or its 8.3 form when it is too long for the shell and the volume keeps short names.
fn shell_path(path: &Path) -> Vec<u16> {
    let plain = strip_verbatim(path.as_os_str().encode_wide().collect());
    if fits_max_path(&plain) {
        return plain;
    }
    short_path(&plain).filter(|short| fits_max_path(short)).unwrap_or(plain)
}

fn short_path(path: &[u16]) -> Option<Vec<u16>> {
    let long = nul_terminated(extend_if_long(path.to_vec())).ok()?;
    // SAFETY: `long` is NUL-terminated; a null buffer of size 0 asks for the size, NUL included.
    let size = unsafe { GetShortPathNameW(long.as_ptr(), null_mut(), 0) };
    let mut short = vec![0u16; size as usize];
    // SAFETY: `short` has room for `size` units.
    let len = unsafe { GetShortPathNameW(long.as_ptr(), short.as_mut_ptr(), size) };
    if len == 0 || len >= size {
        return None;
    }
    short.truncate(len as usize);
    Some(strip_verbatim(short))
}

/// `MoveFileExW` without the replace flag: atomic, and case-only renames work.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (file_path(from)?, file_path(to)?);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Deletes read-only files too, which `DeleteFileW` refuses.
pub fn remove_file(path: &Path) -> io::Result<()> {
    let error = match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => e,
        done => return done,
    };
    let mut permissions = std::fs::metadata(path)?.permissions();
    if !permissions.readonly() {
        return Err(error);
    }
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions.clone())?;
    std::fs::remove_file(path).inspect_err(|_| {
        permissions.set_readonly(true);
        let _ = std::fs::set_permissions(path, permissions);
    })
}

/// Explorer can take seconds to answer, so it is asked on a thread of its own.
pub fn show_in_explorer(path: &Path) -> Result<()> {
    let wide = shell_path(path);
    let shell_name = nul_terminated(wide.clone())?;
    std::thread::Builder::new().name("show-in-explorer".into()).spawn(move || {
        if !select_in_folder(&shell_name) {
            let mut arg = OsString::from("/select,\"");
            arg.push(OsString::from_wide(&wide));
            arg.push("\"");
            let _ = Command::new(windows_dir().join("explorer.exe")).raw_arg(arg).spawn();
        }
    })?;
    Ok(())
}

/// `shell_name` must be NUL-terminated.
fn select_in_folder(shell_name: &[u16]) -> bool {
    let _com = Com::init();
    let mut item = null_mut();
    // SAFETY: `shell_name` is NUL-terminated; `item` is freed once and only when parsing succeeded.
    unsafe {
        SHParseDisplayName(shell_name.as_ptr(), null_mut(), &mut item, 0, null_mut()) >= 0 && {
            let hr = SHOpenFolderAndSelectItems(item, 0, null(), 0);
            ILFree(item);
            hr >= 0
        }
    }
}

/// Runs in its own process, so the modal picker cannot freeze the viewer.
pub fn open_with_dialog(path: &Path) -> Result<()> {
    // OpenAs_RunDLL takes the rest of the command line as the path, so it must stay unquoted.
    Command::new(windows_dir().join("System32").join("rundll32.exe"))
        .raw_arg("shell32.dll,OpenAs_RunDLL")
        .raw_arg(OsString::from_wide(&shell_path(path)))
        .spawn()?;
    Ok(())
}

pub fn open_default(path: &Path) -> Result<()> {
    match shell_execute(shell_path(path))? {
        SE_ERR_NOASSOC => open_with_dialog(path),
        code => shell_result(code),
    }
}

pub fn open_url(url: &str) -> Result<()> {
    shell_result(shell_execute(OsStr::new(url).encode_wide().collect())?)
}

fn shell_execute(target: Vec<u16>) -> Result<u32> {
    shell_verb(None, target)
}

/// Asks the shell to run `verb` (the default one when `None`) on `target`.
fn shell_verb(verb: Option<&str>, target: Vec<u16>) -> Result<u32> {
    let target = nul_terminated(target)?;
    let verb: Option<Vec<u16>> = verb.map(|v| v.encode_utf16().chain(Some(0)).collect());
    let _com = Com::init();
    // SAFETY: `target` and `verb` are NUL-terminated and outlive the call; every other pointer may be null.
    let code = unsafe {
        ShellExecuteW(null_mut(), verb.as_ref().map_or(null(), |v| v.as_ptr()), target.as_ptr(), null(), null(), SW_SHOWNORMAL)
    };
    Ok(code as usize as u32)
}

/// Opens the Windows "Print Pictures" window (or whatever the file type's print action is).
pub fn print(path: &Path) -> Result<()> {
    match shell_verb(Some("print"), shell_path(path))? {
        code if code > 32 => Ok(()),
        SE_ERR_NOASSOC => Err(GlintError::unsupported("printing this kind of file (Windows has no print action for it)")),
        code => Err(GlintError::other(format!("Windows could not start printing (shell error {code})."))),
    }
}

/// `ShellExecuteW` reports success as any value above 32.
fn shell_result(code: u32) -> Result<()> {
    if code > 32 {
        return Ok(());
    }
    Err(GlintError::other(format!("Windows could not open it (shell error {code}).")))
}

pub fn set_wallpaper(path: &Path) -> Result<()> {
    let wide = shell_path(path);
    if !fits_max_path(&wide) {
        return Err(GlintError::unsupported("this path is too long for a desktop background"));
    }
    let mut wide = nul_terminated(wide)?;
    // SAFETY: `wide` is a NUL-terminated string that outlives the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            wide.as_mut_ptr().cast(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn windows_dir() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}
