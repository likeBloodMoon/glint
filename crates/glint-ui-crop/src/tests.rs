use super::*;
use crate::geom::{matches_ratio, Drag, Grab};
use egui::{pos2, vec2, CentralPanel, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

const IMG: [u32; 2] = [400, 300];
const SEL: [u32; 4] = [100, 100, 160, 90];
const WIDE: f64 = 16.0 / 9.0;

fn drag(grab: Grab, by: (f64, f64), ratio: Option<f64>) -> [u32; 4] {
    Drag { grab, start: SEL, from: (0.0, 0.0) }.apply(IMG, by, ratio)
}

fn draw(from: (f64, f64), to: (f64, f64), ratio: Option<f64>) -> [u32; 4] {
    Drag { grab: Grab::New, start: SEL, from }.apply(IMG, to, ratio)
}

fn with_rect(image: [u32; 2], rect: [u32; 4]) -> CropState {
    let mut s = CropState::new(image);
    s.set_rect(rect);
    s
}

fn assert_valid(s: &CropState) {
    let ([x, y, w, h], [iw, ih]) = (s.rect(), s.image());
    assert!(w >= 1 && h >= 1 && x + w <= iw && y + h <= ih, "{s:?}");
    if let Some(r) = s.ratio() {
        assert!(matches_ratio(w, h, r), "{s:?} is not {r}");
    }
}

#[test]
fn free_resize_from_every_handle() {
    let by = (10.4, -20.6);
    for (sx, sy, want) in [
        (-1, -1, [110, 79, 150, 111]),
        (0, -1, [100, 79, 160, 111]),
        (1, -1, [100, 79, 170, 111]),
        (1, 0, [100, 100, 170, 90]),
        (1, 1, [100, 100, 170, 69]),
        (0, 1, [100, 100, 160, 69]),
        (-1, 1, [110, 100, 150, 69]),
        (-1, 0, [110, 100, 150, 90]),
    ] {
        assert_eq!(drag(Grab::Resize(sx, sy), by, None), want, "{sx},{sy}");
    }
}

#[test]
fn free_resize_stops_at_borders_and_one_pixel() {
    assert_eq!(drag(Grab::Resize(-1, -1), (-999.0, -999.0), None), [0, 0, 260, 190]);
    assert_eq!(drag(Grab::Resize(1, 1), (999.0, 999.0), None), [100, 100, 300, 200]);
    assert_eq!(drag(Grab::Resize(-1, -1), (999.0, 999.0), None), [259, 189, 1, 1]);
    assert_eq!(drag(Grab::Resize(1, 1), (-999.0, -999.0), None), [100, 100, 1, 1]);
}

#[test]
fn locked_corners_hold_the_opposite_corner() {
    for (sx, sy, want) in [
        (1, 1, [100, 100, 192, 108]),
        (-1, 1, [68, 100, 192, 108]),
        (1, -1, [100, 82, 192, 108]),
        (-1, -1, [68, 82, 192, 108]),
    ] {
        let by = (f64::from(sx) * 32.0, 0.0);
        assert_eq!(drag(Grab::Resize(sx, sy), by, Some(WIDE)), want, "{sx},{sy}");
        let by = (0.0, f64::from(sy) * 18.0);
        assert_eq!(drag(Grab::Resize(sx, sy), by, Some(WIDE)), want, "{sx},{sy} vertically");
    }
}

#[test]
fn locked_edges_hold_the_opposite_edge_centre() {
    assert_eq!(drag(Grab::Resize(1, 0), (32.0, 50.0), Some(WIDE)), [100, 91, 192, 108]);
    assert_eq!(drag(Grab::Resize(-1, 0), (-32.0, 50.0), Some(WIDE)), [68, 91, 192, 108]);
    assert_eq!(drag(Grab::Resize(0, 1), (50.0, 18.0), Some(WIDE)), [84, 100, 192, 108]);
    assert_eq!(drag(Grab::Resize(0, -1), (50.0, -18.0), Some(WIDE)), [84, 82, 192, 108]);
}

#[test]
fn locked_resize_shrinks_to_fit_every_border() {
    assert_eq!(drag(Grab::Resize(1, 1), (999.0, 0.0), Some(WIDE)), [100, 100, 300, 169]);
    assert_eq!(drag(Grab::Resize(-1, -1), (-999.0, 0.0), Some(WIDE)), [0, 44, 260, 146]);
    // Square: the vertical room runs out first.
    let square = |grab, by| Drag { grab, start: [150, 100, 90, 90], from: (0.0, 0.0) }.apply(IMG, by, Some(1.0));
    assert_eq!(square(Grab::Resize(1, 1), (999.0, 999.0)), [150, 100, 200, 200]);
    assert_eq!(square(Grab::Resize(1, -1), (999.0, 0.0)), [150, 0, 190, 190]);
    assert_eq!(square(Grab::Resize(1, 0), (999.0, 0.0)), [150, 20, 250, 250]);
    assert_eq!(square(Grab::Resize(0, 1), (0.0, 999.0)), [95, 100, 200, 200]);
    assert_eq!(square(Grab::Resize(-1, 0), (999.0, 0.0)), [239, 144, 1, 1]);
}

#[test]
fn move_keeps_size_and_stays_inside() {
    assert_eq!(drag(Grab::Move, (5.4, -5.6), None), [105, 94, 160, 90]);
    assert_eq!(drag(Grab::Move, (-999.0, -999.0), None), [0, 0, 160, 90]);
    assert_eq!(drag(Grab::Move, (999.0, 999.0), Some(WIDE)), [240, 210, 160, 90]);
    assert_eq!(drag(Grab::Move, (f64::NAN, f64::INFINITY), None), [100, 210, 160, 90]);
}

#[test]
fn new_selection_in_all_directions() {
    let from = (200.0, 150.0);
    for (to, free, locked) in [
        ((280.0, 180.0), [200, 150, 80, 30], [200, 150, 80, 80]),
        ((120.0, 180.0), [120, 150, 80, 30], [120, 150, 80, 80]),
        ((280.0, 120.0), [200, 120, 80, 30], [200, 70, 80, 80]),
        ((120.0, 120.0), [120, 120, 80, 30], [120, 70, 80, 80]),
    ] {
        assert_eq!(draw(from, to, None), free);
        assert_eq!(draw(from, to, Some(1.0)), locked);
    }
    assert_eq!(draw(from, (999.0, 999.0), None), [200, 150, 200, 150]);
    assert_eq!(draw(from, (999.0, 999.0), Some(1.0)), [200, 150, 150, 150]);
    assert_eq!(draw((400.0, 300.0), (400.0, 300.0), None), [399, 299, 1, 1]);
    assert_eq!(draw((400.0, 300.0), (450.0, 350.0), Some(1.0)), [350, 250, 50, 50]);
}

#[test]
fn set_aspect_fits_inside_the_selection() {
    let fit = |rect, aspect| {
        let mut s = with_rect(IMG, rect);
        s.set_aspect(aspect);
        assert_valid(&s);
        s.rect()
    };
    let (wide, tall, whole) = ([50, 100, 200, 50], [100, 20, 50, 200], [0, 0, 400, 300]);
    assert_eq!(fit(wide, Aspect::Ratio(1, 1)), [125, 100, 50, 50]);
    assert_eq!(fit(tall, Aspect::Ratio(1, 1)), [100, 95, 50, 50]);
    assert_eq!(fit(whole, Aspect::Ratio(1, 1)), [50, 0, 300, 300]);
    assert_eq!(fit(wide, Aspect::Ratio(16, 9)), [105, 100, 89, 50]);
    assert_eq!(fit(tall, Aspect::Ratio(16, 9)), [100, 106, 50, 28]);
    assert_eq!(fit(whole, Aspect::Ratio(16, 9)), [0, 37, 400, 225]);
    assert_eq!(fit(wide, Aspect::Original), [116, 100, 67, 50]);
    assert_eq!(fit(tall, Aspect::Original), [100, 101, 50, 38]);
    assert_eq!(fit(whole, Aspect::Original), whole);
    assert_eq!(fit(wide, Aspect::Free), wide);
    assert_eq!(fit(wide, Aspect::Ratio(0, 5)), wide);
}

#[test]
fn set_rect_clamps_and_honours_the_aspect() {
    let mut s = CropState::new(IMG);
    s.set_rect([390, 290, 50, 40]);
    assert_eq!(s.rect(), [350, 260, 50, 40]);
    s.set_rect([u32::MAX, 0, 0, u32::MAX]);
    assert_eq!(s.rect(), [399, 0, 1, 300]);
    s.set_aspect(Aspect::Ratio(1, 1));
    s.set_rect([10, 10, 100, 60]);
    assert_eq!(s.rect(), [30, 10, 60, 60]);
}

#[test]
fn swap_orientation_turns_ratio_and_selection() {
    let mut s = CropState::new([600, 400]);
    s.set_aspect(Aspect::Ratio(3, 2));
    assert!(s.is_whole_image());
    s.swap_orientation();
    assert_eq!((s.aspect(), s.rect()), (Aspect::Ratio(2, 3), [166, 0, 267, 400]));
    s.swap_orientation();
    assert_eq!((s.aspect(), s.is_whole_image()), (Aspect::Ratio(3, 2), true));

    s.set_rect([100, 100, 150, 100]);
    s.swap_orientation();
    assert_eq!(s.rect(), [125, 75, 100, 150]);

    let mut free = with_rect(IMG, SEL);
    free.swap_orientation();
    assert_eq!((free.aspect(), free.rect()), (Aspect::Free, [135, 65, 90, 160]));
    free.swap_orientation();
    assert_eq!(free.rect(), SEL);
    free.reset();
    free.swap_orientation();
    assert_eq!(free.rect(), [87, 0, 225, 300]);

    let mut original = CropState::new(IMG);
    original.set_aspect(Aspect::Original);
    original.swap_orientation();
    assert_eq!((original.aspect(), original.rect()), (Aspect::Original, [87, 0, 225, 300]));
    original.set_rect([0, 0, 200, 200]);
    assert_eq!(original.rect(), [25, 0, 150, 200]);
    original.reset();
    assert!(original.is_whole_image());
}

#[test]
fn reset_keeps_the_aspect() {
    let mut s = CropState::new(IMG);
    s.set_aspect(Aspect::Ratio(1, 1));
    s.set_rect([0, 0, 10, 10]);
    s.reset();
    assert_eq!((s.aspect(), s.rect()), (Aspect::Ratio(1, 1), [50, 0, 300, 300]));
}

#[test]
fn typed_sizes_respect_lock_and_bounds() {
    let mut s = with_rect(IMG, SEL);
    s.set_width(350);
    assert_eq!(s.rect(), [50, 100, 350, 90]);
    s.set_height(120);
    assert_eq!(s.rect(), [50, 100, 350, 120]);
    s.set_aspect(Aspect::Ratio(3, 2));
    s.set_height(200);
    assert_eq!(s.rect()[2..], [300, 200]);
    s.set_width(400);
    assert_eq!(s.rect(), [0, 33, 400, 267]);
    s.set_height(300);
    assert_eq!(s.rect(), [0, 33, 400, 267]);
}

#[test]
fn invariants_hold_for_random_drags() {
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for image in [[1, 1], [1, 5000], [5000, 1], [2, 3], [7, 5], IMG, [6000, 4000], [30000, 11]] {
        for (_, aspect) in PRESETS {
            let mut s = CropState::new(image);
            s.set_aspect(*aspect);
            assert_valid(&s);
            for step in 0..400 {
                let mut point = || {
                    let mut axis = |n: u32| rnd(u64::from(n) * 30 + 40) as f64 / 10.0 - f64::from(n);
                    (axis(image[0]), axis(image[1]))
                };
                let (from, to) = (point(), point());
                let grab = match rnd(11) {
                    0 => Grab::Move,
                    1 | 2 => Grab::New,
                    n => [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]
                        .get(n as usize - 3)
                        .map_or(Grab::Move, |&(x, y)| Grab::Resize(x, y)),
                };
                s.rect = Drag { grab, start: s.rect, from }.apply(image, to, s.ratio());
                assert_valid(&s);
                match step % 20 {
                    3 => s.swap_orientation(),
                    7 => s.set_width(rnd(7000) as u32),
                    11 => s.set_height(rnd(7000) as u32),
                    13 => s.set_rect([rnd(7000) as u32, rnd(7000) as u32, rnd(7000) as u32, rnd(7000) as u32]),
                    17 => s.reset(),
                    _ => {}
                }
                assert_valid(&s);
            }
        }
    }
}

struct Rig {
    ctx: Context,
    size: egui::Vec2,
    time: f64,
    texts: Vec<(String, Rect)>,
    cursor: egui::CursorIcon,
    leftover: Vec<Event>,
}

impl Rig {
    fn new(w: f32, h: f32) -> Self {
        Self {
            ctx: Context::default(),
            size: vec2(w, h),
            time: 0.0,
            texts: Vec::new(),
            cursor: Default::default(),
            leftover: Vec::new(),
        }
    }

    fn frame(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
        mut add: impl FnMut(&mut egui::Ui) -> CropResponse,
    ) -> CropResponse {
        self.time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            modifiers,
            events,
            ..Default::default()
        };
        let mut out = CropResponse::default();
        let full = self.ctx.run(input, |ctx| {
            CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| out = add(ui));
            self.leftover = ctx.input(|i| i.events.clone());
        });
        self.cursor = full.platform_output.cursor_icon;
        self.texts = full
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) if !t.galley.text().is_empty() => {
                    Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect();
        out
    }

    fn overlay(&mut self, s: &mut CropState, events: Vec<Event>) -> CropResponse {
        self.overlay_with(s, events, Modifiers::NONE)
    }

    /// The image is drawn at 1:1 with its corner at (50, 50).
    fn overlay_with(&mut self, s: &mut CropState, events: Vec<Event>, modifiers: Modifiers) -> CropResponse {
        let on_screen = Rect::from_min_size(pos2(50.0, 50.0), vec2(s.image()[0] as f32, s.image()[1] as f32));
        self.frame(events, modifiers, |ui| overlay(ui, ui.max_rect(), on_screen, s))
    }

    fn bar(&mut self, s: &mut CropState, events: Vec<Event>) -> CropResponse {
        self.frame(events, Modifiers::NONE, |ui| bar(ui, s))
    }

    fn drag(&mut self, s: &mut CropState, from: Pos2, to: Pos2, modifiers: Modifiers) -> CropResponse {
        self.overlay_with(s, vec![Event::PointerMoved(from)], modifiers);
        self.overlay_with(s, vec![button(from, true)], modifiers);
        let moved = self.overlay_with(s, vec![Event::PointerMoved(to)], modifiers);
        self.overlay_with(s, vec![button(to, false)], modifiers);
        moved
    }

    fn click_bar(&mut self, s: &mut CropState, text: &str) -> CropResponse {
        let pos = self.texts.iter().find(|(t, _)| t == text).unwrap_or_else(|| panic!("no {text:?}")).1.center();
        self.bar(s, vec![Event::PointerMoved(pos)]);
        self.bar(s, vec![button(pos, true)]);
        self.bar(s, vec![button(pos, false)])
    }

    fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|(t, _)| t == text)
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn key_with(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn key(key: Key) -> Event {
    key_with(key, Modifiers::NONE)
}

#[test]
fn overlay_survives_any_geometry() {
    for size in [[1.0, 1.0], [200.0, 100.0], [1920.0, 1080.0]] {
        let canvas = Rect::from_min_size(Pos2::ZERO, size.into());
        for shown in [
            canvas,
            canvas.shrink(20.0),
            canvas.expand(5000.0),
            canvas.translate(vec2(9000.0, 0.0)),
            Rect::from_min_size(Pos2::ZERO, egui::Vec2::ZERO),
            Rect::NOTHING,
            Rect::EVERYTHING,
            Rect::NAN,
        ] {
            for image in [[0, 0], [1, 1], [6000, 4000], [1, 9000]] {
                let mut rig = Rig::new(size[0], size[1]);
                let mut s = CropState::new(image);
                for events in [vec![], vec![Event::PointerMoved(canvas.center())], vec![button(canvas.center(), true)]] {
                    let out = rig.frame(events, Modifiers::NONE, |ui| overlay(ui, canvas, shown, &mut s));
                    assert_eq!(out, CropResponse::default());
                }
                rig.frame(vec![Event::PointerMoved(pos2(0.0, 0.0))], Modifiers::NONE, |ui| {
                    overlay(ui, canvas, shown, &mut s)
                });
                assert_valid(&s);
            }
        }
    }
}

#[test]
fn dragging_resizes_moves_and_draws() {
    let mut rig = Rig::new(500.0, 400.0);
    let mut s = CropState::new(IMG);
    let none = Modifiers::NONE;
    // Grabbed 2 points off the corner: the offset must not leak into the result.
    assert!(rig.drag(&mut s, pos2(52.0, 52.0), pos2(152.0, 102.0), none).changed);
    assert_eq!(s.rect(), [100, 50, 300, 250]);
    rig.drag(&mut s, pos2(450.0, 200.0), pos2(400.0, 230.0), none);
    assert_eq!(s.rect(), [100, 50, 250, 250]);
    rig.drag(&mut s, pos2(250.0, 200.0), pos2(260.0, 180.0), none);
    assert_eq!(s.rect(), [110, 30, 250, 250]);
    rig.drag(&mut s, pos2(60.0, 70.0), pos2(120.0, 110.0), none);
    assert_eq!(s.rect(), [10, 20, 60, 40]);
    rig.drag(&mut s, pos2(20.0, 20.0), pos2(120.0, 110.0), none);
    assert_eq!(s.rect(), [10, 20, 60, 40], "drags starting off the image are ignored");
    rig.drag(&mut s, pos2(120.0, 110.0), pos2(180.0, 110.0), Modifiers::SHIFT);
    assert_eq!(s.rect(), [10, 20, 120, 80], "shift keeps the ratio");
    assert!(rig.has("120 x 80"));
    assert!(s.drag.is_none());
}

#[test]
fn cursor_follows_the_handle_under_the_pointer() {
    use egui::CursorIcon::*;
    let mut rig = Rig::new(500.0, 400.0);
    let mut s = with_rect(IMG, SEL);
    rig.overlay(&mut s, vec![]);
    for (p, icon) in [
        ((150.0, 150.0), ResizeNwSe),
        ((318.0, 233.0), ResizeNwSe),
        ((310.0, 150.0), ResizeNeSw),
        ((230.0, 145.0), ResizeVertical),
        ((150.0, 195.0), ResizeHorizontal),
        ((230.0, 195.0), Grab),
        ((70.0, 70.0), Crosshair),
        ((10.0, 10.0), Default),
    ] {
        rig.overlay(&mut s, vec![Event::PointerMoved(p.into())]);
        rig.overlay(&mut s, vec![]);
        assert_eq!(rig.cursor, icon, "{p:?}");
    }
}

#[test]
fn keys_nudge_apply_cancel_and_are_consumed() {
    let mut rig = Rig::new(500.0, 400.0);
    let mut s = with_rect(IMG, SEL);
    rig.overlay(&mut s, vec![]);
    let out = rig.overlay(&mut s, vec![key(Key::ArrowRight), key(Key::ArrowUp)]);
    assert_eq!((out.changed, s.rect()), (true, [101, 99, 160, 90]));
    assert!(rig.leftover.is_empty());
    let shift = Modifiers::SHIFT;
    rig.overlay_with(&mut s, vec![key_with(Key::ArrowDown, shift)], shift);
    assert_eq!(s.rect(), [101, 109, 160, 90]);
    let apply = CropResponse { apply: true, ..Default::default() };
    assert_eq!(rig.overlay(&mut s, vec![key(Key::Enter)]), apply);
    assert!(rig.leftover.is_empty());
    let cancel = CropResponse { cancel: true, ..Default::default() };
    assert_eq!(rig.overlay(&mut s, vec![key(Key::Escape)]), cancel);
    assert!(rig.leftover.is_empty());
    rig.overlay(&mut s, vec![key(Key::Delete)]);
    assert_eq!(rig.leftover.len(), 1);
}

#[test]
fn double_click_applies_only_inside() {
    let mut rig = Rig::new(500.0, 400.0);
    let mut s = with_rect(IMG, SEL);
    for (p, want) in [(pos2(230.0, 195.0), true), (pos2(70.0, 70.0), false)] {
        rig.time += 5.0;
        rig.overlay(&mut s, vec![Event::PointerMoved(p)]);
        let mut applied = false;
        for pressed in [true, false, true, false] {
            applied |= rig.overlay(&mut s, vec![button(p, pressed)]).apply;
        }
        assert_eq!(applied, want);
    }
    assert_eq!(s.rect(), SEL);
}

#[test]
fn keys_that_end_a_text_edit_do_not_reach_the_crop() {
    for overlay_first in [false, true] {
        for end in [Key::Enter, Key::Escape] {
            let mut rig = Rig::new(900.0, 400.0);
            let mut s = with_rect(IMG, SEL);
            let mut run = |rig: &mut Rig, events| {
                rig.frame(events, Modifiers::NONE, |ui| {
                    let shown = Rect::from_min_size(pos2(50.0, 80.0), vec2(400.0, 300.0));
                    let canvas = Rect::from_min_max(pos2(0.0, 60.0), pos2(900.0, 400.0));
                    let a = overlay_first.then(|| overlay(ui, canvas, shown, &mut s));
                    let b = bar(ui, &mut s);
                    let c = a.unwrap_or_else(|| overlay(ui, canvas, shown, &mut s));
                    CropResponse { changed: false, apply: b.apply || c.apply, cancel: b.cancel || c.cancel }
                })
            };
            run(&mut rig, vec![]);
            let field = rig.texts.iter().find(|(t, _)| t == "W 160").expect("width field").1.center();
            run(&mut rig, vec![Event::PointerMoved(field)]);
            run(&mut rig, vec![button(field, true)]);
            run(&mut rig, vec![button(field, false)]);
            run(&mut rig, vec![]);
            run(&mut rig, vec![Event::Text("200".into()), key(Key::ArrowLeft)]);
            assert_eq!(run(&mut rig, vec![key(end)]), CropResponse::default(), "{overlay_first} {end:?}");
            run(&mut rig, vec![]);
            let again = run(&mut rig, vec![key(end)]);
            assert!(again.apply || again.cancel);
            assert_eq!(s.rect()[2], if end == Key::Enter { 200 } else { 160 });
        }
    }
}

#[test]
fn bar_fits_every_width_in_both_themes() {
    for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
        for width in [130.0, 200.0, 320.0, 420.0, 520.0, 619.0, 700.0, 900.0, 1600.0] {
            for aspect in [Aspect::Free, Aspect::Ratio(3, 4), Aspect::Ratio(16, 9)] {
                let mut rig = Rig::new(width, BAR_HEIGHT);
                rig.ctx.set_visuals(visuals.clone());
                let mut s = CropState::new([12000, 9000]);
                s.set_aspect(aspect);
                rig.bar(&mut s, vec![]);
                assert_eq!(rig.bar(&mut s, vec![]), CropResponse::default());
                let mut rects: Vec<_> = rig.texts.iter().map(|(_, r)| *r).collect();
                rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
                assert!(rects.windows(2).all(|w| w[0].right() < w[1].left()), "{width}: {:?}", rig.texts);
                assert!(rects.iter().all(|r| r.left() >= 0.0 && r.right() <= width));
                assert!(rig.has("Cancel") && rig.has("Apply"));
                let fields = rig.texts.iter().any(|(t, _)| t.starts_with("W "));
                assert_eq!(fields, width >= 700.0, "{width}");
                assert!(!fields || PRESETS.len() + 5 == rig.texts.len());
                assert!(aspect != Aspect::Ratio(3, 4) || width < 200.0 || rig.has("3:4"));
            }
        }
    }
}

#[test]
fn bar_buttons_work_without_taking_focus() {
    let mut rig = Rig::new(900.0, BAR_HEIGHT);
    let mut s = CropState::new(IMG);
    rig.bar(&mut s, vec![]);
    assert!(!rig.click_bar(&mut s, "Apply").apply, "disabled for the whole image");
    assert!(rig.click_bar(&mut s, "1:1").changed);
    assert_eq!(s.rect(), [50, 0, 300, 300]);
    assert!(rig.click_bar(&mut s, "Apply").apply);
    assert!(rig.click_bar(&mut s, "Cancel").cancel);
    s.set_rect([0, 0, 50, 50]);
    assert!(rig.click_bar(&mut s, "Reset").changed);
    assert_eq!(s.rect(), [50, 0, 300, 300]);
    assert!(rig.ctx.memory(|m| m.focused().is_none()));
}
