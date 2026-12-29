//! Pure UTF-16 path helpers for Win32 calls.

const SEP: u16 = b'\\' as u16;
const VERBATIM: [u16; 4] = [SEP, SEP, b'?' as u16, SEP];
const UNC: [u16; 4] = [b'U' as u16, b'N' as u16, b'C' as u16, SEP];
/// Win32 file calls start failing around here (MAX_PATH minus room for an 8.3 name).
const LONG_PATH: usize = 247;
/// `MAX_PATH`, terminating NUL included: the hard limit of most shell calls.
const MAX_PATH: usize = 260;

/// Whether the shell accepts a path of this length (given without its NUL).
pub fn fits_max_path(path: &[u16]) -> bool {
    path.len() < MAX_PATH
}

/// Adds the `\\?\` prefix to an absolute path too long for plain Win32 calls.
pub fn extend_if_long(path: Vec<u16>) -> Vec<u16> {
    let is_device = path.len() >= 4 && path[..2] == [SEP, SEP] && path[3] == SEP && [b'?', b'.'].map(u16::from).contains(&path[2]);
    if path.len() < LONG_PATH || is_device {
        return path;
    }
    match path.strip_prefix(&[SEP, SEP]) {
        Some(share) => [&VERBATIM[..], &UNC, share].concat(),
        None => [&VERBATIM[..], &path].concat(),
    }
}

/// Removes the `\\?\` prefix, which the shell does not accept.
pub fn strip_verbatim(path: Vec<u16>) -> Vec<u16> {
    let Some(rest) = path.strip_prefix(&VERBATIM) else { return path };
    match rest.strip_prefix(&UNC) {
        Some(share) => [&[SEP, SEP][..], share].concat(),
        None => rest.to_vec(),
    }
}
