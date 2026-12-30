use super::*;
use egui::{Context, MouseWheelUnit, RawInput};

const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: true };
const SHIFT: Modifiers = Modifiers::SHIFT;
const NONE: Modifiers = Modifiers::NONE;
// 120 px cells: 6 columns in 800 - 12 px, rows 124 px apart.
const CELL: f32 = 120.0;

struct Harness {
    ctx: Context,
    gallery: Gallery,
    time: f64,
    size: Vec2,
    cell: f32,
    thumbs: Vec<usize>,
    left_for_app: Vec<Key>,
}

impl Harness {
    fn new() -> Self {
        Self {
            ctx: Context::default(),
            gallery: Gallery::new(),
            time: 0.0,
            size: vec2(800.0, 600.0),
            cell: CELL,
            thumbs: Vec::new(),
            left_for_app: Vec::new(),
        }
    }

    fn frame(&mut self, count: usize, current: usize, modifiers: Modifiers, events: Vec<Event>) -> GalleryResponse {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            modifiers,
            events,
            ..Default::default()
        };
        let Self { ctx, gallery, cell, thumbs, left_for_app, .. } = self;
        thumbs.clear();
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                let mut thumb = |i: usize| {
                    thumbs.push(i);
                    (i % 2 == 0).then_some((TextureId::default(), vec2(160.0, 90.0)))
                };
                let label = |i: usize| format!("holiday in the mountains {i}.jpeg");
                out = Some(gallery.show(ui, count, current, *cell, &mut thumb, &label));
                *left_for_app = ui.input(|i| {
                    let pressed = |e: &Event| match e {
                        Event::Key { key, pressed: true, .. } => Some(*key),
                        _ => None,
                    };
                    i.events.iter().filter_map(pressed).collect()
                });
            });
        });
        out.expect("gallery was shown")
    }

    fn key(&mut self, count: usize, key: Key, modifiers: Modifiers) -> GalleryResponse {
        let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
        self.frame(count, 0, modifiers, vec![event(true), event(false)])
    }

    fn click(&mut self, count: usize, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> GalleryResponse {
        let event = |pressed| Event::PointerButton { pos, button, pressed, modifiers };
        self.frame(count, 0, modifiers, vec![Event::PointerMoved(pos)]);
        self.frame(count, 0, modifiers, vec![event(true)]);
        self.frame(count, 0, modifiers, vec![event(false)])
    }

    fn center(&self, index: usize) -> Pos2 {
        self.gallery.grid.expect("shown").cell_rect(index, self.gallery.offset).center()
    }

    fn wheel(&mut self, count: usize, modifiers: Modifiers, y: f32) -> f32 {
        let event = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, y), modifiers };
        self.frame(count, 0, NONE, vec![Event::PointerMoved(pos2(300.0, 300.0))]);
        let mut delta = self.frame(count, 0, modifiers, vec![event]).cell_size_delta;
        for _ in 0..30 {
            delta += self.frame(count, 0, modifiers, vec![]).cell_size_delta;
        }
        delta
    }
}

fn grid(count: usize) -> Grid {
    Grid::new(count, 788.0, 600.0, CELL)
}

fn gallery(count: usize) -> Gallery {
    let mut g = Gallery::new();
    g.sync(grid(count), 0);
    g
}

#[test]
fn columns_for_a_width() {
    assert_eq!(layout::columns(788.0, CELL), 6);
    assert_eq!(layout::columns(260.0, CELL), 2);
    assert_eq!(layout::columns(259.0, CELL), 1);
    assert_eq!(layout::columns(50.0, CELL), 1);
    assert_eq!(layout::columns(0.0, CELL), 1);
}

#[test]
fn narrow_viewport_shrinks_the_cell() {
    let g = Grid::new(5, 60.0, 300.0, CELL);
    assert_eq!((g.columns, g.cell, g.left()), (1, 60.0, 0.0));
    assert_eq!(Grid::new(5, 0.0, 0.0, CELL).visible(0.0, 2), 0..0);
}

#[test]
fn rows_and_visible_range() {
    assert_eq!((grid(0).rows(), grid(1).rows(), grid(6).rows(), grid(7).rows()), (0, 1, 1, 2));
    assert_eq!(grid(0).visible(0.0, 2), 0..0);
    assert_eq!(grid(1).visible(0.0, 2), 0..1);
    let g = grid(1000);
    assert_eq!(g.pitch(), 124.0);
    assert_eq!((g.row_of(5), g.row_of(6)), (0, 1));
    assert_eq!(g.visible_rows(0.0), 0..5);
    assert_eq!(g.visible_rows(1240.0), 9..15);
    assert_eq!(g.visible(1240.0, 2), 42..102);
    assert_eq!(g.visible(g.max_offset(), 2).end, 1000);
    assert!(g.visible(1e12, 2).is_empty());
}

