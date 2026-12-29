//! The "Adjust colours" side panel.

use egui::{
    vec2, Align, Button, Label, Layout, Response, RichText, Sense, Slider, SliderClamping, Stroke, Ui, WidgetInfo,
    WidgetType,
};
use glint_core::Adjustments;
use std::ops::RangeInclusive;

const BUTTON_HEIGHT: f32 = 26.0;

/// What happened in the panel this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AdjustResponse {
    pub changed: bool,
    pub reset: bool,
    pub auto: bool,
    pub save_copy: bool,
    pub close: bool,
}

/// Draw the panel contents into `ui`, editing `adj` in place.
pub fn show(ui: &mut Ui, adj: &mut Adjustments) -> AdjustResponse {
    let before = *adj;
    let neutral = Adjustments::default();
    let mut out = AdjustResponse::default();

    ui.horizontal(|ui| {
        ui.add(Label::new(RichText::new("Adjust").heading()).selectable(false));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            out.close = close_button(ui).clicked();
        });
    });
    ui.add_space(6.0);

    slider_row(ui, "Exposure", &mut adj.exposure, -2.0..=2.0, neutral.exposure);
    slider_row(ui, "Brightness", &mut adj.brightness, -1.0..=1.0, neutral.brightness);
    slider_row(ui, "Contrast", &mut adj.contrast, -1.0..=1.0, neutral.contrast);
    slider_row(ui, "Saturation", &mut adj.saturation, -1.0..=1.0, neutral.saturation);
    slider_row(ui, "Temperature", &mut adj.temperature, -1.0..=1.0, neutral.temperature);
    slider_row(ui, "Gamma", &mut adj.gamma, 0.2..=3.0, neutral.gamma);

    ui.add_space(4.0);
    ui.columns(3, |cols| {
        let toggles =
            [("Grayscale", &mut adj.grayscale), ("Sepia", &mut adj.sepia), ("Invert", &mut adj.invert)];
        for (ui, (label, on)) in cols.iter_mut().zip(toggles) {
            if wide_button(ui, Button::new(label).selected(*on)).clicked() {
                *on = !*on;
            }
        }
    });

    ui.add_space(8.0);
    ui.columns(2, |cols| {
        if let [left, right] = cols {
            out.auto = wide_button(left, Button::new("Auto")).clicked();
            right.add_enabled_ui(!adj.is_identity(), |ui| {
                out.reset = wide_button(ui, Button::new("Reset")).clicked();
            });
        }
    });
    let accent = ui.visuals().selection;
    let save = Button::new(RichText::new("Save a copy…").color(accent.stroke.color)).fill(accent.bg_fill);
    out.save_copy = wide_button(ui, save).clicked();

    if out.reset {
        *adj = neutral;
    }
    out.changed = *adj != before;
    out
}

/// Value text shown beside a slider: two decimals with a sign, and a plain `0.00` for zero.
pub fn format_value(v: f32) -> String {
    if v.abs() < 0.005 {
        "0.00".to_owned()
    } else {
        format!("{v:+.2}")
    }
}

fn slider_row(ui: &mut Ui, label: &str, value: &mut f32, range: RangeInclusive<f32>, neutral: f32) {
    if !value.is_finite() {
        *value = neutral;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let label_id = ui
            .horizontal(|ui| {
                let name = ui
                    .add(Label::new(label).selectable(false).sense(Sense::click()))
                    .on_hover_text("Double-click to reset");
                if name.double_clicked() {
                    *value = neutral;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(format_value(*value)).weak().monospace()).selectable(false));
                });
                name.id
            })
            .inner;
        ui.spacing_mut().slider_width = ui.available_width();
        // `Edits` leaves values set by the app (e.g. Auto) untouched until the user drags.
        ui.add(
            Slider::new(value, range)
                .step_by(0.01)
                .max_decimals(2)
                .clamping(SliderClamping::Edits)
                .show_value(false),
        )
        .labelled_by(label_id);
    });
}

fn wide_button(ui: &mut Ui, button: Button<'_>) -> Response {
    ui.spacing_mut().button_padding.x = 2.0;
    ui.add(button.min_size(vec2(ui.available_width(), BUTTON_HEIGHT)))
}

