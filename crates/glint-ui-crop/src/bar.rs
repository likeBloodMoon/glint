use crate::{Aspect, CropResponse, CropState, PRESETS};
use egui::{
    pos2, vec2, Align, Color32, DragValue, Key, Layout, Modifiers, Painter, Rect, Response, Sense, Stroke, StrokeKind,
    TextStyle, Ui, UiBuilder, WidgetInfo, WidgetType,
};

/// Height of the bottom panel that holds [`bar`].
pub const BAR_HEIGHT: f32 = 44.0;

const CONTROL: f32 = 28.0;
const GAP: f32 = 8.0;
const PAD: f32 = 8.0;
const SWAP_WIDTH: f32 = 32.0;
/// Preset indices in the order they are given up when space runs out.
const DROP_ORDER: [usize; 7] = [3, 4, 5, 1, 6, 2, 0];

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Segment { active: bool },
    Primary,
}

/// One-row control strip for a bottom panel of height [`BAR_HEIGHT`].
pub fn bar(ui: &mut Ui, state: &mut CropState) -> CropResponse {
    let before = state.snapshot();
    let mut out = CropResponse::default();

    let avail = ui.available_size_before_wrap();
    let height = avail.y.clamp(CONTROL, BAR_HEIGHT);
    let (row, _) = ui.allocate_exact_size(vec2(avail.x, height), Sense::hover());
    let row = Rect::from_center_size(row.center(), vec2(row.width(), CONTROL));

    let labels: [String; PRESETS.len()] = std::array::from_fn(|i| preset(state.aspect, PRESETS[i]).0);
    let widths = labels.each_ref().map(|l| text_width(ui, l, TextStyle::Button) + 2.0 * PAD);
    let field_width = |ui: &Ui, prefix: &str, max: u32| {
        text_width(ui, &format!("{prefix} {max}"), ui.style().drag_value_text_style.clone()) + 2.0 * PAD
    };
    let fields = [field_width(ui, "W", state.image[0]), field_width(ui, "H", state.image[1])];
    let button_width = |ui: &Ui, text: &str| text_width(ui, text, TextStyle::Button) + 2.0 * PAD + 4.0;
    let reset = button_width(ui, "Reset");
    let (cancel, apply) = (button_width(ui, "Cancel"), button_width(ui, "Apply"));

    let mut shown = [true; PRESETS.len()];
    let mut spare = row.width()
        - (cancel + GAP + apply)
        - (GAP + reset)
        - (GAP + SWAP_WIDTH)
        - (GAP + fields[0] + GAP + fields[1])
        - (GAP + widths.iter().sum::<f32>());
    let mut drop_unless_fits = |width: f32| {
        let drop = spare < 0.0;
        if drop {
            spare += width;
        }
        !drop
    };
    let show_fields = drop_unless_fits(2.0 * GAP + fields[0] + fields[1]);
    let is_active = |i: usize| preset(state.aspect, PRESETS[i]).1 == state.aspect;
    for i in DROP_ORDER.into_iter().filter(|&i| !is_active(i)) {
        shown[i] = drop_unless_fits(widths[i]);
    }
    let show_reset = drop_unless_fits(GAP + reset);
    let show_swap = drop_unless_fits(GAP + SWAP_WIDTH);
    for i in DROP_ORDER.into_iter().filter(|&i| is_active(i)) {
        shown[i] = drop_unless_fits(GAP + widths[i]);
    }

    let mut x = row.left();
    let mut next = |width: f32, gap: f32| {
        let r = Rect::from_min_size(pos2(x, row.top()), vec2(width, CONTROL));
        x += width + gap;
        r
    };

    let total: f32 = widths.iter().zip(shown).filter(|(_, s)| *s).map(|(w, _)| w).sum();
    if total > 0.0 {
        let group = Rect::from_min_size(row.min, vec2(total, CONTROL));
        ui.painter().rect_filled(group, 5.0, ui.visuals().extreme_bg_color);
        for i in (0..PRESETS.len()).filter(|&i| shown[i]) {
            let aspect = preset(state.aspect, PRESETS[i]).1;
            let look = Look::Segment { active: aspect == state.aspect };
            if button(ui, next(widths[i], 0.0), PRESETS[i].0, &labels[i], look, true).clicked() {
                state.set_aspect(aspect);
            }
        }
        next(0.0, GAP);
    }
    if show_swap {
        let rect = next(SWAP_WIDTH, GAP);
        let swap = button(ui, rect, "Swap orientation", "", Look::Plain, true);
        paint_swap_icon(ui.painter(), rect, ui.style().interact(&swap).fg_stroke.color);
        if swap.on_hover_text("Swap landscape and portrait").clicked() {
            state.swap_orientation();
        }
    }
    if show_fields {
        let [iw, ih] = state.image;
        let [_, _, mut w, mut h] = state.rect;
        if field(ui, next(fields[0], GAP), "W ", &mut w, iw) {
            state.set_width(w);
        }
        if field(ui, next(fields[1], GAP), "H ", &mut h, ih) {
            state.set_height(h);
        }
    }
    if show_reset && button(ui, next(reset, GAP), "Reset", "Reset", Look::Plain, true).clicked() {
        state.reset();
    }

    let right = |offset: f32, width: f32| {
        Rect::from_min_size(pos2(row.right() - offset - width, row.top()), vec2(width, CONTROL))
    };
    out.cancel = button(ui, right(apply + GAP, cancel), "Cancel", "Cancel", Look::Plain, true).clicked();
    let can_apply = !state.is_whole_image();
    out.apply = button(ui, right(0.0, apply), "Apply", "Apply", Look::Primary, can_apply).clicked();

    out.changed = state.snapshot() != before;
    out
}