#[test]
fn index_at_inverts_cell_rect_and_ignores_gaps() {
    let g = grid(8);
    for i in 0..8 {
        assert_eq!(g.index_at(g.cell_rect(i, 30.0).center(), 30.0), Some(i));
    }
    let first = g.cell_rect(0, 0.0);
    assert_eq!(g.index_at(first.right_center() + vec2(5.0, 0.0), 0.0), None);
    assert_eq!(g.index_at(first.center_bottom() + vec2(0.0, 5.0), 0.0), None);
    assert_eq!(g.index_at(g.cell_rect(7, 0.0).center() + vec2(130.0, 0.0), 0.0), None);
    assert_eq!(g.index_at(pos2(-5.0, 50.0), 0.0), None);
}

#[test]
fn next_focus_wraps_and_stops_at_the_ends() {
    let g = grid(20); // 6 6 6 2
    let go = |from, nav| g.next_focus(from, nav);
    assert_eq!((go(6, Nav::Left), go(5, Nav::Right)), (5, 6));
    assert_eq!((go(0, Nav::Left), go(19, Nav::Right)), (0, 19));
    assert_eq!((go(3, Nav::Up), go(9, Nav::Up), go(3, Nav::Down)), (3, 3, 9));
    assert_eq!((go(13, Nav::Down), go(16, Nav::Down), go(18, Nav::Down)), (19, 19, 18));
    assert_eq!((go(9, Nav::Home), go(9, Nav::End)), (0, 19));
    let big = grid(1000);
    assert_eq!((big.next_focus(1, Nav::PageDown), big.next_focus(50, Nav::PageUp)), (25, 26));
    assert_eq!((big.next_focus(10, Nav::PageUp), big.next_focus(999, Nav::PageDown)), (4, 999));
}

#[test]
fn next_focus_in_tiny_grids() {
    use Nav::*;
    for nav in [Left, Right, Up, Down, Home, End, PageUp, PageDown] {
        assert_eq!(grid(0).next_focus(0, nav), 0);
        assert_eq!(grid(1).next_focus(0, nav), 0);
    }
    let column = Grid::new(3, 50.0, 40.0, CELL);
    assert_eq!((column.next_focus(1, Up), column.next_focus(1, Down), column.next_focus(1, PageDown)), (0, 2, 2));
}

#[test]
fn reveal_scrolls_as_little_as_possible() {
    let g = grid(1000);
    assert_eq!(g.reveal(7, 0.0), 0.0);
    assert_eq!(g.reveal(24, 0.0), 30.0);
    assert_eq!(g.reveal(0, 500.0), 0.0);
    assert_eq!(g.reveal(12, 500.0), 248.0);
    assert_eq!(g.reveal(999, 0.0), g.max_offset());
}

#[test]
fn selection_ranges_merge_and_split() {
    let mut s = Selection::default();
    for i in [5, 1, 3, 2, 9] {
        s.toggle(i);
    }
    assert_eq!(s.to_vec(), [1, 2, 3, 5, 9]);
    assert!(s.add(3..8));
    assert!(!s.add(4..6));
    assert_eq!(s.to_vec(), [1, 2, 3, 4, 5, 6, 7, 9]);
    s.toggle(4);
    s.toggle(1);
    assert_eq!(s.to_vec(), [2, 3, 5, 6, 7, 9]);
    assert!(s.contains(5) && !s.contains(4) && !s.contains(8) && !s.contains(10));
    assert!(s.truncate(6));
    assert_eq!(s.to_vec(), [2, 3, 5]);
    assert!(!s.truncate(6));
}

#[test]
fn selection_matches_a_plain_set() {
    let mut s = Selection::default();
    let mut model = std::collections::BTreeSet::new();
    let mut seed = 7_usize;
    for _ in 0..2000 {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        let (a, b) = ((seed >> 8) % 40, (seed >> 16) % 5);
        if seed >> 30 == 0 {
            s.toggle(a);
            if !model.remove(&a) {
                model.insert(a);
            }
        } else {
            let before = model.len();
            model.extend(a..a + b);
            assert_eq!(s.add(a..a + b), model.len() != before);
        }
        if model.len() > 30 {
            s.clear();
            model.clear();
        }
        assert_eq!(s.to_vec(), model.iter().copied().collect::<Vec<_>>());
    }
}

