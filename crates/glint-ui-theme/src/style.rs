use crate::{is_dark, palette, Palette};
use egui::style::{HandleShape, ScrollStyle, Selection, Spacing, WidgetVisuals, Widgets};
use egui::{vec2, Color32, Context, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, Style, TextStyle, Theme, Visuals};
use glint_core::ThemeMode;

const RADIUS: CornerRadius = CornerRadius::same(6);
const WINDOW_RADIUS: CornerRadius = CornerRadius::same(8);

/// Installs Glint's visuals, spacing and text sizes for `mode`. Call whenever the mode changes.
pub fn apply(ctx: &Context, mode: ThemeMode) {
    let dark = is_dark(mode);
    let theme = if dark { Theme::Dark } else { Theme::Light };
    ctx.set_style_of(theme, style(dark));
    ctx.set_theme(theme);
}

fn style(dark: bool) -> Style {
    let font = |size, family| FontId::new(size, family);
    Style {
        text_styles: [
            (TextStyle::Small, font(11.5, FontFamily::Proportional)),
            (TextStyle::Body, font(13.5, FontFamily::Proportional)),
            (TextStyle::Button, font(13.5, FontFamily::Proportional)),
            (TextStyle::Heading, font(16.0, FontFamily::Proportional)),
            (TextStyle::Monospace, font(13.0, FontFamily::Monospace)),
        ]
        .into(),
        spacing: spacing(),
        visuals: visuals(dark),
        ..Style::default()
    }
}

fn spacing() -> Spacing {
    Spacing {
        item_spacing: vec2(8.0, 6.0),
        button_padding: vec2(10.0, 5.0),
        window_margin: Margin::same(14),
        menu_margin: Margin::same(6),
        interact_size: vec2(40.0, 26.0),
        slider_width: 160.0,
        slider_rail_height: 4.0,
        icon_width: 16.0,
        icon_width_inner: 10.0,
        icon_spacing: 6.0,
        scroll: ScrollStyle {
            bar_width: 8.0,
            floating_width: 3.0,
            handle_min_length: 24.0,
            ..ScrollStyle::floating()
        },
        ..Spacing::default()
    }
}

fn visuals(dark: bool) -> Visuals {
    let p = palette(dark);
    let shadow = |y, blur| Shadow {
        offset: [0, y],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 72 } else { 28 }),
    };
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };

    v.widgets = widgets(&p);
    v.selection = Selection {
        bg_fill: mix(p.window, p.accent, if dark { 0.32 } else { 0.24 }),
        stroke: Stroke::new(1.0_f32, if dark { mix(p.accent, Color32::WHITE, 0.55) } else { mix(p.accent, Color32::BLACK, 0.45) }),
    };
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.accent;
    v.error_fg_color = p.danger;

    v.panel_fill = p.panel;
    v.window_fill = p.window;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_corner_radius = WINDOW_RADIUS;
    v.window_shadow = shadow(4, 16);
    v.window_highlight_topmost = false;
    v.menu_corner_radius = WINDOW_RADIUS;
    v.popup_shadow = shadow(2, 10);

    v.extreme_bg_color = if dark { p.canvas } else { Color32::WHITE };
    v.faint_bg_color = mix(p.window, p.text, 0.035);
    v.code_bg_color = mix(p.window, p.text, 0.08);

    v.text_cursor.stroke = Stroke::new(1.5_f32, p.accent);
    v.indent_has_left_vline = false;
    v.slider_trailing_fill = true;
    v.handle_shape = HandleShape::Circle;
    v
}

fn widgets(p: &Palette) -> Widgets {
    let state = |fill: f32, border: Color32, text: f32| {
        let bg = mix(p.window, p.text, fill);
        WidgetVisuals {
            bg_fill: bg,
            weak_bg_fill: bg,
            bg_stroke: Stroke::new(1.0_f32, border),
            fg_stroke: Stroke::new(text, p.text),
            corner_radius: RADIUS,
            // Growing on hover makes dense toolbars shimmer.
            expansion: 0.0,
        }
    };
    Widgets {
        noninteractive: state(0.0, p.border, 1.0),
        inactive: state(0.08, p.border, 1.0),
        hovered: state(0.14, mix(p.border, p.text, 0.25), 1.25),
        active: state(0.2, p.accent, 1.5),
        open: state(0.12, p.border, 1.0),
    }
}

/// Blends opaque `a` towards opaque `b` in gamma space.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let ch = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contrast_ratio;

    #[test]
    fn mix_hits_both_ends() {
        let (a, b) = (Color32::from_rgb(10, 200, 0), Color32::from_rgb(250, 20, 100));
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        assert_eq!(mix(a, b, 0.5), Color32::from_rgb(130, 110, 50));
    }

    #[test]
    fn apply_switches_the_live_style() {
        let ctx = Context::default();
        for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System, ThemeMode::Dark] {
            apply(&ctx, mode);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                let dark = is_dark(mode);
                let style = ctx.style();
                assert_eq!(style.visuals.dark_mode, dark);
                assert_eq!(style.visuals.panel_fill, palette(dark).panel);
                assert_eq!(TextStyle::Heading.resolve(&style).size, 16.0);
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.heading("Glint");
                    let _ = ui.button("Open");
                    ui.add(egui::Slider::new(&mut 0.5, 0.0..=1.0));
                    ui.checkbox(&mut true, "Loop");
                    let _ = ui.selectable_label(true, "Fit");
                });
            });
        }
    }

    #[test]
    fn widget_text_is_readable_in_every_state() {
        for dark in [true, false] {
            let v = visuals(dark);
            let w = &v.widgets;
            for s in [&w.noninteractive, &w.inactive, &w.hovered, &w.active, &w.open] {
                assert!(contrast_ratio(s.fg_stroke.color, s.bg_fill) >= 7.0, "dark={dark}");
            }
            assert!(contrast_ratio(v.selection.stroke.color, v.selection.bg_fill) >= 4.5, "dark={dark}");
            assert!(contrast_ratio(v.text_color(), v.selection.bg_fill) >= 4.5, "dark={dark}");
        }
    }
}
