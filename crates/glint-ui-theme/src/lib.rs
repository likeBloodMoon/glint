//! Look and feel: egui visuals for the dark and light themes, the canvas background, system theme detection.

mod canvas;
mod style;
mod system;

pub use canvas::{canvas_color, paint_canvas_background, paint_checkerboard};
pub use style::apply;
pub use system::{is_dark, system_prefers_dark};

use egui::Color32;

/// The colours a theme is built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub window: Color32,
    pub panel: Color32,
    pub canvas: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub border: Color32,
    pub danger: Color32,
    pub checker_a: Color32,
    pub checker_b: Color32,
}

const DARK: Palette = Palette {
    window: Color32::from_rgb(0x1e, 0x1e, 0x21),
    panel: Color32::from_rgb(0x18, 0x18, 0x1b),
    canvas: Color32::from_rgb(0x10, 0x10, 0x12),
    text: Color32::from_rgb(0xe4, 0xe4, 0xe7),
    muted: Color32::from_rgb(0x9a, 0x9a, 0xa2),
    accent: Color32::from_rgb(0xe5, 0xb1, 0x4c),
    accent_text: Color32::from_rgb(0x1c, 0x15, 0x05),
    border: Color32::from_rgb(0x33, 0x33, 0x38),
    danger: Color32::from_rgb(0xf0, 0x71, 0x6b),
    checker_a: Color32::from_rgb(0x2a, 0x2a, 0x2d),
    checker_b: Color32::from_rgb(0x38, 0x38, 0x3c),
};

const LIGHT: Palette = Palette {
    window: Color32::from_rgb(0xfc, 0xfc, 0xfb),
    panel: Color32::from_rgb(0xf5, 0xf5, 0xf3),
    canvas: Color32::from_rgb(0xeb, 0xeb, 0xe8),
    text: Color32::from_rgb(0x22, 0x22, 0x25),
    muted: Color32::from_rgb(0x67, 0x67, 0x6d),
    accent: Color32::from_rgb(0x94, 0x62, 0x06),
    accent_text: Color32::WHITE,
    border: Color32::from_rgb(0xd9, 0xd9, 0xd5),
    danger: Color32::from_rgb(0xbd, 0x2c, 0x2c),
    checker_a: Color32::from_rgb(0xff, 0xff, 0xff),
    checker_b: Color32::from_rgb(0xdd, 0xdd, 0xdd),
};

/// The palette for the dark or light theme.
pub fn palette(dark: bool) -> Palette {
    if dark {
        DARK
    } else {
        LIGHT
    }
}

/// WCAG 2 contrast ratio of two opaque colours, 1.0..=21.0.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn luminance(c: Color32) -> f32 {
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_ratio_matches_wcag_reference_values() {
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.01);
        assert_eq!(contrast_ratio(Color32::RED, Color32::RED), 1.0);
        // #767676 is the well-known lightest grey that passes AA on white.
        let grey = Color32::from_gray(0x76);
        assert!((contrast_ratio(grey, Color32::WHITE) - 4.54).abs() < 0.01);
        assert_eq!(contrast_ratio(grey, Color32::WHITE), contrast_ratio(Color32::WHITE, grey));
    }

    #[test]
    fn palettes_are_readable() {
        for dark in [true, false] {
            let p = palette(dark);
            for bg in [p.window, p.panel, p.canvas] {
                assert!(contrast_ratio(p.text, bg) >= 7.0, "text, dark={dark}");
                assert!(contrast_ratio(p.muted, bg) >= 4.5, "muted, dark={dark}");
                assert!(contrast_ratio(p.accent, bg) >= 4.0, "accent, dark={dark}");
                assert!(contrast_ratio(p.danger, bg) >= 4.5, "danger, dark={dark}");
            }
            assert!(contrast_ratio(p.accent_text, p.accent) >= 4.5, "accent_text, dark={dark}");
            assert_ne!(p.checker_a, p.checker_b);
        }
    }
}