#[test]
fn click_sequences() {
    let mut g = gallery(100);
    assert!(g.selection().is_empty());
    assert_eq!(g.targets(), [0]);
    assert!(g.click(5, false, false));
    assert!(!g.click(5, false, false));
    g.click(8, false, true);
    assert_eq!(g.selection(), [5, 6, 7, 8]);
    g.click(3, false, true);
    assert_eq!((g.selection(), g.focus), (vec![3, 4, 5], 3));
    g.click(10, true, false);
    g.click(12, true, true);
    assert_eq!(g.selection(), [3, 4, 5, 10, 11, 12]);
    g.click(4, true, false);
    assert_eq!(g.selection(), [3, 5, 10, 11, 12]);
    g.click(20, false, false);
    assert_eq!(g.targets(), [20]);
}

#[test]
fn moving_on_from_a_plain_click_drops_it_but_keeps_a_built_selection() {
    let mut g = gallery(100);
    let grid = grid(100);
    g.click(5, false, false);
    assert!(g.run(Command::Move(Nav::Right, false), &grid));
    assert_eq!((g.selection(), g.targets()), (vec![], vec![6]));
    g.run(Command::Toggle, &grid);
    g.run(Command::Move(Nav::Right, false), &grid);
    g.run(Command::Move(Nav::Right, false), &grid);
    g.run(Command::Toggle, &grid);
    assert_eq!(g.selection(), [6, 8]);
    g.run(Command::Move(Nav::Down, true), &grid);
    assert_eq!(g.selection(), (8..=14).collect::<Vec<_>>());
}

#[test]
fn secondary_click_keeps_a_selection_it_is_part_of() {
    let mut g = gallery(100);
    g.click(5, false, false);
    g.click(8, false, true);
    assert!(!g.secondary_click(6));
    assert_eq!((g.selection().len(), g.focus), (4, 6));
    assert!(g.secondary_click(20));
    assert_eq!((g.selection(), g.focus), (vec![20], 20));
}

#[test]
fn retain_follows_removals() {
    let mut g = gallery(10);
    g.click(2, false, false);
    g.click(5, false, true);
    g.retain(8, &|i| match i {
        3 | 5 => None,
        i => Some(i - usize::from(i > 3) - usize::from(i > 5)),
    });
    assert_eq!((g.selection(), g.focus), (vec![2, 3], 4));
    g.retain(0, &|_| None);
    assert_eq!((g.selection(), g.targets(), g.focus), (vec![], vec![], 0));
}

#[test]
fn retain_falls_back_to_the_previous_file_at_the_end() {
    let mut g = gallery(10);
    g.click(9, false, false);
    g.retain(8, &|i| (i < 8).then_some(i));
    assert_eq!((g.targets(), g.focus), (vec![7], 7));
}

#[test]
fn retain_follows_reorders_and_the_current_image() {
    let mut g = gallery(10);
    g.click(1, false, false);
    g.click(3, true, false);
    g.retain(10, &|i| Some(9 - i));
    assert_eq!((g.selection(), g.focus), (vec![6, 8], 6));
    g.sync(grid(10), 9);
    assert_eq!(g.focus, 6, "current only moved along with the list");
    g.retain(5, &Some);
    assert!(g.selection().iter().all(|&i| i < 5) && g.focus < 5);
}

#[test]
fn elide_keeps_both_ends() {
    let one = |_| 1.0;
    assert_eq!(elide("short.png", 9.0, one), None);
    assert_eq!(elide("a very long name.png", 9.0, one).as_deref(), Some("a ve\u{2026}.png"));
    assert_eq!(elide("abc", 0.0, one).as_deref(), Some("\u{2026}"));
    assert_eq!(elide("", 0.0, one), None);
    assert_eq!(elide("árvíztűrő", 4.0, one).as_deref(), Some("á\u{2026}rő"));
}

