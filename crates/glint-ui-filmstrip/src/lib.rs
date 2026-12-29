//! Horizontal thumbnail strip. Slots have a fixed width, so layout is O(1) however many files there are.

use egui::epaint::RectShape;
use egui::{pos2, vec2, Color32, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, TextureId, Ui, Vec2};
use std::ops::Range;

/// Extra cells reported in [`FilmstripResponse::visible`] on each side, for preloading.
pub const OVERSCAN: usize = 8;

const SLOT_ASPECT: f32 = 1.25;
const SLOT_INSET: f32 = 4.0;
const PAD_Y: f32 = 6.0;
const MIN_THUMB: f32 = 16.0;
const CORNER_RADIUS: f32 = 4.0;
/// Fraction-per-second rate of the exponential ease towards the target offset.
const EASE_RATE: f32 = 14.0;
const DIMMED: Color32 = Color32::from_gray(205);

/// Thumbnail strip state: scroll position and what it was last centred on.
///
/// Offsets are `f64` because `f32` loses whole pixels after about 90,000 cells.
#[derive(Clone, Debug, Default)]
pub struct Filmstrip {
    offset: f64,
    target: Option<f64>,
    last: Option<Layout>,
}

/// What happened in the strip this frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilmstripResponse {
    /// Index of the cell clicked this frame.
    pub clicked: Option<usize>,
    /// Cells on screen plus [`OVERSCAN`] on each side: the ones that want thumbnails.
    pub visible: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    count: usize,
    current: usize,
    width: f32,
    cell: f32,
}

impl Layout {
    fn target(&self) -> f64 {
        centered_offset(self.current, self.width, self.cell, self.count)
    }
}

impl Filmstrip {
    /// A strip that centres on the current image the first time it is shown.
    pub fn new() -> Self {
        Self::default()
    }

    /// Total strip height for a given thumbnail height.
    pub fn height(thumb_size: f32) -> f32 {
        sane_thumb(thumb_size) + 2.0 * PAD_Y
    }

    /// Draw the strip across the available width. `thumb` is only called for cells on screen.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        count: usize,
        current: usize,
        thumb_size: f32,
        thumb: &mut dyn FnMut(usize) -> Option<(TextureId, Vec2)>,
        label: &dyn Fn(usize) -> String,
    ) -> FilmstripResponse {
        let thumb_h = sane_thumb(thumb_size);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), Self::height(thumb_size)), Sense::click_and_drag());
        if count == 0 {
            *self = Self::default();
            return FilmstripResponse { clicked: None, visible: 0..0 };
        }

        let layout = Layout { count, current: current.min(count - 1), width: rect.width(), cell: thumb_h * SLOT_ASPECT };
        let Layout { width, cell, .. } = layout;
        self.follow(layout);

        if response.dragged_by(PointerButton::Primary) {
            self.scroll_by(-response.drag_delta().x, layout);
        }
        if response.hovered() {
            let wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta));
            self.scroll_by(-(wheel.x + wheel.y), layout);
        }
        // Hold still while pressed so the cell under the pointer is the one that gets clicked.
        if !response.is_pointer_button_down_on() {
            let dt = if ui.style().animation_time > 0.0 { ui.input(|i| i.stable_dt) } else { f32::INFINITY };
            if self.animate(dt) {
                ui.ctx().request_repaint();
            }
        }

        let origin = lead(width, cell, count) - self.offset;
        let cell_at = |p: Pos2| index_at(f64::from(p.x - rect.left()) - origin, cell, count);
        let hovered = response.hover_pos().and_then(cell_at);
        let clicked = if response.clicked() { response.interact_pointer_pos().and_then(cell_at) } else { None };

        let on_screen = visible_range(self.offset, width, cell, count);
        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect);
            let visuals = ui.visuals();
            for i in on_screen.clone() {
                let left = rect.left() + (origin + i as f64 * f64::from(cell)) as f32;
                let slot = Rect::from_min_size(pos2(left, rect.top() + PAD_Y), vec2(cell, thumb_h))
                    .shrink2(vec2(SLOT_INSET, 0.0));
                let is_current = i == layout.current;
                let is_hovered = hovered == Some(i);

                let image = match thumb(i) {
                    Some((texture, size)) => {
                        let image = contain(size, slot);
                        let tint = if is_current || is_hovered { Color32::WHITE } else { DIMMED };
                        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                        painter.add(RectShape::filled(image, CORNER_RADIUS, tint).with_texture(texture, uv));
                        image
                    }
                    None => {
                        painter.rect_filled(slot, CORNER_RADIUS, visuals.widgets.inactive.weak_bg_fill.gamma_multiply(0.6));
                        slot
                    }
                };
                let outline = if is_current {
                    Stroke::new(2.5_f32, visuals.selection.bg_fill)
                } else if is_hovered {
                    Stroke::new(1.0_f32, visuals.weak_text_color())
                } else {
                    continue;
                };
                painter.rect_stroke(image, CORNER_RADIUS, outline, StrokeKind::Outside);
            }
        }

        if let Some(i) = hovered {
            response.on_hover_ui_at_pointer(|ui| {
                // A tooltip near the window edge gets a sliver of width; never wrap a file name into it.
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                ui.label(tooltip_text(&label(i)));
            });
        }
        FilmstripResponse { clicked, visible: overscan(on_screen, OVERSCAN, count) }
    }

    /// React to a new current image (glide), file list (jump) or strip geometry (keep the middle in place).
    fn follow(&mut self, now: Layout) {
        match self.last.replace(now) {
            Some(old) if old.count == now.count => {
                if old.width != now.width || old.cell != now.cell {
                    let middle = (self.offset + f64::from(old.width) * 0.5) / f64::from(old.cell);
                    let offset = middle * f64::from(now.cell) - f64::from(now.width) * 0.5;
                    self.offset = clamp_offset(offset, now.width, now.cell, now.count);
                    self.target = self.target.map(|_| now.target());
                }
                if old.current != now.current {
                    let target = now.target();
                    // Long jumps start one strip-width away, so the cells in between are never requested.
                    let reach = f64::from(now.width);
                    self.offset = self.offset.clamp(target - reach, target + reach);
                    self.offset = clamp_offset(self.offset, now.width, now.cell, now.count);
                    self.target = Some(target);
                }
            }
            _ => {
                self.offset = now.target();
                self.target = None;
            }
        }
    }

    fn scroll_by(&mut self, delta: f32, layout: Layout) {
        if delta != 0.0 && delta.is_finite() {
            self.target = None;
            self.offset = clamp_offset(self.offset + f64::from(delta), layout.width, layout.cell, layout.count);
        }
    }

    /// Ease towards the target; true while there is still some way to go.
    fn animate(&mut self, dt: f32) -> bool {
        let Some(target) = self.target else { return false };
        let step = 1.0 - (-dt.max(0.0) * EASE_RATE).exp();
        self.offset += (target - self.offset) * f64::from(step);
        if (target - self.offset).abs() < 0.5 {
            self.offset = target;
            self.target = None;
        }
        self.target.is_some()
    }
}

