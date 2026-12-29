use crate::geom::{self, Drag, Grab};
use crate::{CropResponse, CropState};
use egui::emath::GuiRounding as _;
use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, FontId, Key, Mesh, Modifiers, Painter, PointerButton, Pos2, Rect, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};

const HIT: f32 = 10.0;
const DIM: Color32 = Color32::from_black_alpha(140);
const DARK: Color32 = Color32::from_black_alpha(170);
const LIGHT: Color32 = Color32::from_gray(245);

/// Interactive overlay drawn over the image. `canvas` is the area the viewer occupies and
/// `image_on_screen` where the whole image lies, both in screen points.
pub fn overlay(ui: &mut Ui, canvas: Rect, image_on_screen: Rect, state: &mut CropState) -> CropResponse {
    let before = state.snapshot();
    let mut out = CropResponse::default();
    // Not focusable, so Tab cannot park the keyboard on it.
    let response = ui.interact(canvas, ui.id().with("glint-crop"), Sense::CLICK | Sense::DRAG);

    if let Some(view) = View::new(image_on_screen, state.image) {
        if response.drag_started_by(PointerButton::Primary) {
            state.drag = ui
                .input(|i| i.pointer.press_origin())
                .and_then(|p| Some((view.hit(p, state.rect)?, p)))
                .map(|(grab, p)| Drag { grab, start: state.rect, from: view.to_image(p) });
        }
        let active = response.dragged_by(PointerButton::Primary) || response.drag_stopped_by(PointerButton::Primary);
        if let (true, Some(drag), Some(p)) = (active, state.drag, response.interact_pointer_pos()) {
            let ratio = state.ratio().or_else(|| {
                let corner = matches!(drag.grab, Grab::Resize(x, y) if x != 0 && y != 0);
                let [_, _, w, h] = drag.start;
                (corner && ui.input(|i| i.modifiers.shift)).then(|| w as f64 / h as f64)
            });
            state.rect = drag.apply(state.image, view.to_image(p), ratio);
        }
        if !response.dragged() {
            state.drag = None;
        }

        let hovered = response.hover_pos().and_then(|p| view.hit(p, state.rect));
        if let Some(icon) = cursor(state.drag.map(|d| d.grab), hovered) {
            ui.ctx().set_cursor_icon(icon);
        }
        out.apply = response.double_clicked()
            && response.interact_pointer_pos().is_some_and(|p| view.to_screen(state.rect).contains(p));
    } else {
        state.drag = None;
    }

    keyboard(ui, state, &mut out);
    if let Some(view) = View::new(image_on_screen, state.image) {
        paint(&ui.painter_at(canvas), canvas, view.to_screen(state.rect), state);
    }
    out.changed = state.snapshot() != before;
    out
}

/// Maps between screen points and image pixels.
struct View {
    screen: Rect,
    scale: Vec2,
}

impl View {
    fn new(screen: Rect, image: [u32; 2]) -> Option<Self> {
        let scale = screen.size() / vec2(image[0] as f32, image[1] as f32);
        (screen.is_finite() && scale.x > 0.0 && scale.y > 0.0).then_some(Self { screen, scale })
    }

    fn to_image(&self, p: Pos2) -> (f64, f64) {
        let d = p - self.screen.min;
        (f64::from(d.x) / f64::from(self.scale.x), f64::from(d.y) / f64::from(self.scale.y))
    }

    fn to_screen(&self, rect: geom::Px) -> Rect {
        let [x, y, w, h] = rect.map(|n| n as f32);
        Rect::from_min_size(self.screen.min + vec2(x, y) * self.scale, vec2(w, h) * self.scale)
    }

    fn hit(&self, p: Pos2, rect: geom::Px) -> Option<Grab> {
        let sel = self.to_screen(rect);
        let side_x = side(p.x, sel.left(), sel.right());
        let side_y = side(p.y, sel.top(), sel.bottom());
        match (side_x, side_y) {
            (Some(0), Some(0)) => Some(Grab::Move),
            (Some(x), Some(y)) => Some(Grab::Resize(x, y)),
            _ => self.screen.contains(p).then_some(Grab::New),
        }
    }
}

/// Which end of `lo..hi` is within reach of `v`: -1, 1, 0 for the middle, `None` when beyond both.
///
/// The reach shrinks towards the inside of small selections so that they can still be moved.
fn side(v: f32, lo: f32, hi: f32) -> Option<i8> {
    let inner = HIT.min((hi - lo) / 4.0);
    if v < lo - HIT || v > hi + HIT {
        None
    } else if v <= lo + inner {
        Some(-1)
    } else if v >= hi - inner {
        Some(1)
    } else {
        Some(0)
    }
}

fn cursor(dragging: Option<Grab>, hovered: Option<Grab>) -> Option<CursorIcon> {
    Some(match dragging.or(hovered)? {
        Grab::Move if dragging.is_some() => CursorIcon::Grabbing,
        Grab::Move => CursorIcon::Grab,
        Grab::New => CursorIcon::Crosshair,
        Grab::Resize(_, 0) => CursorIcon::ResizeHorizontal,
        Grab::Resize(0, _) => CursorIcon::ResizeVertical,
        Grab::Resize(x, y) if x == y => CursorIcon::ResizeNwSe,
        Grab::Resize(..) => CursorIcon::ResizeNeSw,
    })
}