#[test]
fn smoke_at_many_sizes() {
    for count in [0, 1, 7, 100_000] {
        for size in [vec2(800.0, 600.0), vec2(1920.0, 1080.0), vec2(90.0, 70.0), vec2(5.0, 5.0), vec2(300.0, 2.0)] {
            for cell in [MIN_CELL, MAX_CELL, 0.0, f32::NAN, f32::INFINITY] {
                let mut h = Harness { size, cell, ..Harness::new() };
                for current in [0, count / 2, count] {
                    let out = h.frame(count, current, NONE, vec![]);
                    assert!(out.visible.end <= count && out.focus <= count.saturating_sub(1));
                    assert!(h.thumbs.len() <= 400, "{} thumbs requested", h.thumbs.len());
                    assert!(h.thumbs.iter().all(|i| out.visible.contains(i)));
                    if count > 0 && size.y > 100.0 {
                        assert!(h.thumbs.contains(&out.focus));
                    }
                }
            }
        }
    }
}

#[test]
fn arrows_move_focus_and_scroll_it_into_view() {
    let mut h = Harness::new();
    assert_eq!(h.frame(1000, 0, NONE, vec![]).focus, 0);
    assert_eq!(h.key(1000, Key::ArrowRight, NONE).focus, 1);
    assert_eq!(h.key(1000, Key::ArrowDown, NONE).focus, 7);
    assert_eq!(h.key(1000, Key::ArrowLeft, NONE).focus, 6);
    assert_eq!(h.key(1000, Key::ArrowUp, NONE).focus, 0);
    assert!(h.left_for_app.is_empty());
    assert_eq!(h.key(1000, Key::End, NONE).focus, 999);
    assert!(h.thumbs.contains(&999), "scrolled in the same frame");
    assert_eq!(h.key(1000, Key::Home, NONE).focus, 0);
    assert_eq!(h.key(1000, Key::ArrowRight, CTRL).focus, 0);
    assert_eq!(h.left_for_app, [Key::ArrowRight]);
}

#[test]
fn enter_opens_the_focused_cell() {
    let mut h = Harness::new();
    h.frame(100, 0, NONE, vec![]);
    h.key(100, Key::ArrowRight, NONE);
    assert_eq!(h.key(100, Key::Enter, NONE).open, Some(1));
    assert!(h.left_for_app.is_empty());
    assert_eq!(h.key(0, Key::Enter, NONE).open, None);
}

#[test]
fn select_all_then_escape_then_escape_for_the_app() {
    let mut h = Harness::new();
    h.frame(100_000, 0, NONE, vec![]);
    assert!(h.key(100_000, Key::A, CTRL).selection_changed);
    assert_eq!(h.gallery.selection().len(), 100_000);
    assert!(h.key(100_000, Key::Escape, NONE).selection_changed);
    assert!(h.gallery.selection().is_empty() && h.left_for_app.is_empty());
    assert!(!h.key(100_000, Key::Escape, NONE).selection_changed);
    assert_eq!(h.left_for_app, [Key::Escape]);
}

#[test]
fn shift_arrows_and_space_select() {
    let mut h = Harness::new();
    h.frame(100, 0, NONE, vec![]);
    h.key(100, Key::ArrowRight, SHIFT);
    h.key(100, Key::ArrowRight, SHIFT);
    assert_eq!(h.gallery.selection(), [0, 1, 2]);
    h.key(100, Key::ArrowLeft, SHIFT);
    assert_eq!(h.gallery.selection(), [0, 1]);
    h.key(100, Key::Space, NONE);
    assert_eq!(h.gallery.selection(), [0]);
}

#[test]
fn keys_are_left_alone_while_a_text_field_has_focus() {
    let mut h = Harness::new();
    h.frame(100, 0, NONE, vec![]);
    let id = egui::Id::new("text");
    let ctx = h.ctx.clone();
    let press = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: NONE };
    let _ = ctx.run(RawInput { events: vec![press], ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut text = String::new();
            ui.add(egui::TextEdit::multiline(&mut text).id(id)).request_focus();
            let out = h.gallery.show(ui, 100, 0, CELL, &mut |_| None, &|i| i.to_string());
            assert_eq!(out.open, None);
        });
    });
}

