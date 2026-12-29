use crate::WicImage;
use glint_core::{GlintError, Result};
use std::path::Path;

fn unsupported<T>() -> Result<T> {
    Err(GlintError::unsupported("Windows codecs are only available on Windows"))
}

pub fn decode_file(_: &Path, _: Option<u32>) -> Result<WicImage> {
    unsupported()
}

pub fn decode_bytes(_: &[u8], _: Option<u32>) -> Result<WicImage> {
    unsupported()
}

pub fn probe_file(_: &Path) -> Result<(u32, u32)> {
    unsupported()
}

pub fn extensions() -> Vec<String> {
    Vec::new()
}
