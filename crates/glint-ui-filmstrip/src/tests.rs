use super::*;
use egui::{Context, Event, Modifiers, RawInput};

const W: f32 = 800.0;
const THUMB: f32 = 80.0; // 100 px cells

struct Harness {
    ctx: Context,
    strip: Filmstrip,
    time: f64,
    requested: Vec<usize>,
}

impl Harness {
    fn new() -> Self {
        Self { ctx: Context::default(), strip: Filmstrip::new(), time: 0.0, requested: Vec::new() }
    }

    fn frame(&mut self, count: usize, current: usize, events: Vec<Event>) -> FilmstripResponse {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(W, 200.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let Self { ctx, strip, requested, .. } = self;
        requested.clear();
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                let mut thumb = |i: usize| {
                    requested.push(i);
                    (i % 2 == 0).then_some((TextureId::default(), vec2(160.0, 90.0)))
                };
                out = Some(strip.show(ui, count, current, THUMB, &mut thumb, &|i| format!("{i}.png")));
            });
        });
        out.expect("strip was shown")
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

#[test]
fn visible_range_covers_partial_cells() {
    assert_eq!(visible_range(0.0, 800.0, 100.0, 1000), 0..8);
    assert_eq!(visible_range(50.0, 800.0, 100.0, 1000), 0..9);
    assert_eq!(visible_range(99_200.0, 800.0, 100.0, 1000), 992..1000);
}

#[test]
fn visible_range_edge_cases() {
    assert_eq!(visible_range(0.0, 800.0, 100.0, 0), 0..0);
    assert_eq!(visible_range(0.0, 0.0, 100.0, 5), 0..0);
    assert_eq!(visible_range(0.0, 800.0, 0.0, 5), 0..0);
    assert_eq!(visible_range(0.0, 800.0, 100.0, 1), 0..1);
    assert_eq!(visible_range(0.0, 800.0, 100.0, 3), 0..3);
    assert!(visible_range(1e12, 800.0, 100.0, 5).is_empty());
}

#[test]
fn overscan_is_clamped() {
    assert_eq!(overscan(0..8, 8, 1000), 0..16);
    assert_eq!(overscan(500..508, 8, 1000), 492..516);
    assert_eq!(overscan(992..1000, 8, 1000), 984..1000);
}

#[test]
fn centred_offset_puts_cell_in_the_middle_except_at_the_ends() {
    assert_eq!(centered_offset(500, 800.0, 100.0, 1000), 49_650.0);
    assert_eq!(centered_offset(0, 800.0, 100.0, 1000), 0.0);
    assert_eq!(centered_offset(999, 800.0, 100.0, 1000), 99_200.0);
    assert_eq!(centered_offset(2, 800.0, 100.0, 3), 0.0);
}

#[test]
fn index_at_rejects_points_outside_the_row() {
    assert_eq!(index_at(-1.0, 100.0, 3), None);
    assert_eq!(index_at(0.0, 100.0, 3), Some(0));
    assert_eq!(index_at(299.0, 100.0, 3), Some(2));
    assert_eq!(index_at(300.0, 100.0, 3), None);
}

#[test]
fn contain_keeps_aspect_and_survives_bad_sizes() {
    let slot = Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 80.0));
    let wide = contain(vec2(400.0, 100.0), slot);
    assert_eq!((wide.size(), wide.center()), (vec2(100.0, 25.0), slot.center()));
    assert_eq!(contain(vec2(100.0, 200.0), slot).size(), vec2(40.0, 80.0));
    assert_eq!(contain(Vec2::ZERO, slot), slot);
    assert_eq!(contain(vec2(f32::NAN, 5.0), slot), slot);
}

#[test]
fn height_tolerates_bad_thumb_sizes() {
    assert_eq!(Filmstrip::height(72.0), 72.0 + 2.0 * PAD_Y);
    assert!(Filmstrip::height(f32::NAN).is_finite());
    assert!(Filmstrip::height(-5.0) > 0.0);
}

#[test]
fn smoke_default_input() {
    for count in [0, 1, 100_000] {
        let mut strip = Filmstrip::new();
        let _ = Context::default().run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                strip.show(ui, count, count / 2, 72.0, &mut |_| None, &|i| i.to_string());
            });
        });
    }
}

