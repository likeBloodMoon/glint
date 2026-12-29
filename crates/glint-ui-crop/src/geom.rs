//! Selection geometry in image pixels, independent of egui.
//!
//! Selections are `[x, y, w, h]`; ratios are width / height.

pub type Px = [u32; 4];

/// What a drag manipulates. `Resize` holds the side per axis: -1 left/top, 0 none, 1 right/bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Move,
    New,
    Resize(i8, i8),
}

/// A drag in progress; every frame is computed from `start`, so rounding never accumulates.
#[derive(Clone, Copy, Debug)]
pub struct Drag {
    pub grab: Grab,
    pub start: Px,
    pub from: (f64, f64),
}

impl Drag {
    /// The selection once the pointer has moved to `to`.
    pub fn apply(&self, image: [u32; 2], to: (f64, f64), ratio: Option<f64>) -> Px {
        let (dx, dy) = (to.0 - self.from.0, to.1 - self.from.1);
        match (self.grab, ratio) {
            (Grab::Move, _) => move_by(image, self.start, dx.round() as i64, dy.round() as i64),
            (Grab::New, _) => draw_new(image, self.from, to, ratio),
            (Grab::Resize(sx, sy), None) => resize_free(image, self.start, (sx, sy), dx, dy),
            (Grab::Resize(sx, sy), Some(r)) => resize_locked(image, self.start, (sx, sy), dx, dy, r),
        }
    }
}

/// The whole-pixel size of ratio `r` closest to width `w`, at least 1 px and within `max`.
///
/// The longer side is rounded first and the shorter derived from it, which keeps the ratio error smallest.
pub fn ratio_size(w: f64, r: f64, max: [i64; 2]) -> [i64; 2] {
    let [max_w, max_h] = max;
    let w = w.min(max_w as f64).min(max_h as f64 * r);
    if r >= 1.0 {
        let w = round_clamp(w, 1, max_w);
        [w, round_clamp(w as f64 / r, 1, max_h)]
    } else {
        let h = round_clamp(w / r, 1, max_h);
        [round_clamp(h as f64 * r, 1, max_w), h]
    }
}

/// Whether `w` x `h` is already as close to ratio `r` as whole pixels allow.
pub fn matches_ratio(w: u32, h: u32, r: f64) -> bool {
    if r >= 1.0 {
        h as i64 == round_clamp(w as f64 / r, 1, i64::MAX)
    } else {
        w as i64 == round_clamp(h as f64 * r, 1, i64::MAX)
    }
}

/// The largest rectangle of ratio `r` inside `rect`, sharing its centre.
pub fn fit_inside(rect: Px, r: f64) -> Px {
    let [x, y, w, h] = rect;
    if matches_ratio(w, h, r) {
        return rect;
    }
    let size = ratio_size(f64::INFINITY, r, [w as i64, h as i64]);
    recentre([u32::MAX; 2], [x, y, w, h], size)
}

/// `rect` resized to `size` about its centre, then shifted into the image.
pub fn recentre(image: [u32; 2], rect: Px, size: [i64; 2]) -> Px {
    let [x, y, w, h] = rect.map(i64::from);
    place(image, [x + (w - size[0]) / 2, y + (h - size[1]) / 2], size)
}

/// Shrink `rect` to the image size and shift it inside.
pub fn clamp_into(image: [u32; 2], rect: Px) -> Px {
    let [x, y, w, h] = rect.map(i64::from);
    place(image, [x, y], [w, h])
}

/// Move without resizing, stopping at the image borders.
pub fn move_by(image: [u32; 2], rect: Px, dx: i64, dy: i64) -> Px {
    let [x, y, w, h] = rect.map(i64::from);
    place(image, [x.saturating_add(dx), y.saturating_add(dy)], [w, h])
}

fn resize_free(image: [u32; 2], start: Px, (sx, sy): (i8, i8), dx: f64, dy: f64) -> Px {
    let (x, w) = resize_axis(start[0], start[2], image[0], sx, dx);
    let (y, h) = resize_axis(start[1], start[3], image[1], sy, dy);
    [x, y, w, h]
}

fn resize_axis(pos: u32, len: u32, max: u32, side: i8, delta: f64) -> (u32, u32) {
    let (lo, hi) = (pos as i64, pos as i64 + len as i64);
    let (lo, hi) = match side {
        -1 => (round_clamp(lo as f64 + delta, 0, hi - 1), hi),
        1 => (lo, round_clamp(hi as f64 + delta, lo + 1, max as i64)),
        _ => (lo, hi),
    };
    (lo as u32, (hi - lo) as u32)
}

fn resize_locked(image: [u32; 2], start: Px, (sx, sy): (i8, i8), dx: f64, dy: f64, r: f64) -> Px {
    let by_x = f64::from(sx) * dx;
    let by_y = f64::from(sy) * dy * r;
    let grow = match (sx, sy) {
        (_, 0) => by_x,
        (0, _) => by_y,
        _ => by_x.max(by_y),
    };
    scale_from(image, start, (sx, sy), start[2] as f64 + grow, r)
}

/// Resize `rect` to width `w` at ratio `r`, holding the side opposite `(sx, sy)`, or the centre line where 0.
fn scale_from(image: [u32; 2], rect: Px, (sx, sy): (i8, i8), w: f64, r: f64) -> Px {
    let [x, y, rw, rh] = rect.map(i64::from);
    let room = |pos: i64, len: i64, max: u32, side: i8| match side {
        -1 => pos + len,
        1 => max as i64 - pos,
        _ => (2 * pos + len).min(2 * max as i64 - 2 * pos - len),
    };
    let size = ratio_size(w, r, [room(x, rw, image[0], sx), room(y, rh, image[1], sy)]);
    let hold = |pos: i64, len: i64, new: i64, side: i8| match side {
        -1 => pos + len - new,
        1 => pos,
        _ => pos + (len - new) / 2,
    };
    place(image, [hold(x, rw, size[0], sx), hold(y, rh, size[1], sy)], size)
}

fn draw_new(image: [u32; 2], from: (f64, f64), to: (f64, f64), ratio: Option<f64>) -> Px {
    let [iw, ih] = image.map(i64::from);
    let (ax, ay) = (round_clamp(from.0, 0, iw), round_clamp(from.1, 0, ih));
    let Some(r) = ratio else {
        let (bx, by) = (round_clamp(to.0, 0, iw), round_clamp(to.1, 0, ih));
        return place(image, [ax.min(bx), ay.min(by)], [(ax - bx).abs(), (ay - by).abs()]);
    };
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let side = |d: f64, anchor: i64, max: i64| {
        if anchor >= max || (d < 0.0 && anchor > 0) {
            -1
        } else {
            1
        }
    };
    let sides = (side(dx, ax, iw), side(dy, ay, ih));
    scale_from(image, [ax as u32, ay as u32, 0, 0], sides, dx.abs().max(dy.abs() * r), r)
}

fn place(image: [u32; 2], pos: [i64; 2], size: [i64; 2]) -> Px {
    let axis = |i: usize| {
        let max = image[i].max(1) as i64;
        let len = size[i].clamp(1, max);
        (pos[i].clamp(0, max - len) as u32, len as u32)
    };
    let ((x, w), (y, h)) = (axis(0), axis(1));
    [x, y, w, h]
}

fn round_clamp(v: f64, lo: i64, hi: i64) -> i64 {
    (v.round() as i64).clamp(lo, hi.max(lo))
}
