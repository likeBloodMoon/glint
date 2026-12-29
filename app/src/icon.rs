//! The window icon, embedded as raw RGBA so no decoder runs at start-up.
//! Regenerate with `python3 app/assets/make_icon.py`.

use eframe::egui::IconData;

const SIZE: u32 = 64;
static RGBA: &[u8; (SIZE * SIZE * 4) as usize] = include_bytes!("../assets/icon/glint-64.rgba");

pub fn window_icon() -> IconData {
    IconData { rgba: RGBA.to_vec(), width: SIZE, height: SIZE }
}