fn sane_thumb(thumb_size: f32) -> f32 {
    if thumb_size.is_finite() { thumb_size.max(MIN_THUMB) } else { MIN_THUMB }
}

/// Empty space left of the first cell: centres the row when it is narrower than the strip.
fn lead(width: f32, cell: f32, count: usize) -> f64 {
    ((f64::from(width) - count as f64 * f64::from(cell)) * 0.5).max(0.0)
}

fn clamp_offset(offset: f64, width: f32, cell: f32, count: usize) -> f64 {
    let max = (count as f64 * f64::from(cell) - f64::from(width)).max(0.0);
    offset.clamp(0.0, max)
}

/// Scroll offset that puts cell `index` in the middle, as far as the ends of the strip allow.
pub fn centered_offset(index: usize, width: f32, cell: f32, count: usize) -> f64 {
    let middle = (index as f64 + 0.5) * f64::from(cell);
    clamp_offset((middle - f64::from(width) * 0.5).round(), width, cell, count)
}

/// Cells at least partly on screen at scroll offset `offset`.
pub fn visible_range(offset: f64, width: f32, cell: f32, count: usize) -> Range<usize> {
    if count == 0 || width <= 0.0 || cell <= 0.0 {
        return 0..0;
    }
    let left = offset - lead(width, cell, count);
    let first = (left / f64::from(cell)).floor().max(0.0) as usize;
    let end = ((left + f64::from(width)) / f64::from(cell)).ceil().max(0.0) as usize;
    first.min(count)..end.min(count)
}

fn overscan(range: Range<usize>, extra: usize, count: usize) -> Range<usize> {
    range.start.saturating_sub(extra)..range.end.saturating_add(extra).min(count)
}

/// Cell at `x`, measured from the left edge of cell 0.
fn index_at(x: f64, cell: f32, count: usize) -> Option<usize> {
    let i = (x / f64::from(cell)).floor();
    (i >= 0.0 && i < count as f64).then_some(i as usize)
}

/// Largest rect with the aspect of `size` centred in `slot`; the whole slot when `size` is unusable.
fn contain(size: Vec2, slot: Rect) -> Rect {
    let scale = (slot.width() / size.x).min(slot.height() / size.y);
    if size.x > 0.0 && size.y > 0.0 && scale.is_finite() {
        Rect::from_center_size(slot.center(), (size * scale).max(Vec2::splat(1.0)))
    } else {
        slot
    }
}

/// File name for the tooltip, shortened in the middle when it is absurdly long.
fn tooltip_text(name: &str) -> String {
    const MAX: usize = 80;
    let count = name.chars().count();
    if count <= MAX {
        return name.to_owned();
    }
    let head: String = name.chars().take(MAX / 2).collect();
    let tail: String = name.chars().skip(count - (MAX / 2 - 1)).collect();
    format!("{head}\u{2026}{tail}")
}


#[cfg(test)]
mod tests;