fn keyboard(ui: &Ui, state: &mut CropState, out: &mut CropResponse) {
    // Enter and Escape take the focus from a text field before we run, and still belong to that field.
    let focused = ui.memory(|m| m.focused().is_some());
    let pass = ui.ctx().cumulative_pass_nr();
    let id = ui.id().with("glint-crop-focus");
    let last_focused = ui.data_mut(|d| d.get_temp::<u64>(id));
    if focused {
        ui.data_mut(|d| d.insert_temp(id, pass));
    }
    if focused || last_focused.is_some_and(|n| n + 1 == pass) || ui.input(|i| i.modifiers.alt) {
        return;
    }

    let (dx, dy) = ui.input_mut(|i| {
        out.apply |= i.consume_key(Modifiers::NONE, Key::Enter);
        out.cancel |= i.consume_key(Modifiers::NONE, Key::Escape);
        let step = if i.modifiers.shift { 10 } else { 1 };
        let mut presses = |key| i.count_and_consume_key(Modifiers::NONE, key) as i64 * step;
        (
            presses(Key::ArrowRight) - presses(Key::ArrowLeft),
            presses(Key::ArrowDown) - presses(Key::ArrowUp),
        )
    });
    if state.drag.is_none() {
        state.rect = geom::move_by(state.image, state.rect, dx, dy);
    }
}

fn paint(painter: &Painter, canvas: Rect, sel: Rect, state: &CropState) {
    let sel = sel.round_to_pixels(painter.pixels_per_point());
    let hole = sel.intersect(canvas);
    // One mesh: separate rectangles would feather into visible seams where they meet.
    let mut dim = Mesh::default();
    if !hole.is_positive() {
        dim.add_colored_rect(canvas, DIM);
    } else {
        dim.add_colored_rect(Rect::from_min_max(canvas.min, pos2(canvas.right(), hole.top())), DIM);
        dim.add_colored_rect(Rect::from_min_max(pos2(canvas.left(), hole.bottom()), canvas.max), DIM);
        dim.add_colored_rect(Rect::from_min_max(pos2(canvas.left(), hole.top()), hole.left_bottom()), DIM);
        dim.add_colored_rect(Rect::from_min_max(hole.right_top(), pos2(canvas.right(), hole.bottom())), DIM);
    }
    painter.add(dim);

    if state.drag.is_some() {
        for t in [1.0 / 3.0, 2.0 / 3.0] {
            let x = painter.round_to_pixel_center(egui::lerp(sel.x_range(), t));
            let y = painter.round_to_pixel_center(egui::lerp(sel.y_range(), t));
            for (offset, color) in [(1.0, Color32::from_black_alpha(70)), (0.0, Color32::from_white_alpha(130))] {
                let stroke = Stroke::new(1.0_f32, color);
                painter.vline(x + offset, sel.y_range(), stroke);
                painter.hline(sel.x_range(), y + offset, stroke);
            }
        }
    }

    painter.rect_stroke(sel, 0.0, Stroke::new(1.0_f32, DARK), StrokeKind::Outside);
    painter.rect_stroke(sel, 0.0, Stroke::new(1.0_f32, LIGHT), StrokeKind::Inside);
    paint_handles(painter, sel);
    paint_label(painter, canvas, sel, hole, state.rect);
}

fn paint_handles(painter: &Painter, sel: Rect) {
    const THICK: f32 = 3.0;
    let arm = vec2((sel.width() / 3.0).min(20.0), (sel.height() / 3.0).min(20.0));
    let mut bars = [Rect::NOTHING; 12];
    let corners = [
        (sel.left_top(), 1.0, 1.0),
        (sel.right_top(), -1.0, 1.0),
        (sel.right_bottom(), -1.0, -1.0),
        (sel.left_bottom(), 1.0, -1.0),
    ];
    for (pair, (corner, x, y)) in bars.chunks_exact_mut(2).zip(corners) {
        pair[0] = Rect::from_two_pos(corner, corner + vec2(arm.x * x, THICK * y));
        pair[1] = Rect::from_two_pos(corner, corner + vec2(THICK * x, arm.y * y));
    }
    // Edge bars only where they stay clear of the corner brackets.
    let half = THICK / 2.0;
    if sel.width() >= 80.0 {
        bars[8] = Rect::from_center_size(sel.center_top() + vec2(0.0, half), vec2(24.0, THICK));
        bars[9] = Rect::from_center_size(sel.center_bottom() - vec2(0.0, half), vec2(24.0, THICK));
    }
    if sel.height() >= 80.0 {
        bars[10] = Rect::from_center_size(sel.left_center() + vec2(half, 0.0), vec2(THICK, 24.0));
        bars[11] = Rect::from_center_size(sel.right_center() - vec2(half, 0.0), vec2(THICK, 24.0));
    }
    for (grow, color) in [(1.0, DARK), (0.0, LIGHT)] {
        for bar in bars.iter().filter(|b| b.is_positive()) {
            painter.rect_filled(bar.expand(grow).round_to_pixels(painter.pixels_per_point()), 0.0, color);
        }
    }
}

fn paint_label(painter: &Painter, canvas: Rect, sel: Rect, visible: Rect, [_, _, w, h]: geom::Px) {
    if !visible.is_positive() {
        return;
    }
    let galley = painter.layout_no_wrap(format!("{w} x {h}"), FontId::proportional(12.0), Color32::WHITE);
    let size = galley.size() + vec2(12.0, 6.0);
    let fits = visible.width() >= size.x + 32.0 && visible.height() >= size.y + 32.0;
    let min = if fits {
        visible.min + Vec2::splat(10.0)
    } else {
        let above = sel.top() - size.y - 6.0;
        let y = if above >= canvas.top() { above } else { sel.bottom() + 6.0 };
        let max = (canvas.max - size).max(canvas.min);
        pos2(sel.left(), y).clamp(canvas.min, max)
    };
    let pill = Rect::from_min_size(min, size);
    painter.rect_filled(pill, 4.0, DARK);
    painter.galley(Align2::CENTER_CENTER.align_size_within_rect(galley.size(), pill).min, galley, Color32::WHITE);
}