#[test]
fn mouse_clicks_select_and_double_click_opens() {
    let mut h = Harness::new();
    h.frame(100, 0, NONE, vec![]);
    let (three, four) = (h.center(3), h.center(4));
    let first = h.click(100, three, PointerButton::Primary, NONE);
    assert_eq!((first.open, first.focus, first.selection_changed), (None, 3, true));
    let second = h.click(100, three, PointerButton::Primary, NONE);
    assert_eq!(second.open, Some(3));
    h.time += 2.0;
    h.click(100, three, PointerButton::Primary, NONE);
    let other = h.click(100, four, PointerButton::Primary, NONE);
    assert_eq!((other.open, other.focus), (None, 4), "two cells, not a double-click");
    h.time += 2.0;
    h.click(100, three, PointerButton::Primary, CTRL);
    assert_eq!(h.gallery.selection(), [3, 4]);
    h.time += 2.0;
    let gap = pos2(h.gallery.grid.expect("shown").left() + CELL + 5.0, 60.0);
    assert!(h.click(100, gap, PointerButton::Primary, NONE).selection_changed);
    assert!(h.gallery.selection().is_empty());
}

#[test]
fn right_click_asks_for_a_menu() {
    let mut h = Harness::new();
    h.frame(100, 0, NONE, vec![]);
    let out = h.click(100, h.center(8), PointerButton::Secondary, NONE);
    assert_eq!((out.context_menu, out.focus, out.open), (Some(8), 8, None));
    assert_eq!(h.gallery.selection(), [8]);
}

#[test]
fn wheel_scrolls_and_ctrl_wheel_resizes() {
    let mut h = Harness::new();
    h.frame(1000, 0, NONE, vec![]);
    assert_eq!(h.wheel(1000, NONE, -300.0), 0.0);
    let scrolled = h.gallery.offset;
    assert!((scrolled - 300.0).abs() < 2.0, "scrolled {scrolled}");
    assert!(h.wheel(1000, CTRL, 50.0) > 1.0);
    assert!(h.wheel(1000, CTRL, -50.0) < -1.0);
    assert_eq!(h.gallery.offset, scrolled);
    h.cell = MAX_CELL;
    assert_eq!(h.wheel(1000, CTRL, 50.0), 0.0);
}

#[test]
fn scroll_bar_drags_to_the_end() {
    let mut h = Harness::new();
    h.frame(100_000, 0, NONE, vec![]);
    let (top, bottom) = (pos2(794.0, 5.0), pos2(794.0, 599.0));
    let event = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: NONE };
    h.frame(100_000, 0, NONE, vec![Event::PointerMoved(top)]);
    h.frame(100_000, 0, NONE, vec![event(top, true)]);
    assert_eq!(h.gallery.offset, 0.0);
    h.frame(100_000, 0, NONE, vec![Event::PointerMoved(bottom)]);
    let out = h.frame(100_000, 0, NONE, vec![event(bottom, false)]);
    assert_eq!(out.visible.end, 100_000);
    assert_eq!(out.focus, 0);
}

#[test]
fn focus_follows_current_and_survives_resizing() {
    let mut h = Harness::new();
    h.frame(1000, 500, NONE, vec![]);
    assert!(h.thumbs.contains(&500));
    for cell in [MIN_CELL, 200.0, MAX_CELL] {
        h.cell = cell;
        assert_eq!(h.frame(1000, 500, NONE, vec![]).focus, 500);
        assert!(h.thumbs.contains(&500));
    }
    assert_eq!(h.frame(1000, 20, NONE, vec![]).focus, 20);
    assert!(h.thumbs.contains(&20));
    assert_eq!(h.frame(10, 9, NONE, vec![]).focus, 9);
}

struct Marked {
    out: GalleryResponse,
    called: Vec<usize>,
    thumbs: Vec<usize>,
    shapes: Vec<egui::Shape>,
}

fn show_marked(count: usize, current: usize, cell: f32, size: Vec2, mark: &dyn Fn(usize) -> Option<CellMark>) -> Marked {
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
    let called = std::cell::RefCell::new(Vec::new());
    let (mut thumbs, mut out) = (Vec::new(), GalleryResponse::default());
    let output = Context::default().run(input, |ctx| {
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
            let mut thumb = |i: usize| {
                thumbs.push(i);
                (i % 2 == 0).then_some((TextureId::User(7), vec2(160.0, 90.0)))
            };
            let mark = |i: usize| {
                called.borrow_mut().push(i);
                mark(i)
            };
            out = Gallery::new().show_marked(ui, count, current, cell, &mut thumb, &|i| i.to_string(), &mark);
        });
    });
    let shapes = output.shapes.into_iter().map(|s| s.shape).collect();
    Marked { out, called: called.into_inner(), thumbs, shapes }
}

