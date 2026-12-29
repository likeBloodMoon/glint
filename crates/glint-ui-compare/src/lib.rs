//! Side-by-side comparison: two to four pictures under one shared camera, for picking the sharper shot.
//!
//! Like the canvas, `View` works in physical pixels, so 100% is one image pixel per device pixel.

mod caption;
mod geom;
mod paint;

use egui::{Color32, CursorIcon, Event, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use geom::{Sizes, MAX_PANES};
use glint_core::{Command, View, ZoomMode};
use glint_ui_canvas::CanvasImage;
use std::time::Duration;

const LOADING_GRACE_S: f64 = 0.15;
const ZOOM_TAU_S: f32 = 0.04;

/// One picture of the comparison.
#[derive(Clone, Copy, Debug)]
pub struct Pane<'a> {
    /// `None` while the picture is still loading.
    pub image: Option<&'a CanvasImage>,
    /// File name.
    pub caption: &'a str,
    /// Right-aligned extra text, may be empty.
    pub detail: &'a str,
    /// 0 to 5 stars.
    pub rating: u8,
    pub loading: bool,
}

/// Everything the comparison needs for one frame.
#[derive(Clone, Copy, Debug)]
pub struct CompareParams<'a> {
    /// Two panes sit side by side, three or four in a 2x2 grid; any beyond four are ignored.
    pub panes: &'a [Pane<'a>],
    /// The pane keyboard navigation applies to.
    pub active: usize,
    /// `None` draws a checkerboard behind each picture.
    pub background: Option<Color32>,
    pub dark: bool,
    pub pixel_grid: bool,
    pub smooth_zoom: bool,
}

/// What happened this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareResponse {
    /// A pane was clicked: make it the active one.
    pub activate: Option<usize>,
    pub hovered_pane: Option<usize>,
    pub commands: Vec<Command>,
}

#[derive(Clone, Copy)]
struct ZoomAnim {
    target: f32,
    pane: usize,
    anchor: [f32; 2],
}

#[derive(Default)]
struct PaneState {
    checker: paint::CheckerCache,
    caption: caption::Caption,
    loading_since: Option<f64>,
}

/// The comparison widget; keep one alive while comparing, it owns the animation state.
#[derive(Default)]
pub struct Compare {
    viewport: [f32; 2],
    reference: Option<[f32; 2]>,
    sizes: Sizes,
    last_view: Option<View>,
    anim: Option<ZoomAnim>,
    last_click: Option<usize>,
    panes: [PaneState; MAX_PANES],
}

struct Wheel {
    zoom: f32,
    pan: Vec2,
}

impl Compare {
    pub fn new() -> Self {
        Self::default()
    }

    /// Size of one pane's picture area last frame in physical pixels: the `vp` to pass to `View` methods.
    pub fn pane_viewport(&self) -> [f32; 2] {
        self.viewport
    }

    /// Image size `View::center` refers to: the `img` to pass to `View` methods. The first pane's picture, or
    /// while that is loading its predecessor's size (or another pane's). `None` before any picture was shown.
    pub fn reference_size(&self) -> Option<[f32; 2]> {
        self.reference
    }

    /// Draw the panes into the available space and apply pointer input to the shared `view`.
    pub fn show(&mut self, ui: &mut Ui, view: &mut View, params: &CompareParams<'_>) -> CompareResponse {
        let (area, _) = ui.allocate_exact_size(ui.available_size().max(Vec2::ZERO), Sense::hover());
        let ppp = ui.ctx().pixels_per_point();
        let panes = &params.panes[..params.panes.len().min(MAX_PANES)];
        let rects = geom::pane_rects(area, panes.len(), ppp);
        let caption_h = geom::caption_height(rects[0].height(), ppp);
        let vp = [(rects[0].width() * ppp).round(), ((rects[0].height() - caption_h) * ppp).round()];
        self.viewport = vp;

        let mut sizes = Sizes::default();
        for (size, pane) in sizes.iter_mut().zip(panes) {
            *size = usable(pane).map(|i| [i.size[0] as f32, i.size[1] as f32]);
        }
        self.sync(view, sizes, vp);

        let mut out = CompareResponse::default();
        for (i, rect) in rects.iter().enumerate().take(panes.len()) {
            self.interact(ui, view, i, *rect, &mut out);
        }
        self.step_zoom(ui, view, params.smooth_zoom);
        self.last_view = Some(*view);

        if ui.is_rect_visible(area) {
            let fill = params.background.unwrap_or(ui.visuals().panel_fill);
            ui.painter_at(area).rect_filled(area, 0.0, fill);
            for (i, pane) in panes.iter().enumerate() {
                self.paint_pane(ui, view, i, pane, rects[i], caption_h, params);
            }
            paint_dividers(ui, area, &rects, panes.len());
            if panes.len() > 1 && params.active < panes.len() {
                let stroke = Stroke::new(2.0_f32, ui.visuals().selection.bg_fill);
                ui.painter_at(area).rect_stroke(rects[params.active], 0.0, stroke, StrokeKind::Inside);
            }
        }
        out
    }

