use egui::{pos2, Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke};

/// Paints overlapping R/G/B areas and a luma outline into `rect`, on a square-root scale.
pub fn paint_histogram(painter: &Painter, rect: Rect, hist: &[[u32; 256]; 4], dark: bool) {
    if !rect.is_positive() || !rect.is_finite() {
        return;
    }
    let background = if dark { Color32::from_gray(18) } else { Color32::from_gray(236) };
    painter.rect_filled(rect, 3.0, background);

    let peak = peak(hist);
    if peak == 0 {
        return;
    }
    let fills = if dark {
        [
            Color32::from_rgb_additive(150, 25, 25),
            Color32::from_rgb_additive(25, 135, 25),
            Color32::from_rgb_additive(30, 50, 165),
        ]
    } else {
        [
            Color32::from_rgba_unmultiplied(225, 40, 40, 110),
            Color32::from_rgba_unmultiplied(30, 170, 50, 110),
            Color32::from_rgba_unmultiplied(40, 80, 230, 110),
        ]
    };
    for (bins, color) in hist.iter().zip(fills) {
        painter.add(Shape::mesh(area_mesh(rect, bins, peak, color)));
    }
    let outline = if dark { Color32::from_white_alpha(170) } else { Color32::from_black_alpha(150) };
    painter.add(Shape::line(curve(rect, &hist[3], peak).collect(), Stroke::new(1.0_f32, outline)));
}

/// Tallest bin, ignoring the clipped ends (pure black and white) unless there is nothing else.
fn peak(hist: &[[u32; 256]; 4]) -> u32 {
    let inner = hist.iter().flat_map(|bins| &bins[1..255]).copied().max().unwrap_or(0);
    if inner > 0 {
        inner
    } else {
        hist.iter().flatten().copied().max().unwrap_or(0)
    }
}

fn bar_height(count: u32, peak: u32) -> f32 {
    (count as f32 / peak.max(1) as f32).sqrt().min(1.0)
}

fn curve(rect: Rect, bins: &[u32; 256], peak: u32) -> impl Iterator<Item = Pos2> + '_ {
    let step = rect.width() / 255.0;
    let height = (rect.height() - 2.0).max(0.0);
    bins.iter()
        .enumerate()
        .map(move |(i, &n)| pos2(rect.left() + i as f32 * step, rect.bottom() - bar_height(n, peak) * height))
}

fn area_mesh(rect: Rect, bins: &[u32; 256], peak: u32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(512);
    mesh.reserve_triangles(510);
    for (i, top) in curve(rect, bins, peak).enumerate() {
        mesh.colored_vertex(top, color);
        mesh.colored_vertex(pos2(top.x, rect.bottom()), color);
        if i > 0 {
            let v = i as u32 * 2;
            mesh.add_triangle(v - 2, v - 1, v);
            mesh.add_triangle(v - 1, v + 1, v);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    #[test]
    fn peak_ignores_clipped_ends() {
        let mut hist = [[0; 256]; 4];
        assert_eq!(peak(&hist), 0);
        hist[0][0] = 9_000;
        hist[1][255] = 8_000;
        assert_eq!(peak(&hist), 9_000);
        hist[2][100] = 50;
        assert_eq!(peak(&hist), 50);
    }

    #[test]
    fn heights_use_a_square_root_scale_and_stay_in_range() {
        assert_eq!(bar_height(0, 100), 0.0);
        assert_eq!(bar_height(25, 100), 0.5);
        assert_eq!(bar_height(100, 100), 1.0);
        assert_eq!(bar_height(u32::MAX, 100), 1.0);
    }

    #[test]
    fn mesh_is_valid_and_inside_the_rect() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(255.0, 80.0));
        let mut bins = [3; 256];
        bins[0] = u32::MAX;
        let mesh = area_mesh(rect, &bins, 7, Color32::RED);
        assert!(mesh.is_valid());
        assert_eq!((mesh.vertices.len(), mesh.indices.len()), (512, 510 * 3));
        assert!(mesh.vertices.iter().all(|v| rect.expand(0.01).contains(v.pos)));
    }
}
