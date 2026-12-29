use egui::{epaint::Vertex, Color32, Mesh, Painter, Pos2, Shape, Stroke, Vec2};
use std::f32::consts::{FRAC_PI_2, PI};

/// Inner radius as a fraction of the outer one; a little plump, which reads better when tiny.
const INNER: f32 = 0.48;

struct Star {
    center: Pos2,
    radius: f32,
}

impl Star {
    fn new(center: Pos2, size: f32) -> Self {
        let radius = size * 0.5 / (0.4 * PI).sin();
        // The points reach further up than down, so the middle of the star sits below the middle of its box.
        Self { center: center + Vec2::new(0.0, radius * 0.5 * (1.0 - (0.2 * PI).cos())), radius }
    }

    /// From the centre to the ten corners, starting at the top.
    fn spokes(&self) -> [Vec2; 10] {
        std::array::from_fn(|i| {
            let length = if i % 2 == 0 { self.radius } else { self.radius * INNER };
            Vec2::angled(i as f32 * 0.2 * PI - FRAC_PI_2) * length
        })
    }
}

/// The outline of a 5-point star `size` wide around `center`.
pub fn paint_star_outline(painter: &Painter, center: Pos2, size: f32, stroke: Stroke) {
    let star = Star::new(center, size - stroke.width);
    painter.add(Shape::closed_line(star.spokes().map(|s| star.center + s).to_vec(), stroke));
}

/// A filled 5-point star `size` wide around `center`, with antialiased edges.
///
/// A mesh of its own because egui only fills convex polygons properly.
pub fn paint_star(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    let star = Star::new(center, size);
    let (sin, cos) = (0.2 * PI).sin_cos();
    // All edges are equally far from the centre, so scaling the star shifts each of them by the same distance.
    let edge = star.radius * INNER * sin / (1.0 + INNER * INNER - 2.0 * INNER * cos).sqrt();
    let feather = (0.5 / (painter.pixels_per_point() * edge)).min(1.0);

    let mut mesh = Mesh::default();
    let mut vertex = |pos, color| mesh.vertices.push(Vertex { pos, uv: egui::epaint::WHITE_UV, color });
    vertex(star.center, color);
    for spoke in star.spokes() {
        vertex(star.center + spoke * (1.0 - feather), color);
        vertex(star.center + spoke * (1.0 + feather), Color32::TRANSPARENT);
    }
    for i in 0..10 {
        let (a, b) = (1 + 2 * i, 1 + 2 * ((i + 1) % 10));
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    painter.add(mesh);
}
