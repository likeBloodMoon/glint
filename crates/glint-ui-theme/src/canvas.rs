use crate::palette;
use egui::{pos2, Color32, ColorImage, Context, CornerRadius, Id, Mesh, Painter, Rect, TextureHandle, TextureId, TextureOptions};
use glint_core::Background;

const CELL: f32 = 10.0;

/// Solid canvas colour, or `None` when the checkerboard should be drawn instead.
pub fn canvas_color(background: Background, dark: bool) -> Option<Color32> {
    match background {
        Background::Theme => Some(palette(dark).canvas),
        Background::Black => Some(Color32::BLACK),
        Background::White => Some(Color32::WHITE),
        Background::Checker => None,
    }
}

/// Fills `rect` with a checkerboard of `cell`-sized squares anchored at `rect.min`.
pub fn paint_checkerboard(painter: &Painter, rect: Rect, cell: f32, dark: bool) {
    let visible = rect.intersect(painter.clip_rect());
    if !visible.is_positive() || !rect.min.is_finite() || !visible.is_finite() {
        return;
    }
    let cell = if cell.is_finite() { cell.max(1.0) } else { CELL };
    let mut mesh = Mesh::with_texture(checker_texture(painter.ctx(), dark));
    mesh.add_rect_with_uv(visible, checker_uv(rect, visible, cell), Color32::WHITE);
    painter.add(mesh);
}

/// Fills `rect` with the chosen background.
pub fn paint_canvas_background(painter: &Painter, rect: Rect, background: Background, dark: bool) {
    match canvas_color(background, dark) {
        Some(color) => {
            painter.rect_filled(rect, CornerRadius::ZERO, color);
        }
        None => paint_checkerboard(painter, rect, CELL, dark),
    }
}

/// Texture coordinates for `visible`, where one unit is a full two-cell period starting at `rect.min`.
/// Only the phase of the offset is kept so precision holds when `rect` is a hugely zoomed image.
fn checker_uv(rect: Rect, visible: Rect, cell: f32) -> Rect {
    let period = cell * 2.0;
    let phase = (visible.min - rect.min) / period;
    Rect::from_min_size(pos2(phase.x.rem_euclid(1.0), phase.y.rem_euclid(1.0)), visible.size() / period)
}

/// A 2x2 texture repeated by the GPU, so any checkerboard costs a single quad. Uploaded once per theme.
fn checker_texture(ctx: &Context, dark: bool) -> TextureId {
    let id = Id::new(("glint_checkerboard", dark));
    if let Some(texture) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return texture.id();
    }
    let p = palette(dark);
    let image = ColorImage { size: [2, 2], pixels: vec![p.checker_a, p.checker_b, p.checker_b, p.checker_a] };
    let texture = ctx.load_texture("glint_checkerboard", image, TextureOptions::NEAREST_REPEAT);
    let texture_id = texture.id();
    ctx.data_mut(|d| d.insert_temp(id, texture));
    texture_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{vec2, LayerId, RawInput, Shape};

    fn meshes(ctx: &Context, clip: Rect, paint: impl Fn(&Painter)) -> Vec<Mesh> {
        let out = ctx.run(RawInput::default(), |ctx| paint(&Painter::new(ctx.clone(), LayerId::background(), clip)));
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                Shape::Mesh(m) => Some(Mesh::clone(&m)),
                _ => None,
            })
            .collect()
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    #[test]
    fn canvas_colors() {
        for dark in [true, false] {
            assert_eq!(canvas_color(Background::Theme, dark), Some(palette(dark).canvas));
            assert_eq!(canvas_color(Background::Black, dark), Some(Color32::BLACK));
            assert_eq!(canvas_color(Background::White, dark), Some(Color32::WHITE));
            assert_eq!(canvas_color(Background::Checker, dark), None);
        }
    }

    #[test]
    fn uv_is_anchored_at_rect_min() {
        let r = rect(100.0, 50.0, 400.0, 200.0);
        assert_eq!(checker_uv(r, r, 10.0), rect(0.0, 0.0, 20.0, 10.0));
        // Scrolled one cell in on x: half a period.
        let visible = rect(110.0, 50.0, 40.0, 40.0);
        assert_eq!(checker_uv(r, visible, 10.0), rect(0.5, 0.0, 2.0, 2.0));
    }

    #[test]
    fn huge_rect_is_one_clipped_quad() {
        let clip = rect(0.0, 0.0, 800.0, 600.0);
        let found = meshes(&Context::default(), clip, |p| paint_checkerboard(p, rect(-1e6, -1e6, 2e6, 2e6), 8.0, true));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].vertices.len(), 4);
        assert_eq!(found[0].calc_bounds(), clip);
    }

    #[test]
    fn texture_is_reused_between_frames() {
        let ctx = Context::default();
        let clip = rect(0.0, 0.0, 100.0, 100.0);
        let paint = |dark| meshes(&ctx, clip, |p| paint_checkerboard(p, clip, 8.0, dark))[0].texture_id;
        let first = paint(true);
        assert_eq!(first, paint(true));
        assert_ne!(first, paint(false));
    }

    #[test]
    fn degenerate_input_does_not_panic() {
        let clip = rect(0.0, 0.0, 100.0, 100.0);
        let found = meshes(&Context::default(), clip, |p| {
            paint_checkerboard(p, Rect::NOTHING, 8.0, true);
            paint_checkerboard(p, Rect::NAN, 8.0, true);
            paint_checkerboard(p, Rect::EVERYTHING, 8.0, true);
            paint_checkerboard(p, rect(500.0, 500.0, 10.0, 10.0), 8.0, true);
        });
        assert!(found.is_empty());
        for cell in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            let found = meshes(&Context::default(), clip, |p| paint_checkerboard(p, clip, cell, false));
            assert!(found[0].vertices.iter().all(|v| v.uv.is_finite()));
        }
    }

    #[test]
    fn every_background_paints() {
        let ctx = Context::default();
        let clip = rect(0.0, 0.0, 100.0, 100.0);
        for bg in [Background::Theme, Background::Black, Background::White, Background::Checker] {
            let found = meshes(&ctx, clip, |p| paint_canvas_background(p, clip, bg, true));
            assert_eq!(found.len(), usize::from(bg == Background::Checker));
        }
    }
}
