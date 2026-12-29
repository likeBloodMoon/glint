use crate::geom;
use egui::{pos2, vec2, Align2, Color32, FontId, Mesh, Painter, Rect, Shape, Spinner, TextureId, Ui};
use std::sync::Arc;

const CHECKER_CELL: f32 = 12.0;
const CHECKER_MAX_CELLS: f32 = 20_000.0;

/// Draw the part of `image` inside `clip`, trimming UVs so vertices stay near the screen at extreme zoom.
pub fn textured(painter: &Painter, texture: TextureId, image: Rect, clip: Rect) {
    let visible = image.intersect(clip);
    if !visible.is_positive() {
        return;
    }
    let uv = |x: f32, y: f32| pos2((x - image.left()) / image.width(), (y - image.top()) / image.height());
    let uv = Rect::from_min_max(uv(visible.left(), visible.top()), uv(visible.right(), visible.bottom()));
    painter.image(texture, visible, uv, Color32::WHITE);
}

/// Checkerboard mesh, rebuilt only when the covered area or theme changes.
#[derive(Default)]
pub struct CheckerCache {
    key: Option<(Rect, Rect, bool)>,
    mesh: Arc<Mesh>,
}

impl CheckerCache {
    pub fn paint(&mut self, painter: &Painter, pane: Rect, image: Rect, dark: bool) {
        let area = image.intersect(pane);
        if !area.is_positive() {
            return;
        }
        let key = Some((pane, area, dark));
        if self.key != key {
            self.key = key;
            self.mesh = Arc::new(checker_mesh(pane, area, dark));
        }
        painter.add(Shape::Mesh(self.mesh.clone()));
    }
}

/// Cells are anchored to the pane, so they stay put while the image moves.
pub fn checker_mesh(pane: Rect, area: Rect, dark: bool) -> Mesh {
    let (base, alt) = if dark {
        (Color32::from_gray(38), Color32::from_gray(52))
    } else {
        (Color32::from_gray(255), Color32::from_gray(224))
    };
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(area, base);
    let cell = CHECKER_CELL.max((area.area() / CHECKER_MAX_CELLS).sqrt());
    let index = |v: f32, origin: f32| ((v - origin) / cell).floor().max(0.0) as u32;
    for row in index(area.top(), pane.top())..=index(area.bottom(), pane.top()) {
        for col in index(area.left(), pane.left())..=index(area.right(), pane.left()) {
            if (row + col) % 2 == 0 {
                continue;
            }
            let min = pane.min + vec2(col as f32, row as f32) * cell;
            let quad = Rect::from_min_size(min, vec2(cell, cell)).intersect(area);
            if quad.is_positive() {
                mesh.add_colored_rect(quad, alt);
            }
        }
    }
    mesh
}

/// One-device-pixel lines between the visible image pixels, as a single mesh.
pub fn pixel_grid(painter: &Painter, pane: Rect, image: Rect, size: [u32; 2]) {
    let visible = image.intersect(pane);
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

/// Placeholder for a picture that is not there yet; the spinner keeps repainting, the text does not.
pub fn placeholder(ui: &Ui, painter: &Painter, area: Rect, spin: bool) {
    let color = ui.visuals().weak_text_color();
    let c = area.center();
    if spin {
        Spinner::new().color(color).paint_at(ui, Rect::from_center_size(c - vec2(0.0, 14.0), vec2(22.0, 22.0)));
    }
    painter.text(c + vec2(0.0, 12.0), Align2::CENTER_CENTER, "Loading…", FontId::proportional(13.0), color);
}

pub fn loading_bar(painter: &Painter, rect: Rect, elapsed: f64, color: Color32) {
    let width = rect.width() * 0.25;
    let phase = (elapsed / 1.1).fract() as f32;
    let left = rect.left() - width + (rect.width() + width) * phase;
    let bar = Rect::from_min_size(pos2(left, rect.top()), vec2(width, 2.0));
    painter.rect_filled(bar.intersect(rect), 0.0, color);
}
