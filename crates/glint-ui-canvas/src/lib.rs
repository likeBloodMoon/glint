//! The image canvas: draws the image with pan/zoom and handles all pointer interaction on it.
//!
//! `View` works in physical pixels here, so 100% means one image pixel per device pixel on any display scale.

mod geom;
mod paint;

use egui::{Color32, CursorIcon, Event, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, TextureId, Ui, Vec2};
use geom::Edge;
use glint_core::{Command, View, ZoomMode};
use std::time::Duration;

const LOADING_GRACE_S: f64 = 0.15;
/// The eased zoom covers 95% of the distance in three time constants, i.e. 120 ms.
const ZOOM_TAU_S: f32 = 0.04;

/// A texture ready to draw. `size` is the full-resolution image size; the texture itself may be smaller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasImage {
    pub texture: TextureId,
    pub size: [u32; 2],
}

/// Everything the canvas needs for one frame.
#[derive(Clone, Copy)]
pub struct CanvasParams<'a> {
    pub image: Option<&'a CanvasImage>,
    /// Previous image and the incoming image's alpha (0..1) during a crossfade.
    pub fade_from: Option<(&'a CanvasImage, f32)>,
    /// `None` draws a checkerboard behind the image.
    pub background: Option<Color32>,
    pub dark: bool,
    pub pixel_grid: bool,
    pub smooth_zoom: bool,
    pub loading: bool,
    /// Centred text shown when there is no image.
    pub message: Option<&'a str>,
}

/// What happened on the canvas this frame.
#[derive(Clone, Debug)]
pub struct CanvasResponse {
    pub commands: Vec<Command>,
    pub hovered_pixel: Option<(u32, u32)>,
    /// Canvas area in egui points.
    pub rect: Rect,
    pub view_changed: bool,
}

impl Default for CanvasResponse {
    fn default() -> Self {
        Self { commands: Vec::new(), hovered_pixel: None, rect: Rect::ZERO, view_changed: false }
    }
}

#[derive(Clone, Copy)]
struct ZoomAnim {
    target: f32,
    anchor: [f32; 2],
}

/// The canvas widget; keep one alive between frames, it owns the animation state.
#[derive(Default)]
pub struct Canvas {
    viewport: [f32; 2],
    anim: Option<ZoomAnim>,
    last_view: Option<View>,
    last_size: Option<[u32; 2]>,
    loading_since: Option<f64>,
    menu_open: bool,
    ignore_click: bool,
    checker: paint::CheckerCache,
}

#[derive(Default)]
struct Wheel {
    zoom: f32,
    pan: Vec2,
}

impl Canvas {
    pub fn new() -> Self {
        Self::default()
    }

    /// Canvas size last frame in physical pixels: the `vp` to pass to `View` methods.
    pub fn viewport(&self) -> [f32; 2] {
        self.viewport
    }

    /// Draw the canvas over all available space and apply pointer input to `view`.
    pub fn show(&mut self, ui: &mut Ui, view: &mut View, params: &CanvasParams<'_>) -> CanvasResponse {
        let (rect, response) = ui.allocate_exact_size(ui.available_size().max(Vec2::ZERO), Sense::click_and_drag());
        let ppp = ui.ctx().pixels_per_point();
        let vp = [rect.width() * ppp, rect.height() * ppp];
        self.viewport = vp;

        let mut out = CanvasResponse { rect, ..Default::default() };
        let before = *view;
        let image = params.image.filter(|i| i.size[0] > 0 && i.size[1] > 0);
        let size = image.map(|i| i.size);
        if size != self.last_size || self.last_view != Some(before) {
            self.anim = None;
        }
        self.last_size = size;

        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|_| response.contains_pointer());
        if ui.input(|i| i.pointer.primary_pressed()) {
            // The click that dismisses the context menu must not also navigate.
            self.ignore_click = self.menu_open;
        }

        if let Some(size) = size {
            let img = [size[0] as f32, size[1] as f32];
            view.refit(img, vp);
            self.zoom_and_pan(ui, &response, pointer, view, img, vp, params.smooth_zoom);
        }
        let img = size.map(|s| [s[0] as f32, s[1] as f32]);
        let can_pan = img.is_some_and(|img| view.can_pan(img, vp));