    /// Bring the camera in line with the pictures and pane size of this frame.
    fn sync(&mut self, view: &mut View, sizes: Sizes, vp: [f32; 2]) {
        let untouched = self.last_view == Some(*view);
        if !untouched || sizes != self.sizes {
            self.anim = None;
        }
        self.sizes = sizes;
        let reference = sizes[0].or(self.reference).or_else(|| sizes.iter().flatten().next().copied());
        if let (Some(old), Some(new)) = (self.reference, reference) {
            if untouched && old != new {
                geom::rebase(view, old, new);
            }
        }
        self.reference = reference;
        if let Some(reference) = reference {
            geom::refit(view, reference, &sizes, vp);
        }
    }

    fn interact(
        &mut self,
        ui: &Ui,
        view: &mut View,
        index: usize,
        rect: Rect,
        out: &mut CompareResponse,
    ) {
        let response = ui.interact(rect, ui.id().with(("glint_compare", index)), Sense::click_and_drag());
        let ppp = ui.ctx().pixels_per_point();
        let vp = self.viewport;
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|_| response.contains_pointer());

        if pointer.is_some() {
            out.hovered_pane = Some(index);
            let (back, forward) = ui.input(|i| {
                (i.pointer.button_pressed(PointerButton::Extra1), i.pointer.button_pressed(PointerButton::Extra2))
            });
            if back {
                out.commands.push(Command::Prev);
            }
            if forward {
                out.commands.push(Command::Next);
            }
        }
        // egui counts double-clicks by time only, so two quick clicks on different panes must not count.
        let mut double_clicked = false;
        if response.clicked() {
            out.activate = Some(index);
            double_clicked = response.double_clicked() && self.last_click == Some(index);
            self.last_click = Some(index);
        }
        if response.middle_clicked() {
            out.commands.push(Command::ZoomFit);
        }

        let Some(reference) = self.reference else { return };
        let img = self.sizes[index].unwrap_or(reference);
        if let Some(pos) = pointer {
            let wheel = read_wheel(ui, rect.height());
            if wheel.pan != Vec2::ZERO {
                geom::pan(view, [wheel.pan.x * ppp, wheel.pan.y * ppp], img, reference, &self.sizes, vp);
            }
            let anchor = geom::to_pane(pos, rect, ppp);
            if wheel.zoom != 1.0 {
                let base = self.anim.map_or(view.zoom, |a| a.target);
                let target = (base * wheel.zoom).clamp(glint_core::MIN_ZOOM, glint_core::MAX_ZOOM);
                self.anim = (target != view.zoom).then_some(ZoomAnim { target, pane: index, anchor });
            }
            let pinch = read_pinch(ui);
            if pinch != 1.0 {
                self.anim = None;
                geom::zoom_about(view, view.zoom * pinch, anchor, img, reference, &self.sizes, vp);
            }
        }

        let dragging = response.dragged_by(PointerButton::Primary);
        let delta = response.drag_delta();
        if dragging && delta != Vec2::ZERO {
            self.anim = None;
            geom::pan(view, [delta.x * ppp, delta.y * ppp], img, reference, &self.sizes, vp);
        }

        if let Some(pos) = response.interact_pointer_pos().filter(|_| double_clicked && self.sizes[index].is_some()) {
            self.anim = None;
            if view.mode == ZoomMode::Fit {
                geom::zoom_about(view, 1.0, geom::to_pane(pos, rect, ppp), img, reference, &self.sizes, vp);
                view.mode = ZoomMode::Actual;
            } else {
                view.mode = ZoomMode::Fit;
                geom::refit(view, reference, &self.sizes, vp);
            }
        }