fn close_button(ui: &mut Ui) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Close"));
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
        }
        let cross = rect.shrink(6.0);
        let stroke = Stroke::new(1.5_f32, visuals.fg_stroke.color);
        ui.painter().line_segment([cross.left_top(), cross.right_bottom()], stroke);
        ui.painter().line_segment([cross.right_top(), cross.left_bottom()], stroke);
    }
    response.on_hover_text("Close")
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, CentralPanel, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

    struct Harness {
        ctx: Context,
        time: f64,
        texts: Vec<(String, Rect)>,
    }

    impl Harness {
        fn new(adj: &mut Adjustments) -> Self {
            let mut h = Self { ctx: Context::default(), time: 0.0, texts: Vec::new() };
            h.frame(adj, Vec::new());
            h.frame(adj, Vec::new());
            h
        }

        fn frame(&mut self, adj: &mut Adjustments, events: Vec<Event>) -> AdjustResponse {
            self.time += 0.02;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(260.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut out = AdjustResponse::default();
            let full = self.ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| out = show(ui, adj));
            });
            self.texts = full
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            out
        }

        fn find(&self, text: &str) -> Rect {
            self.texts.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("no text {text:?}")).1
        }

        fn click(&mut self, adj: &mut Adjustments, pos: Pos2) -> AdjustResponse {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(adj, vec![Event::PointerMoved(pos)]);
            let press = self.frame(adj, vec![button(true)]);
            let release = self.frame(adj, vec![button(false)]);
            AdjustResponse { changed: press.changed || release.changed, ..release }
        }

        fn click_text(&mut self, adj: &mut Adjustments, text: &str) -> AdjustResponse {
            self.click(adj, self.find(text).center())
        }
    }

    #[test]
    fn formats_signed_values() {
        assert_eq!(format_value(0.0), "0.00");
        assert_eq!(format_value(-0.0), "0.00");
        assert_eq!(format_value(-0.004), "0.00");
        assert_eq!(format_value(0.5), "+0.50");
        assert_eq!(format_value(-1.25), "-1.25");
        assert_eq!(format_value(1.0), "+1.00");
    }

    #[test]
    fn idle_panel_reports_nothing_and_keeps_values() {
        let mut adj = Adjustments { exposure: 0.12345, gamma: 5.0, sepia: true, ..Default::default() };
        let before = adj;
        for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
            let ctx = Context::default();
            ctx.set_visuals(visuals);
            let _ = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    assert_eq!(show(ui, &mut adj), AdjustResponse::default());
                });
            });
        }
        assert_eq!(adj, before);
    }

    #[test]
    fn non_finite_values_become_neutral() {
        let mut adj = Adjustments { gamma: f32::NAN, contrast: f32::INFINITY, ..Default::default() };
        Harness::new(&mut adj);
        assert!(adj.is_identity());
    }

    #[test]
    fn fits_the_panel_width() {
        let h = Harness::new(&mut Adjustments::default());
        assert!(h.texts.iter().all(|(_, r)| r.left() >= 0.0 && r.right() <= 260.0));
        let (g, s, i) = (h.find("Grayscale"), h.find("Sepia"), h.find("Invert"));
        assert!(g.right() < s.left() && s.right() < i.left());
        assert!((g.center().y - i.center().y).abs() < 2.0);
    }

    #[test]
    fn reset_restores_identity_and_is_disabled_there() {
        let mut adj = Adjustments { contrast: 0.4, invert: true, ..Default::default() };
        let mut h = Harness::new(&mut adj);
        let r = h.click_text(&mut adj, "Reset");
        assert!(r.reset && r.changed && adj.is_identity());
        assert_eq!(h.click_text(&mut adj, "Reset"), AdjustResponse::default());
    }

    #[test]
    fn buttons_only_report_clicks() {
        let mut adj = Adjustments::default();
        let mut h = Harness::new(&mut adj);
        assert_eq!(h.click_text(&mut adj, "Auto"), AdjustResponse { auto: true, ..Default::default() });
        assert_eq!(h.click_text(&mut adj, "Save a copy…"), AdjustResponse { save_copy: true, ..Default::default() });
        let close = pos2(260.0 - 18.0, h.find("Adjust").center().y);
        assert_eq!(h.click(&mut adj, close), AdjustResponse { close: true, ..Default::default() });
        assert!(adj.is_identity());
    }

    #[test]
    fn toggles_flip() {
        let mut adj = Adjustments::default();
        let mut h = Harness::new(&mut adj);
        assert!(h.click_text(&mut adj, "Sepia").changed && adj.sepia);
        assert!(h.click_text(&mut adj, "Sepia").changed && adj.is_identity());
    }

    #[test]
    fn slider_drag_then_label_double_click() {
        let mut adj = Adjustments { contrast: 0.3, ..Default::default() };
        let mut h = Harness::new(&mut adj);
        let label = h.find("Exposure");
        let rail_y = label.bottom() + 9.0;
        assert!(h.click(&mut adj, pos2(250.0, rail_y)).changed);
        assert_eq!(adj.exposure, 2.0);
        h.click(&mut adj, pos2(130.0, rail_y));
        assert_eq!(adj.exposure, 0.0);
        h.click(&mut adj, pos2(20.0, rail_y));
        assert!(adj.exposure < -1.5);

        h.time += 1.0;
        h.click(&mut adj, label.center());
        assert!(adj.exposure < -1.5);
        assert!(h.click(&mut adj, label.center()).changed);
        assert_eq!(adj, Adjustments { contrast: 0.3, ..Default::default() });
    }
}