        // Keep edge clicks alive while the next image is still loading.
        let edges_active = !can_pan && (image.is_some() || params.loading);
        let edge_at = |p: Pos2| if edges_active { geom::edge_zone(p.x - rect.left(), rect.width()) } else { None };
        if response.clicked() && !self.ignore_click {
            if let Some(pos) = response.interact_pointer_pos() {
                match (edge_at(pos), img) {
                    (Some(Edge::Left), _) => out.commands.push(Command::Prev),
                    (Some(Edge::Right), _) => out.commands.push(Command::Next),
                    (None, Some(img)) if response.double_clicked() => {
                        self.anim = None;
                        toggle_actual(view, to_viewport(pos, rect, ppp), img, vp);
                    }
                    _ => {}
                }
            }
        }
        if response.middle_clicked() && image.is_some() {
            out.commands.push(Command::ZoomFit);
        }
        if pointer.is_some() {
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
        response.context_menu(|ui| context_menu(ui, image.is_some(), &mut out.commands));
        self.menu_open = response.context_menu_opened();

        let hover_edge = pointer.filter(|_| !self.menu_open).and_then(edge_at);
        if hover_edge.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        } else if can_pan && response.dragged_by(PointerButton::Primary) {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if can_pan && pointer.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }

        let image_rect = img.map(|img| geom::image_rect_points(view, img, vp, rect, ppp));
        if let (Some(p), Some(r), Some(size)) = (pointer, image_rect, size) {
            out.hovered_pixel = geom::pixel_at(p, r, size);
        }
        out.view_changed = *view != before;
        self.last_view = Some(*view);