#[test]
fn empty_and_single() {
    let mut h = Harness::new();
    assert_eq!(h.frame(0, 0, vec![]), FilmstripResponse { clicked: None, visible: 0..0 });
    assert_eq!(h.frame(1, 0, vec![]).visible, 0..1);
    assert_eq!(h.frame(1, 99, vec![]).visible, 0..1);
}

#[test]
fn huge_folder_only_touches_cells_on_screen() {
    let mut h = Harness::new();
    let r = h.frame(100_000, 99_000, vec![]);
    assert!(r.visible.contains(&99_000) && r.visible.len() <= 9 + 2 * OVERSCAN);
    assert!(h.requested.len() <= 9 && h.requested.contains(&99_000));
}

#[test]
fn changing_current_glides_to_centre_without_visiting_the_middle() {
    let mut h = Harness::new();
    h.frame(100_000, 0, vec![]);
    let goal = centered_offset(50_000, W, 100.0, 100_000);
    h.frame(100_000, 50_000, vec![]);
    assert!(h.strip.offset < goal && h.strip.offset >= goal - f64::from(W));
    for _ in 0..120 {
        h.frame(100_000, 50_000, vec![]);
    }
    assert_eq!((h.strip.offset, h.strip.target), (goal, None));
}

#[test]
fn new_file_list_jumps_straight_to_current() {
    let mut h = Harness::new();
    h.frame(1000, 0, vec![]);
    h.frame(900, 450, vec![]);
    assert_eq!((h.strip.offset, h.strip.target), (centered_offset(450, W, 100.0, 900), None));
}

#[test]
fn resizing_keeps_the_middle_cell() {
    let mut strip = Filmstrip::new();
    let old = Layout { count: 1000, current: 500, width: 800.0, cell: 100.0 };
    strip.follow(old);
    strip.follow(Layout { width: 400.0, cell: 50.0, ..old });
    assert_eq!(strip.offset, centered_offset(500, 400.0, 50.0, 1000));
}

#[test]
fn click_returns_the_cell_under_the_pointer() {
    let mut h = Harness::new();
    let p = pos2(250.0, 40.0);
    h.frame(1000, 0, vec![]);
    h.frame(1000, 0, vec![Event::PointerMoved(p)]);
    assert_eq!(h.frame(1000, 0, vec![button(p, true)]).clicked, None);
    assert_eq!(h.frame(1000, 0, vec![button(p, false)]).clicked, Some(2));
    assert_eq!(h.frame(1000, 0, vec![]).clicked, None);
}

#[test]
fn click_beside_a_short_row_is_ignored() {
    let mut h = Harness::new();
    for (x, expected) in [(100.0, None), (400.0, Some(0))] {
        let p = pos2(x, 40.0);
        h.frame(1, 0, vec![Event::PointerMoved(p)]);
        h.frame(1, 0, vec![button(p, true)]);
        assert_eq!(h.frame(1, 0, vec![button(p, false)]).clicked, expected);
    }
}

#[test]
fn dragging_scrolls_and_does_not_click() {
    let mut h = Harness::new();
    let (a, b) = (pos2(600.0, 40.0), pos2(300.0, 40.0));
    h.frame(1000, 0, vec![]);
    h.frame(1000, 0, vec![Event::PointerMoved(a)]);
    h.frame(1000, 0, vec![button(a, true)]);
    h.frame(1000, 0, vec![Event::PointerMoved(b)]);
    assert_eq!(h.frame(1000, 0, vec![button(b, false)]).clicked, None);
    assert_eq!(h.strip.offset, 300.0);
}

#[test]
fn vertical_wheel_scrolls_sideways() {
    let mut h = Harness::new();
    h.frame(1000, 0, vec![]);
    h.frame(1000, 0, vec![Event::PointerMoved(pos2(400.0, 40.0))]);
    let wheel =
        Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -120.0), modifiers: Modifiers::NONE };
    h.frame(1000, 0, vec![wheel]);
    for _ in 0..60 {
        h.frame(1000, 0, vec![]);
    }
    assert!((h.strip.offset - 120.0).abs() < 1.0, "offset {}", h.strip.offset);
}