fn stars(shapes: &[egui::Shape]) -> Vec<Rect> {
    let star = |s: &egui::Shape| matches!(s, egui::Shape::Mesh(_)).then(|| s.visual_bounding_rect());
    shapes.iter().filter_map(star).collect()
}

fn crosses(shapes: &[egui::Shape]) -> usize {
    shapes.iter().filter(|s| matches!(s, egui::Shape::Circle(c) if c.fill == REJECT_COLOR)).count()
}

#[test]
fn marks_are_asked_for_once_per_visible_cell() {
    let mark = |i: usize| (i % 3 != 0).then_some(CellMark { rating: (i % 8) as u8, rejected: i % 5 == 0 });
    for count in [0, 1, 7, 100_000] {
        for cell in [MIN_CELL, CELL, 200.0, MAX_CELL] {
            for size in [vec2(800.0, 600.0), vec2(300.0, 200.0), vec2(40.0, 40.0), Vec2::ZERO] {
                let shown = show_marked(count, count / 2, cell, size, &mark);
                assert_eq!(shown.called, shown.thumbs, "{count} cells of {cell} in {size:?}");
                assert!(shown.called.windows(2).all(|w| w[0] < w[1]));
                assert!(shown.called.len() < 100);
                assert!(shown.called.iter().all(|i| shown.out.visible.contains(i)));
            }
        }
    }
}

#[test]
fn ratings_are_stars_inside_the_thumbnail() {
    for cell in [MIN_CELL, CELL, MAX_CELL] {
        for rating in 0..=9 {
            let mark = |_| Some(CellMark { rating, rejected: false });
            let found = stars(&show_marked(1, 0, cell, vec2(800.0, 600.0), &mark).shapes);
            assert_eq!(found.len(), usize::from(rating.min(5)));
            let grid = Grid::new(1, 800.0 - BAR_WIDTH, 600.0, cell);
            let slot = thumb_slot(grid.cell_rect(0, 0.0));
            for star in found {
                assert!(slot.contains_rect(star), "{star:?} in {slot:?}");
                assert!((9.0..=14.0).contains(&star.width()), "with its soft edge: {star:?}");
                assert!(star.bottom() > slot.bottom() - 20.0 && star.left() < slot.left() + 65.0);
            }
        }
    }
}

#[test]
fn rejected_cells_are_dimmed_and_show_a_cross_instead_of_stars() {
    let image_tint = |rejected: bool| {
        let shown = show_marked(1, 0, CELL, vec2(800.0, 600.0), &|_| Some(CellMark { rating: 4, rejected }));
        assert_eq!(crosses(&shown.shapes), usize::from(rejected));
        assert_eq!(stars(&shown.shapes).len(), if rejected { 0 } else { 4 });
        shown.shapes.iter().find_map(|s| match s {
            egui::Shape::Rect(r) if r.fill_texture_id() == TextureId::User(7) => Some(r.fill),
            _ => None,
        })
    };
    assert_eq!(image_tint(false), Some(Color32::WHITE));
    assert_eq!(image_tint(true), Some(Color32::WHITE.gamma_multiply(REJECTED_OPACITY)));
}

#[test]
fn show_draws_the_same_as_unmarked_cells() {
    let size = vec2(800.0, 600.0);
    let unmarked = show_marked(100, 3, CELL, size, &|_| None);
    assert!(stars(&unmarked.shapes).is_empty() && crosses(&unmarked.shapes) == 0);
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
    let mut out = GalleryResponse::default();
    let output = Context::default().run(input, |ctx| {
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
            let mut thumb = |i: usize| (i % 2 == 0).then_some((TextureId::User(7), vec2(160.0, 90.0)));
            out = Gallery::new().show(ui, 100, 3, CELL, &mut thumb, &|i| i.to_string());
        });
    });
    assert_eq!(out, unmarked.out);
    assert!(output.shapes.into_iter().map(|s| s.shape).eq(unmarked.shapes));
}

#[test]
fn the_focus_stays_put_when_a_file_before_the_open_picture_leaves() {
    // The last picture is the one open in the viewer; the user rejects the second one in the grid.
    let mut g = gallery(10);
    g.sync(grid(10), 9);
    g.click(1, false, false);
    g.retain(9, &|i| match i {
        1 => None,
        i => Some(i - usize::from(i > 1)),
    });
    assert_eq!(g.sync(grid(9), 8), false, "the open picture only moved along with the list");
    assert_eq!((g.focus, g.targets()), (1, vec![1]), "the next key acts on the picture that followed");
}
