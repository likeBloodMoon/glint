//! Animated GIF, APNG and WebP: detection, decoding and playback timing.

mod decode;
mod player;
mod sniff;

pub use decode::{decode_animation, is_animated};
pub use player::Player;

use glint_core::ImageData;

/// One fully composited frame at canvas size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub image: ImageData,
    pub delay_ms: u32,
}

/// A decoded animation. `loop_count` is the total number of plays, `None` = forever.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Animation {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Frame>,
    pub loop_count: Option<u32>,
}
