use crate::geom::{self, Edge};
use egui::text::LayoutJob;
use egui::{pos2, vec2, Align, Color32, FontId, Mesh, Painter, Rect, Shape, Stroke, TextureId, Visuals};
use std::sync::Arc;

const CHECKER_CELL: f32 = 12.0;
const CHECKER_MAX_CELLS: f32 = 20_000.0;

/// Draw the part of `image` inside `clip`, trimming UVs so vertices stay near the screen at extreme zoom.
pub fn textured(painter: &Painter, texture: TextureId, image: Rect, clip: Rect, alpha: f32) {
    let visible = image.intersect(clip);
    let alpha = (alpha * 255.0).round() as u8;
    if !visible.is_positive() || alpha == 0 {
        return;
    }
    let uv = |x: f32, y: f32| pos2((x - image.left()) / image.width(), (y - image.top()) / image.height());
    let uv = Rect::from_min_max(uv(visible.left(), visible.top()), uv(visible.right(), visible.bottom()));
    let mut mesh = Mesh::with_texture(texture);
    mesh.add_rect_with_uv(visible, uv, Color32::from_white_alpha(alpha));
    painter.add(mesh);
}

/// Checkerboard mesh, rebuilt only when the covered area or theme changes.
#[derive(Default)]
pub struct CheckerCache {
    key: Option<(Rect, Rect, bool)>,
    mesh: Arc<Mesh>,
}

impl CheckerCache {
    pub fn paint(&mut self, painter: &Painter, canvas: Rect, image: Rect, dark: bool) {
        let area = image.intersect(canvas);
        if !area.is_positive() {
            return;
        }
        let key = Some((canvas, area, dark));
        if self.key != key {
            self.key = key;
            self.mesh = Arc::new(checker_mesh(canvas, area, dark));
        }
        painter.add(Shape::Mesh(self.mesh.clone()));
    }
}

/// Cells are anchored to the canvas, so they stay put while the image moves.
pub fn checker_mesh(canvas: Rect, area: Rect, dark: bool) -> Mesh {
    let (base, alt) = if dark {
        (Color32::from_gray(38), Color32::from_gray(52))
    } else {
        (Color32::from_gray(255), Color32::from_gray(224))
    };
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(area, base);
    let cell = CHECKER_CELL.max((area.area() / CHECKER_MAX_CELLS).sqrt());
    let index = |v: f32, origin: f32| ((v - origin) / cell).floor().max(0.0) as u32;
    for row in index(area.top(), canvas.top())..=index(area.bottom(), canvas.top()) {
        for col in index(area.left(), canvas.left())..=index(area.right(), canvas.left()) {
            if (row + col) % 2 == 0 {
                continue;
            }
            let min = canvas.min + vec2(col as f32, row as f32) * cell;
            let quad = Rect::from_min_size(min, vec2(cell, cell)).intersect(area);
            if quad.is_positive() {
                mesh.add_colored_rect(quad, alt);
            }
        }
    }
    mesh
}

/// One-device-pixel lines between the visible image pixels, as a single mesh.
pub fn pixel_grid(painter: &Painter, canvas: Rect, image: Rect, size: [u32; 2]) {
    let visible = image.intersect(canvas);
    if !visible.is_positive() {
        return;
    }
    let px = 1.0 / painter.pixels_per_point();
    let color = Color32::from_rgba_unmultiplied(128, 128, 128, 96);
    let step = vec2(image.width() / size[0] as f32, image.height() / size[1] as f32);
    let mut mesh = Mesh::default();
    for i in geom::grid_lines(image.left(), step.x, size[0], visible.left(), visible.right()) {
        let x = ((image.left() + i as f32 * step.x) / px).round() * px;
        mesh.add_colored_rect(Rect::from_min_max(pos2(x, visible.top()), pos2(x + px, visible.bottom())), color);
    }
    for i in geom::grid_lines(image.top(), step.y, size[1], visible.top(), visible.bottom()) {
        let y = ((image.top() + i as f32 * step.y) / px).round() * px;
        mesh.add_colored_rect(Rect::from_min_max(pos2(visible.left(), y), pos2(visible.right(), y + px)), color);
    }
    if !mesh.is_empty() {
        painter.add(mesh);
    }
}

pub fn message(painter: &Painter, rect: Rect, text: &str, color: Color32) {
    let wrap = (rect.width() - 48.0).clamp(0.0, 560.0);
    let mut job = LayoutJob::simple(text.to_owned(), FontId::proportional(16.0), color, wrap);
    job.halign = Align::Center;
    let galley = painter.layout_job(job);
    let top = rect.center().y - galley.size().y * 0.5;
    painter.galley(pos2(rect.center().x, top), galley, color);
}

pub fn chevron(painter: &Painter, rect: Rect, edge: Edge, visuals: &Visuals) {
    let (x, dir) = match edge {
        Edge::Left => (rect.left() + 32.0, -1.0),
        Edge::Right => (rect.right() - 32.0, 1.0),
    };
    let c = pos2(x, rect.center().y);
    let stroke = Stroke::new(2.5_f32, visuals.strong_text_color().gamma_multiply(0.7));
    painter.circle_filled(c, 20.0, visuals.extreme_bg_color.gamma_multiply(0.45));
    painter.add(Shape::line(
        vec![c + vec2(-3.5 * dir, -8.0), c + vec2(4.5 * dir, 0.0), c + vec2(-3.5 * dir, 8.0)],
        stroke,
    ));
}

pub fn loading_bar(painter: &Painter, rect: Rect, elapsed: f64, color: Color32) {
    let width = rect.width() * 0.25;
    let phase = (elapsed / 1.1).fract() as f32;
    let left = rect.left() - width + (rect.width() + width) * phase;
    let bar = Rect::from_min_size(pos2(left, rect.top()), vec2(width, 2.0));
    painter.rect_filled(bar.intersect(rect), 0.0, color);
}
