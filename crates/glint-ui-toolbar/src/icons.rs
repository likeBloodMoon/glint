use egui::emath::GuiRounding as _;
use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind};
use std::f32::consts::TAU;

/// Line icons drawn by [`paint_icon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Open,
    Prev,
    Next,
    ZoomIn,
    ZoomOut,
    Fit,
    Actual,
    RotateCcw,
    RotateCw,
    FlipH,
    Delete,
    Info,
    Filmstrip,
    Adjust,
    Slideshow,
    Pause,
    Play,
    Fullscreen,
    ExitFullscreen,
    Save,
    Copy,
    More,
    Close,
    Search,
    Crop,
    Undo,
    Redo,
    Gallery,
}

/// Maps a 20x20 design grid onto the target square.
struct Pen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    scale: f32,
    stroke: Stroke,
    mirror: bool,
}

impl Pen<'_> {
    fn at(&self, (x, y): (f32, f32)) -> Pos2 {
        let x = if self.mirror { 20.0 - x } else { x };
        self.origin + vec2(x, y) * self.scale
    }

    fn line(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&p| self.at(p)).collect();
        self.painter.add(Shape::line(points, self.stroke));
    }

    fn closed(&self, points: &[(f32, f32)]) {
        let points = points.iter().map(|&p| self.at(p)).collect();
        self.painter.add(Shape::closed_line(points, self.stroke));
    }

    fn rect(&self, min: (f32, f32), max: (f32, f32)) {
        let rect = Rect::from_two_pos(self.at(min), self.at(max));
        self.painter.rect_stroke(rect, 1.5 * self.scale, self.stroke, StrokeKind::Middle);
    }

    fn circle(&self, center: (f32, f32), radius: f32) {
        self.painter.circle_stroke(self.at(center), radius * self.scale, self.stroke);
    }

    fn dot(&self, center: (f32, f32), radius: f32) {
        self.painter.circle_filled(self.at(center), radius * self.scale, self.stroke.color);
    }

    /// Four equal squares on whole pixels, so that all their edges look the same.
    fn grid(&self) {
        let snap = |v: f32| v.round_to_pixels(self.painter.pixels_per_point());
        let (near, side) = (snap(1.5 * self.scale), snap(7.0 * self.scale));
        let far = snap(20.0 * self.scale - near - side);
        for (x, y) in [(near, near), (far, near), (near, far), (far, far)] {
            let rect = Rect::from_min_size(self.origin + vec2(x, y), vec2(side, side));
            self.painter.rect_stroke(rect, 1.0, self.stroke, StrokeKind::Inside);
        }
    }

    fn magnifier(&self) {
        self.circle((8.5, 8.5), 6.0);
        self.line(&[(12.9, 12.9), (17.5, 17.5)]);
    }

    fn undo_arrow(&self) {
        const STEPS: usize = 14;
        let mut shaft = [(3.0, 7.0); STEPS + 3];
        for (i, p) in shaft[1..=STEPS + 1].iter_mut().enumerate() {
            let (sin, cos) = (0.5 * TAU * i as f32 / STEPS as f32).sin_cos();
            *p = (12.5 + 4.5 * sin, 11.5 - 4.5 * cos);
        }
        shaft[STEPS + 2] = (8.0, 16.0);
        self.line(&shaft);
        self.line(&[(7.0, 3.0), (3.0, 7.0), (7.0, 11.0)]);
    }

    fn rotate_arrow(&self) {
        const STEPS: usize = 28;
        const RADIUS: f32 = 6.8;
        let (start, end) = (0.03 * TAU, 0.87 * TAU);
        let mut arc = [(0.0, 0.0); STEPS + 1];
        for (i, p) in arc.iter_mut().enumerate() {
            let (sin, cos) = (start + (end - start) * i as f32 / STEPS as f32).sin_cos();
            *p = (10.0 + RADIUS * cos, 10.5 + RADIUS * sin);
        }
        self.line(&arc);
        let (x, y) = arc[STEPS];
        self.line(&[(x + 0.4, y - 4.6), (x + 0.4, y + 0.2), (x - 4.4, y + 0.2)]);
    }
}