        if geom::can_pan(view, &self.sizes, vp) {
            if dragging {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            } else if pointer.is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
        }
    }

    fn step_zoom(&mut self, ui: &Ui, view: &mut View, smooth: bool) {
        let (Some(anim), Some(reference)) = (self.anim, self.reference) else { return };
        let img = self.sizes[anim.pane].unwrap_or(reference);
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let zoom = if smooth { geom::ease_zoom(view.zoom, anim.target, dt, ZOOM_TAU_S) } else { anim.target };
        geom::zoom_about(view, zoom, anim.anchor, img, reference, &self.sizes, self.viewport);
        if zoom == anim.target {
            self.anim = None;
        } else {
            ui.ctx().request_repaint();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pane(
        &mut self,
        ui: &Ui,
        view: &View,
        index: usize,
        pane: &Pane<'_>,
        rect: Rect,
        caption_h: f32,
        params: &CompareParams<'_>,
    ) {
        if !rect.is_positive() {
            return;
        }
        let painter = ui.painter_at(rect);
        let state = &mut self.panes[index];
        let waited = wait_time(ui, &mut state.loading_since, pane.loading);
        let split = rect.bottom() - caption_h;
        let picture_area = rect.with_max_y(split);

        // The picture may continue under the translucent caption; the camera only frames the area above it.
        if let (Some(image), Some(img), Some(reference)) = (usable(pane), self.sizes[index], self.reference) {
            let local = geom::pane_view(view, reference, img, self.viewport);
            let r = geom::image_rect(&local, img, self.viewport, rect, painter.pixels_per_point());
            if params.background.is_none() {
                state.checker.paint(&painter, rect, r, params.dark);
            }
            paint::textured(&painter, image.texture, r, rect);
            if params.pixel_grid && view.zoom >= geom::GRID_MIN_ZOOM {
                paint::pixel_grid(&painter, rect, r, image.size);
            }
            if let Some(waited) = waited {
                paint::loading_bar(&painter, rect, waited, ui.visuals().selection.bg_fill);
                ui.ctx().request_repaint();
            }
        } else if !pane.loading || waited.is_some() {
            paint::placeholder(ui, &painter, picture_area, pane.loading);
        }

        if caption_h > 0.0 {
            state.caption.paint(&painter, rect.with_min_y(split), pane.caption, pane.detail, pane.rating);
        }
    }
}

fn usable<'a>(pane: &Pane<'a>) -> Option<&'a CanvasImage> {
    pane.image.filter(|i| i.size[0] > 0 && i.size[1] > 0)
}

/// Seconds the loading indicator has been due, `None` during the grace period or when nothing loads.
fn wait_time(ui: &Ui, since: &mut Option<f64>, loading: bool) -> Option<f64> {
    if !loading {
        *since = None;
        return None;
    }
    let now = ui.input(|i| i.time);
    let elapsed = now - *since.get_or_insert(now);
    if elapsed < LOADING_GRACE_S {
        ui.ctx().request_repaint_after(Duration::from_secs_f64((LOADING_GRACE_S - elapsed).max(0.001)));
        None
    } else {
        Some(elapsed - LOADING_GRACE_S)
    }
}

fn paint_dividers(ui: &Ui, area: Rect, rects: &[Rect; MAX_PANES], count: usize) {
    let painter = ui.painter_at(area);
    let color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let line = |min: Pos2, max: Pos2| painter.rect_filled(Rect::from_min_max(min, max), 0.0, color);
    if count > 1 {
        line(Pos2::new(rects[0].right(), area.top()), Pos2::new(rects[1].left(), area.bottom()));
    }
    if count > 2 {
        line(Pos2::new(area.left(), rects[0].bottom()), Pos2::new(area.right(), rects[2].top()));
    }
}

/// Raw wheel events rather than egui's smoothed scroll, which would add latency on top of the easing here.
fn read_wheel(ui: &Ui, page: f32) -> Wheel {
    let line = ui.ctx().options(|o| o.line_scroll_speed);
    ui.input(|i| {
        let mut wheel = Wheel { zoom: 1.0, pan: Vec2::ZERO };
        for event in &i.events {
            let Event::MouseWheel { unit, delta, modifiers } = event else { continue };
            let delta = *delta
                * match unit {
                    MouseWheelUnit::Point => 1.0,
                    MouseWheelUnit::Line => line,
                    MouseWheelUnit::Page => page,
                };
            if !delta.is_finite() {
                continue;
            }
            if modifiers.shift {
                wheel.pan.x += delta.x + delta.y;
            } else {
                wheel.pan.x += delta.x;
                wheel.zoom *= geom::wheel_factor(delta.y);
            }
        }
        wheel
    })
}

/// Pinch factor. `InputState::zoom_delta` also contains Ctrl+wheel, which `read_wheel` already handles.
fn read_pinch(ui: &Ui) -> f32 {
    let factor = ui.input(|i| {
        i.multi_touch().map_or_else(
            || i.events.iter().map(|e| if let Event::Zoom(f) = e { *f } else { 1.0 }).product(),
            |touch| touch.zoom_delta,
        )
    });
    if factor.is_finite() && factor > 0.0 {
        factor
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests;
