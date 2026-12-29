use egui::{pos2, vec2, Pos2, Rect};
use glint_core::{View, ZoomMode, MAX_ZOOM, MIN_ZOOM};
use std::ops::Range;

pub const MAX_PANES: usize = 4;
pub const GRID_MIN_ZOOM: f32 = 8.0;
const MAX_GRID_LINES: u32 = 2048;
const DIVIDER: f32 = 2.0;
const CAPTION_HEIGHT: f32 = 28.0;

/// Full-resolution size of each pane's picture, `None` while it is missing.
pub type Sizes = [Option<[f32; 2]>; MAX_PANES];

/// Equal pane rectangles on whole device pixels: 2 side by side, 3 and 4 in a 2x2 grid.
/// Entries past `count` are empty.
pub fn pane_rects(area: Rect, count: usize, ppp: f32) -> [Rect; MAX_PANES] {
    let mut out = [Rect::ZERO; MAX_PANES];
    let count = count.min(MAX_PANES);
    let (left, top) = ((area.left() * ppp).round(), (area.top() * ppp).round());
    let (right, bottom) = ((area.right() * ppp).floor(), (area.bottom() * ppp).floor());
    let gap = (DIVIDER * ppp).round().max(1.0);
    // Halving can leave one odd pixel; the far pane sticks to the far edge and the divider absorbs it.
    let split = |span: f32, two: bool| if two { ((span - gap) * 0.5).floor().max(0.0) } else { span.max(0.0) };
    let w = split(right - left, count > 1);
    let h = split(bottom - top, count > 2);
    for (i, r) in out.iter_mut().enumerate().take(count) {
        let x = if i % 2 == 0 { left } else { (right - w).max(left) };
        let y = if i / 2 == 0 { top } else { (bottom - h).max(top) };
        *r = Rect::from_min_size(pos2(x, y), vec2(w, h)) / ppp;
    }
    out
}

/// Caption strip height in points, 0 when the pane is too low to spare the room.
pub fn caption_height(pane_height: f32, ppp: f32) -> f32 {
    let h = (CAPTION_HEIGHT * ppp).round() / ppp;
    if pane_height >= h * 3.0 {
        h
    } else {
        0.0
    }
}

/// The camera for one pane: the same relative position at the same zoom, clamped to that pane's picture.
pub fn pane_view(view: &View, reference: [f32; 2], img: [f32; 2], vp: [f32; 2]) -> View {
    let mut v = *view;
    for a in 0..2 {
        v.center[a] = view.center[a] / reference[a] * img[a];
    }
    v.clamp(img, vp);
    v
}

/// Keep the shared centre where at least one picture can still follow it.
pub fn clamp_shared(view: &mut View, reference: [f32; 2], sizes: &Sizes, vp: [f32; 2]) {
    if !view.zoom.is_finite() || view.zoom <= 0.0 {
        view.zoom = 1.0;
    }
    view.zoom = view.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    for a in 0..2 {
        let reach = sizes.iter().flatten().fold(0.0_f32, |r, img| r.max(0.5 - vp[a] * 0.5 / (img[a] * view.zoom)));
        view.center[a] = if view.center[a].is_finite() {
            view.center[a].clamp((0.5 - reach) * reference[a], (0.5 + reach) * reference[a])
        } else {
            reference[a] * 0.5
        };
    }
}

/// `View::refit` for the shared camera.
pub fn refit(view: &mut View, reference: [f32; 2], sizes: &Sizes, vp: [f32; 2]) {
    if let Some(zoom) = View::zoom_for_mode(view.mode, reference, vp) {
        view.zoom = zoom;
        if view.mode != ZoomMode::Actual {
            view.center = [reference[0] * 0.5, reference[1] * 0.5];
        }
    }
    clamp_shared(view, reference, sizes, vp);
}

/// Set the zoom so that the point of picture `img` under `screen` (relative to its own pane) stays put.
pub fn zoom_about(
    view: &mut View,
    zoom: f32,
    screen: [f32; 2],
    img: [f32; 2],
    reference: [f32; 2],
    sizes: &Sizes,
    vp: [f32; 2],
) {
    let mut local = pane_view(view, reference, img, vp);
    local.set_zoom_about(zoom, screen, img, vp);
    view.zoom = local.zoom;
    view.mode = ZoomMode::Free;
    for a in 0..2 {
        // A picture that fits is centred whatever happens, so it must not pull larger ones to the middle.
        if img[a] * local.zoom > vp[a] {
            view.center[a] = local.center[a] / img[a] * reference[a];
        }
    }
    clamp_shared(view, reference, sizes, vp);
}

/// Drag picture `img` by `delta` physical pixels; the others follow to the same relative position.
pub fn pan(view: &mut View, delta: [f32; 2], img: [f32; 2], reference: [f32; 2], sizes: &Sizes, vp: [f32; 2]) {
    for a in 0..2 {
        view.center[a] -= delta[a] / view.zoom / img[a] * reference[a];
    }
    if can_pan(view, sizes, vp) {
        view.mode = ZoomMode::Free;
    }
    clamp_shared(view, reference, sizes, vp);
}

/// True when any picture is larger than its pane.
pub fn can_pan(view: &View, sizes: &Sizes, vp: [f32; 2]) -> bool {
    sizes.iter().flatten().any(|&img| view.can_pan(img, vp))
}

/// Keep the relative position when the picture that defines the shared coordinates changes size.
pub fn rebase(view: &mut View, from: [f32; 2], to: [f32; 2]) {
    for a in 0..2 {
        view.center[a] = view.center[a] / from[a] * to[a];
    }
}

/// Where a picture lands on screen in points; on whole device pixels at 100% so texels map 1:1.
pub fn image_rect(view: &View, img: [f32; 2], vp: [f32; 2], pane: Rect, ppp: f32) -> Rect {
    let [x, y, w, h] = view.image_rect(img, vp);
    let mut min = pos2(pane.left() * ppp + x, pane.top() * ppp + y);
    if (view.zoom - 1.0).abs() < 1e-4 {
        min = min.round();
    }
    Rect::from_min_size(min, vec2(w, h)) / ppp
}

/// Screen position in points to physical pixels relative to the pane.
pub fn to_pane(p: Pos2, pane: Rect, ppp: f32) -> [f32; 2] {
    [(p.x - pane.left()) * ppp, (p.y - pane.top()) * ppp]
}

/// Zoom factor for one wheel event, the same feel as the single-image canvas.
pub fn wheel_factor(delta_y: f32) -> f32 {
    if delta_y.is_nan() {
        return 1.0;
    }
    1.0015_f32.powf(delta_y).clamp(0.5, 2.0)
}

/// One step of an exponential ease in log-zoom space; exactly `target` once close enough.
pub fn ease_zoom(zoom: f32, target: f32, dt: f32, tau: f32) -> f32 {
    let left = (target / zoom).ln() * (-dt / tau).exp();
    if left.is_finite() && left.abs() > 0.002 {
        target * (-left).exp()
    } else {
        target
    }
}

/// Interior pixel boundaries visible in `lo..hi`; empty when there would be too many to be useful.
pub fn grid_lines(origin: f32, step: f32, count: u32, lo: f32, hi: f32) -> Range<u32> {
    if !(step > 0.0 && origin.is_finite() && lo < hi) {
        return 0..0;
    }
    let first = ((lo - origin) / step).ceil().max(1.0) as u32;
    let end = (((hi - origin) / step).floor() + 1.0).clamp(0.0, count as f32) as u32;
    if first >= end || end - first > MAX_GRID_LINES {
        0..0
    } else {
        first..end
    }
}