/// Label and aspect a preset stands for now: a turned ratio such as 2:3 takes the place of 3:2.
fn preset(current: Aspect, (label, aspect): (&str, Aspect)) -> (String, Aspect) {
    match (aspect, current) {
        (Aspect::Ratio(w, h), Aspect::Ratio(cw, ch)) if w != h && (w, h) == (ch, cw) => (format!("{h}:{w}"), current),
        _ => (label.to_owned(), aspect),
    }
}

fn text_width(ui: &Ui, text: &str, style: TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x.ceil()
}

/// A click-only button: never focusable, so Enter and Escape keep their meaning in the crop tool.
fn button(ui: &Ui, rect: Rect, name: &str, text: &str, look: Look, enabled: bool) -> Response {
    let enabled = enabled && ui.is_enabled();
    let sense = if enabled { Sense::CLICK } else { Sense::hover() };
    let response = ui.interact(rect, ui.id().with(("glint-crop-bar", name)), sense);
    let selected = look == Look::Segment { active: true };
    response.widget_info(|| match look {
        Look::Segment { .. } => WidgetInfo::selected(WidgetType::SelectableLabel, enabled, selected, text),
        _ => WidgetInfo::labeled(WidgetType::Button, enabled, name),
    });

    let visuals = ui.style().interact(&response);
    let accent = ui.visuals().selection;
    let (fill, color) = match look {
        Look::Segment { active: false } if !response.hovered() => (Color32::TRANSPARENT, visuals.fg_stroke.color),
        Look::Segment { active: false } | Look::Plain => (visuals.weak_bg_fill, visuals.fg_stroke.color),
        Look::Segment { active: true } | Look::Primary => (accent.bg_fill, accent.stroke.color),
    };
    let fade = |c: Color32| if enabled { c } else { c.gamma_multiply(0.4) };
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, fade(fill));
    if look == Look::Primary && response.hovered() && enabled {
        painter.rect_stroke(rect, 5.0, Stroke::new(1.0_f32, color), StrokeKind::Inside);
    }
    let font = TextStyle::Button.resolve(ui.style());
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, text, font, fade(color));
    response
}

/// A pixel-size field; true when the user changed it.
fn field(ui: &mut Ui, rect: Rect, prefix: &str, value: &mut u32, max: u32) -> bool {
    let layout = Layout::left_to_right(Align::Center);
    let builder = UiBuilder::new().max_rect(rect).id_salt(prefix).layout(layout);
    let mut child = ui.new_child(builder);
    child.spacing_mut().interact_size = rect.size();
    child.spacing_mut().button_padding.x = 2.0;
    let response =
        child.add(DragValue::new(value).prefix(prefix).range(1..=max).max_decimals(0).update_while_editing(false));
    if response.lost_focus() {
        // The key that ended the edit must not also apply or cancel the crop.
        ui.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::Enter);
            i.consume_key(Modifiers::NONE, Key::Escape);
        });
    }
    response.changed()
}

fn paint_swap_icon(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.5_f32, color);
    let c = rect.center();
    for (dy, dir) in [(-3.5, 1.0), (3.5, -1.0)] {
        let tip = c + vec2(7.0 * dir, dy);
        painter.line_segment([c + vec2(-7.0 * dir, dy), tip], stroke);
        painter.line_segment([tip, tip + vec2(-3.5 * dir, -3.0)], stroke);
        painter.line_segment([tip, tip + vec2(-3.5 * dir, 3.0)], stroke);
    }
}
