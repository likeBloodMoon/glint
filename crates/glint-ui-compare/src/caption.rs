use egui::{pos2, vec2, Align2, Color32, FontId, Mesh, Painter, Rect, Shape, Stroke, Vec2};
use std::f32::consts::{PI, TAU};

const PAD: f32 = 10.0;
const GAP: f32 = 8.0;
const STAR_RADIUS: f32 = 5.5;
const STAR_PITCH: f32 = 13.0;
const MIN_NAME: f32 = 56.0;
const STAR: Color32 = Color32::from_rgb(255, 200, 70);

/// Remembers the shortened name so it is only measured again when the text or the room changes.
#[derive(Default)]
pub struct Caption {
    source: String,
    room: f32,
    ppp: f32,
    shown: String,
}

/// Room for the name, and whether the detail text fits beside it.
pub fn rooms(width: f32, detail: f32, rating: u8) -> (f32, bool) {
    let stars = if rating > 0 { GAP + f32::from(rating.min(5)) * STAR_PITCH } else { 0.0 };
    let alone = (width - 2.0 * PAD - stars).max(0.0);
    let beside = alone - detail - 2.0 * GAP;
    if detail > 0.0 && beside >= MIN_NAME {
        (beside, true)
    } else {
        (alone, false)
    }
}

/// Shorten `text` in the middle until `width` says it fits into `room`, keeping both ends readable.
pub fn elide_middle(text: &str, room: f32, mut width: impl FnMut(&str) -> f32) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let build = |keep: usize| {
        let mut s: String = chars[..keep.div_ceil(2)].iter().collect();
        s.push('…');
        s.extend(&chars[chars.len() - keep / 2..]);
        s
    };
    let (mut fits, mut too_long) = (0, chars.len());
    while too_long - fits > 1 {
        let mid = fits + (too_long - fits) / 2;
        if width(&build(mid)) <= room {
            fits = mid;
        } else {
            too_long = mid;
        }
    }
    if fits == 0 && width("…") > room {
        String::new()
    } else {
        build(fits)
    }
}

impl Caption {
    pub fn paint(&mut self, painter: &Painter, strip: Rect, name: &str, detail: &str, rating: u8) {
        painter.rect_filled(strip, 0.0, Color32::from_black_alpha(160));
        let ppp = painter.pixels_per_point();
        let white = Color32::from_gray(240);
        let detail = (!detail.is_empty())
            .then(|| painter.layout_no_wrap(detail.to_owned(), FontId::proportional(12.0), Color32::from_gray(190)));
        let (room, show_detail) = rooms(strip.width(), detail.as_ref().map_or(0.0, |g| g.size().x), rating);

        let font = FontId::proportional(13.0);
        if self.source != name || self.room != room || self.ppp != ppp {
            let measure = |s: &str| painter.layout_no_wrap(s.to_owned(), font.clone(), white).size().x;
            self.shown = elide_middle(name, room, measure);
            self.source.clear();
            self.source.push_str(name);
            self.room = room;
            self.ppp = ppp;
        }
        let y = strip.center().y;
        let mut x = strip.left() + PAD;
        if !self.shown.is_empty() {
            x = painter.text(pos2(x, y), Align2::LEFT_CENTER, &self.shown, font, white).right();
        }
        if rating > 0 {
            stars(painter, vec2(x + GAP + STAR_RADIUS, y), rating.min(5));
        }
        if let Some(galley) = detail.filter(|_| show_detail) {
            let at = pos2(strip.right() - PAD - galley.size().x, y - galley.size().y * 0.5);
            painter.galley(at, galley, white);
        }
    }
}

fn stars(painter: &Painter, first: Vec2, count: u8) {
    let mut mesh = Mesh::default();
    for i in 0..count {
        let c = first.to_pos2() + vec2(f32::from(i) * STAR_PITCH, 0.0);
        let point = |k: u32| {
            let r = if k % 2 == 0 { STAR_RADIUS } else { STAR_RADIUS * 0.45 };
            c + Vec2::angled(k as f32 * TAU / 10.0 - PI * 0.5) * r
        };
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(c, STAR);
        for k in 0..10 {
            mesh.colored_vertex(point(k), STAR);
            mesh.add_triangle(base, base + 1 + k, base + 1 + (k + 1) % 10);
        }
        // Meshes are not anti-aliased; the outline softens the edges.
        painter.add(Shape::closed_line((0..10).map(point).collect(), Stroke::new(0.6_f32, STAR)));
    }
    painter.add(mesh);
}