/// Paint `icon` centred in `rect` (16-20 px works best) with 1.5 px lines.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    if side <= 0.0 || !painter.is_visible() {
        return;
    }
    let pen = Pen {
        painter,
        origin: (rect.center() - vec2(side, side) * 0.5).round_to_pixels(painter.pixels_per_point()),
        scale: side / 20.0,
        stroke: Stroke::new(1.5_f32, color),
        mirror: matches!(icon, Icon::Next | Icon::RotateCcw | Icon::Redo),
    };
    match icon {
        Icon::Open => pen.closed(&[(2.5, 16.0), (2.5, 4.0), (8.0, 4.0), (10.0, 6.5), (17.5, 6.5), (17.5, 16.0)]),
        Icon::Prev | Icon::Next => pen.line(&[(12.5, 4.0), (6.5, 10.0), (12.5, 16.0)]),
        Icon::ZoomIn => {
            pen.magnifier();
            pen.line(&[(5.8, 8.5), (11.2, 8.5)]);
            pen.line(&[(8.5, 5.8), (8.5, 11.2)]);
        }
        Icon::ZoomOut => {
            pen.magnifier();
            pen.line(&[(5.8, 8.5), (11.2, 8.5)]);
        }
        Icon::Search => pen.magnifier(),
        Icon::Fit => {
            pen.line(&[(2.5, 7.0), (2.5, 3.5), (6.5, 3.5)]);
            pen.line(&[(13.5, 3.5), (17.5, 3.5), (17.5, 7.0)]);
            pen.line(&[(17.5, 13.0), (17.5, 16.5), (13.5, 16.5)]);
            pen.line(&[(6.5, 16.5), (2.5, 16.5), (2.5, 13.0)]);
            pen.rect((6.5, 7.2), (13.5, 12.8));
        }
        Icon::Actual => {
            pen.line(&[(3.0, 6.3), (5.5, 4.5), (5.5, 16.0)]);
            pen.line(&[(13.5, 6.3), (16.0, 4.5), (16.0, 16.0)]);
            pen.dot((10.3, 8.0), 1.1);
            pen.dot((10.3, 13.0), 1.1);
        }
        Icon::RotateCw | Icon::RotateCcw => pen.rotate_arrow(),
        Icon::Crop => {
            pen.line(&[(5.5, 2.0), (5.5, 14.5), (18.0, 14.5)]);
            pen.line(&[(2.0, 5.5), (14.5, 5.5), (14.5, 18.0)]);
        }
        Icon::Undo | Icon::Redo => pen.undo_arrow(),
        Icon::FlipH => {
            pen.line(&[(10.0, 2.5), (10.0, 17.5)]);
            pen.closed(&[(7.2, 5.0), (7.2, 15.0), (2.0, 15.0)]);
            pen.closed(&[(12.8, 5.0), (12.8, 15.0), (18.0, 15.0)]);
        }
        Icon::Delete => {
            pen.line(&[(3.0, 5.5), (17.0, 5.5)]);
            pen.line(&[(7.5, 5.5), (7.5, 2.8), (12.5, 2.8), (12.5, 5.5)]);
            pen.line(&[(4.8, 5.5), (5.6, 17.2), (14.4, 17.2), (15.2, 5.5)]);
            pen.line(&[(8.4, 8.8), (8.4, 14.0)]);
            pen.line(&[(11.6, 8.8), (11.6, 14.0)]);
        }
        Icon::Info => {
            pen.circle((10.0, 10.0), 7.5);
            pen.dot((10.0, 6.5), 1.1);
            pen.line(&[(10.0, 9.2), (10.0, 14.2)]);
        }
        Icon::Filmstrip => {
            pen.rect((2.5, 3.5), (17.5, 16.5));
            pen.line(&[(2.5, 11.5), (17.5, 11.5)]);
            pen.line(&[(7.5, 11.5), (7.5, 16.5)]);
            pen.line(&[(12.5, 11.5), (12.5, 16.5)]);
        }
        Icon::Gallery => pen.grid(),
        Icon::Adjust => {
            for (y, knob) in [(4.5, 13.0), (10.0, 6.5), (15.5, 11.0)] {
                pen.line(&[(2.5, y), (knob - 2.0, y)]);
                pen.line(&[(knob + 2.0, y), (17.5, y)]);
                pen.circle((knob, y), 2.0);
            }
        }
        Icon::Slideshow => {
            pen.rect((2.5, 3.0), (17.5, 13.5));
            pen.line(&[(10.0, 13.5), (10.0, 17.2)]);
            pen.line(&[(6.5, 17.2), (13.5, 17.2)]);
            pen.closed(&[(8.6, 6.0), (12.2, 8.25), (8.6, 10.5)]);
        }
        Icon::Pause => {
            pen.line(&[(7.0, 4.0), (7.0, 16.0)]);
            pen.line(&[(13.0, 4.0), (13.0, 16.0)]);
        }
        Icon::Play => pen.closed(&[(6.0, 3.8), (16.0, 10.0), (6.0, 16.2)]),
        Icon::Fullscreen => {
            pen.line(&[(11.5, 8.5), (17.0, 3.0)]);
            pen.line(&[(12.0, 3.0), (17.0, 3.0), (17.0, 8.0)]);
            pen.line(&[(8.5, 11.5), (3.0, 17.0)]);
            pen.line(&[(3.0, 12.0), (3.0, 17.0), (8.0, 17.0)]);
        }
        Icon::ExitFullscreen => {
            pen.line(&[(17.0, 3.0), (11.5, 8.5)]);
            pen.line(&[(11.5, 3.5), (11.5, 8.5), (16.5, 8.5)]);
            pen.line(&[(3.0, 17.0), (8.5, 11.5)]);
            pen.line(&[(3.5, 11.5), (8.5, 11.5), (8.5, 16.5)]);
        }
        Icon::Save => {
            pen.closed(&[(3.0, 3.0), (13.8, 3.0), (17.0, 6.2), (17.0, 17.0), (3.0, 17.0)]);
            pen.line(&[(6.0, 17.0), (6.0, 11.0), (14.0, 11.0), (14.0, 17.0)]);
            pen.line(&[(6.5, 3.0), (6.5, 7.0), (12.0, 7.0), (12.0, 3.0)]);
        }
        Icon::Copy => {
            pen.rect((7.0, 7.0), (17.0, 17.0));
            pen.line(&[(13.0, 7.0), (13.0, 3.0), (3.0, 3.0), (3.0, 13.0), (7.0, 13.0)]);
        }
        Icon::More => {
            for x in [4.2, 10.0, 15.8] {
                pen.dot((x, 10.0), 1.5);
            }
        }
        Icon::Close => {
            pen.line(&[(4.5, 4.5), (15.5, 15.5)]);
            pen.line(&[(15.5, 4.5), (4.5, 15.5)]);
        }
    }
}

/// Small tick used by checked menu rows.
pub(crate) fn paint_check(painter: &Painter, center: Pos2, color: Color32) {
    let points = [pos2(-4.0, 0.0), pos2(-1.0, 3.0), pos2(4.5, -3.5)].map(|p| center + p.to_vec2());
    painter.add(Shape::line(points.to_vec(), Stroke::new(1.5_f32, color)));
}
