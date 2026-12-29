use egui::{pos2, vec2, Pos2, Rect};
use glint_core::View;
use std::ops::Range;

pub const GRID_MIN_ZOOM: f32 = 8.0;
const MAX_GRID_LINES: u32 = 2048;
const EDGE_FRACTION: f32 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
}

/// Zoom factor for one wheel event, clamped so a wild event cannot jump more than 2x.
pub fn wheel_factor(delta_y: f32) -> f32 {
    if delta_y.is_nan() {
        return 1.0;
    }
    1.0015f32.powf(delta_y).clamp(0.5, 2.0)
}

/// Which navigation zone `x` (relative to the canvas) falls in.
pub fn edge_zone(x: f32, width: f32) -> Option<Edge> {
    let zone = width * EDGE_FRACTION;
    if !(0.0..=width).contains(&x) {
        None
    } else if x < zone {
        Some(Edge::Left)
    } else if x > width - zone {
        Some(Edge::Right)
    } else {
        None
    }
}

/// One step of an exponential ease in log-zoom space; returns exactly `target` once it is close enough.
pub fn ease_zoom(zoom: f32, target: f32, dt: f32, tau: f32) -> f32 {
    let left = (target / zoom).ln() * (-dt / tau).exp();
    if left.is_finite() && left.abs() > 0.002 {
        target * (-left).exp()
    } else {
        target
    }
}

/// Snap a physical-pixel rect to the device grid at 100% zoom so texels map 1:1 to pixels.
pub fn snap_rect(r: Rect, zoom: f32) -> Rect {
    if (zoom - 1.0).abs() < 1e-4 {
        Rect::from_min_size(pos2(r.min.x.round(), r.min.y.round()), vec2(r.width().round(), r.height().round()))
    } else {
        r
    }
}

/// Where the image lands on screen, in points.
pub fn image_rect_points(view: &View, img: [f32; 2], vp: [f32; 2], canvas: Rect, ppp: f32) -> Rect {
    let [x, y, w, h] = view.image_rect(img, vp);
    let min = pos2(canvas.left() * ppp + x, canvas.top() * ppp + y);
    snap_rect(Rect::from_min_size(min, vec2(w, h)), view.zoom) / ppp
}

/// Image pixel under `p`, `None` outside the image.
pub fn pixel_at(p: Pos2, image: Rect, size: [u32; 2]) -> Option<(u32, u32)> {
    if !image.is_positive() {
        return None;
    }
    let x = ((p.x - image.left()) / image.width() * size[0] as f32).floor();
    let y = ((p.y - image.top()) / image.height() * size[1] as f32).floor();
    let inside = x >= 0.0 && y >= 0.0 && x < size[0] as f32 && y < size[1] as f32;
    inside.then_some((x as u32, y as u32))
}

/// Interior pixel boundaries visible in `lo..hi` for an axis of `count` pixels that starts at `origin` with
/// `step` screen units per pixel. Empty when there would be too many lines to be useful.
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

/// The up to four strips of `outer` that `inner` (which lies inside it) leaves uncovered.
pub fn outside(outer: Rect, inner: Rect) -> impl Iterator<Item = Rect> {
    [
        Rect::from_min_max(outer.min, pos2(outer.right(), inner.top())),
        Rect::from_min_max(pos2(outer.left(), inner.bottom()), outer.max),
        Rect::from_min_max(pos2(outer.left(), inner.top()), pos2(inner.left(), inner.bottom())),
        Rect::from_min_max(pos2(inner.right(), inner.top()), pos2(outer.right(), inner.bottom())),
    ]
    .into_iter()
    .filter(|r| r.is_positive())
}