        if ui.is_rect_visible(rect) {
            self.paint(ui, rect, view.zoom, image.zip(image_rect), params, hover_edge);
        }
        self.paint_loading(ui, rect, params.loading);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn zoom_and_pan(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        pointer: Option<Pos2>,
        view: &mut View,
        img: [f32; 2],
        vp: [f32; 2],
        smooth: bool,
    ) {
        let ppp = ui.ctx().pixels_per_point();
        if let Some(pos) = pointer.filter(|_| !self.menu_open) {
            let wheel = read_wheel(ui, response.rect.height());
            if wheel.pan != Vec2::ZERO {
                view.pan_screen([wheel.pan.x * ppp, wheel.pan.y * ppp], img, vp);
            }
            let anchor = to_viewport(pos, response.rect, ppp);
            if wheel.zoom != 1.0 {
                let base = self.anim.map_or(view.zoom, |a| a.target);
                let target = (base * wheel.zoom).clamp(glint_core::MIN_ZOOM, glint_core::MAX_ZOOM);
                self.anim = (target != view.zoom).then_some(ZoomAnim { target, anchor });
            }
            let pinch = read_pinch(ui);
            if pinch != 1.0 {
                self.anim = None;
                view.zoom_about(pinch, anchor, img, vp);
            }
        }

        if response.dragged_by(PointerButton::Primary) {
            let d = response.drag_delta();
            if d != Vec2::ZERO {
                self.anim = None;
                view.pan_screen([d.x * ppp, d.y * ppp], img, vp);
            }
        }

        if let Some(anim) = self.anim {
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            let zoom = if smooth { geom::ease_zoom(view.zoom, anim.target, dt, ZOOM_TAU_S) } else { anim.target };
            view.set_zoom_about(zoom, anim.anchor, img, vp);
            if zoom == anim.target {
                self.anim = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
    }

    fn paint(
        &mut self,
        ui: &Ui,
        rect: Rect,
        zoom: f32,
        image: Option<(&CanvasImage, Rect)>,
        params: &CanvasParams<'_>,
        hover_edge: Option<Edge>,
    ) {
        let painter = ui.painter_at(rect);
        let ppp = painter.pixels_per_point();
        painter.rect_filled(rect, 0.0, params.background.unwrap_or(ui.visuals().panel_fill));

        if params.background.is_none() {
            if let Some((_, r)) = image {
                self.checker.paint(&painter, rect, r, params.dark);
            }
        }

        let fade = params.fade_from.filter(|(old, _)| old.size[0] > 0 && old.size[1] > 0);
        let alpha = fade.map_or(1.0, |(_, a)| if a.is_finite() { a.clamp(0.0, 1.0) } else { 1.0 });
        if let Some((old, _)) = fade.filter(|_| alpha < 1.0) {
            let old_img = [old.size[0] as f32, old.size[1] as f32];
            let old_view = View::new(ZoomMode::Fit, old_img, self.viewport);
            let old_rect = geom::image_rect_points(&old_view, old_img, self.viewport, rect, ppp);
            // Opaque where the new image covers it, fading out where it does not.
            let covered = image.map_or(Rect::NOTHING, |(_, r)| r.intersect(rect));
            if covered.is_positive() {
                paint::textured(&painter, old.texture, old_rect, covered, 1.0);
                for strip in geom::outside(rect, covered) {
                    paint::textured(&painter, old.texture, old_rect, strip, 1.0 - alpha);
                }
            } else {
                paint::textured(&painter, old.texture, old_rect, rect, 1.0 - alpha);
            }
        }

        if let Some((image, r)) = image {
            paint::textured(&painter, image.texture, r, rect, alpha);
            if params.pixel_grid && zoom >= geom::GRID_MIN_ZOOM {
                paint::pixel_grid(&painter, rect, r, image.size);
            }
        } else if let Some(text) = params.message {
            paint::message(&painter, rect, text, ui.visuals().weak_text_color());
        }

        if let Some(edge) = hover_edge {
            paint::chevron(&painter, rect, edge, ui.visuals());
        }
    }

    fn paint_loading(&mut self, ui: &Ui, rect: Rect, loading: bool) {
        if !loading {
            self.loading_since = None;
            return;
        }
        let now = ui.input(|i| i.time);
        let elapsed = now - *self.loading_since.get_or_insert(now);
        if elapsed < LOADING_GRACE_S {
            ui.ctx().request_repaint_after(Duration::from_secs_f64((LOADING_GRACE_S - elapsed).max(0.001)));
        } else {
            paint::loading_bar(&ui.painter_at(rect), rect, elapsed - LOADING_GRACE_S, ui.visuals().selection.bg_fill);
            ui.ctx().request_repaint();
        }
    }
}

fn to_viewport(p: Pos2, rect: Rect, ppp: f32) -> [f32; 2] {
    [(p.x - rect.left()) * ppp, (p.y - rect.top()) * ppp]
}

/// Double-click: from Fit to 100% about the cursor, from anything else back to Fit.
fn toggle_actual(view: &mut View, at: [f32; 2], img: [f32; 2], vp: [f32; 2]) {
    if view.mode == ZoomMode::Fit {
        view.set_zoom_about(1.0, at, img, vp);
        view.mode = ZoomMode::Actual;
    } else {
        view.set_mode(ZoomMode::Fit, img, vp);
    }
}

/// Raw wheel events rather than egui's smoothed scroll: that would add latency on top of our own easing.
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

fn context_menu(ui: &mut Ui, has_image: bool, commands: &mut Vec<Command>) {
    let mut item = |ui: &mut Ui, enabled: bool, command: Command| {
        if ui.add_enabled(enabled, egui::Button::new(command.label())).clicked() {
            commands.push(command);
            ui.close_menu();
        }
    };
    ui.set_min_width(190.0);
    item(ui, has_image, Command::CopyImage);
    item(ui, has_image, Command::CopyPath);
    item(ui, true, Command::Paste);
    for group in [
        &[Command::RotateCw, Command::RotateCcw, Command::FlipH, Command::FlipV][..],
        &[Command::SaveAs, Command::Rename, Command::Delete],
        &[Command::ShowInExplorer, Command::OpenWith, Command::SetWallpaper],
    ] {
        ui.separator();
        for command in group {
            item(ui, has_image, command.clone());
        }
    }
}

#[cfg(test)]
mod tests;
