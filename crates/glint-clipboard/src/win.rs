//! `CF_HDROP` transfer through the Win32 clipboard.

use crate::build_dropfiles;
use glint_core::{GlintError, Result};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::Shell::DragQueryFileW;

const CF_HDROP: u32 = 15;
const OPEN_ATTEMPTS: u32 = 10;
const RETRY_DELAY: Duration = Duration::from_millis(5);

fn failed(what: &str) -> GlintError {
    GlintError::other(format!("could not {what}: {}", std::io::Error::last_os_error()))
}

/// The open clipboard; closed on drop.
struct OpenGuard;

impl OpenGuard {
    fn new() -> Result<Self> {
        // SAFETY: plain call. SetClipboardData is documented to fail after EmptyClipboard without an owner window;
        // null, off the UI thread or in the background, is still allowed here.
        let owner = unsafe { GetActiveWindow() };
        for attempt in 0..OPEN_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(RETRY_DELAY);
            }
            // SAFETY: `owner` is a window of this thread or null.
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(Self);
            }
        }
        Err(GlintError::other("could not open the clipboard: another app is using it"))
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        // SAFETY: this guard exists only while this thread has the clipboard open.
        unsafe { CloseClipboard() };
    }
}

/// A movable global allocation; freed on drop unless the clipboard took ownership.
struct GlobalMem(HGLOBAL);

impl GlobalMem {
    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        // SAFETY: the block is `bytes.len()` long and stays locked during the copy.
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if handle.is_null() {
                return Err(failed("allocate clipboard memory"));
            }
            let mem = Self(handle);
            let dst = GlobalLock(handle);
            if dst.is_null() {
                return Err(failed("lock clipboard memory"));
            }
            copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
            GlobalUnlock(handle);
            Ok(mem)
        }
    }

    /// Hand the block to the clipboard, which must be open.
    fn publish(self, _open: &OpenGuard, format: u32) -> Result<()> {
        // SAFETY: the handle is valid and unlocked; on success the system owns it, so it must not be freed.
        if unsafe { SetClipboardData(format, self.0) }.is_null() {
            return Err(failed("copy the file"));
        }
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for GlobalMem {
    fn drop(&mut self) {
        // SAFETY: the handle came from GlobalAlloc and is still ours.
        unsafe { GlobalFree(self.0) };
    }
}

pub fn copy_files(paths: &[&Path]) -> Result<()> {
    let mem = GlobalMem::from_bytes(&build_dropfiles(paths))?;
    let open = OpenGuard::new()?;
    // SAFETY: the clipboard is open.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(failed("clear the clipboard"));
    }
    mem.publish(&open, CF_HDROP)
}

pub fn file_paths() -> Vec<PathBuf> {
    let Ok(_open) = OpenGuard::new() else {
        return Vec::new();
    };
    // SAFETY: the handle stays valid while the clipboard is open, and each buffer has room for the
    // reported length plus its NUL.
    unsafe {
        let drop = GetClipboardData(CF_HDROP);
        if drop.is_null() {
            return Vec::new();
        }
        let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
        (0..count)
            .filter_map(|i| {
                let cap = DragQueryFileW(drop, i, null_mut(), 0).checked_add(1)?;
                let mut buf = vec![0u16; cap as usize];
                let len = DragQueryFileW(drop, i, buf.as_mut_ptr(), cap) as usize;
                buf.truncate(len);
                (len > 0).then(|| PathBuf::from(OsString::from_wide(&buf)))
            })
            .collect()
    }
}
