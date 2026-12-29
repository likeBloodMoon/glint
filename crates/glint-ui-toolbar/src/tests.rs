use super::*;
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

/// A folder of 240 images with an animated, modified one open.
const IMAGE: ToolbarState<'static> = ToolbarState {
    has_image: true,
    file_name: "IMG_20260814_Altaussee_Loser_Panorama_final.jpeg",
    index: 11,
    count: 240,
    zoom_percent: 100.0,
    fullscreen: false,
    filmstrip_open: true,
    info_open: false,
    adjust_open: false,
    slideshow_running: false,
    is_animated: true,
    animation_playing: true,
    dirty: true,
    sort: SortKey::Name,
    sort_ascending: true,
    theme: ThemeMode::Dark,
    background: Background::Theme,
    pixel_grid: false,
    recent: &[],
    crop_active: false,
    can_undo: true,
    can_redo: false,
    can_save: true,
    gallery_active: false,
    zoom_lock: false,
    selected: 0,
    rating: Some(3),
    rejected: false,
    compare_active: false,
};
const EMPTY: ToolbarState<'static> = ToolbarState {
    has_image: false,
    file_name: "",
    index: 0,
    count: 0,
    zoom_percent: f32::NAN,
    is_animated: false,
    dirty: false,
    can_undo: false,
    can_save: false,
    rating: None,
    ..IMAGE
};
const CLEAN: ToolbarState<'static> = ToolbarState { dirty: false, can_undo: false, ..IMAGE };
const CROPPING: ToolbarState<'static> = ToolbarState { crop_active: true, ..IMAGE };
const COMPARING: ToolbarState<'static> = ToolbarState { compare_active: true, ..IMAGE };
const GALLERY: ToolbarState<'static> = ToolbarState { gallery_active: true, ..IMAGE };
const SELECTION: ToolbarState<'static> = ToolbarState { selected: 3, ..GALLERY };

fn recent_paths(n: usize) -> Vec<PathBuf> {
    (0..n).map(|i| PathBuf::from(format!("/photos/trip{i}/img{i}.jpg"))).collect()
}

struct Harness {
    ctx: Context,
    size: egui::Vec2,
}

impl Harness {
    fn new(width: f32) -> Self {
        Self { ctx: Context::default(), size: vec2(width, 900.0) }
    }

    fn frame(&self, state: &ToolbarState<'_>, events: Vec<Event>) -> (Vec<Command>, Vec<Shape>) {
        let mut out = Vec::new();
        let input =
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), events, ..Default::default() };
        let output = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                out = show(ui, state, &|c| (*c == Command::SaveAs).then(|| "Ctrl+Shift+S".to_owned()));
                assert_eq!(ui.cursor().top(), HEIGHT + ui.spacing().item_spacing.y);
            });
        });
        (out, output.shapes.into_iter().map(|s| s.shape).collect())
    }

    fn click(&self, state: &ToolbarState<'_>, pos: Pos2) -> Vec<Command> {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(state, vec![Event::PointerMoved(pos)]);
        self.frame(state, vec![button(true)]);
        self.frame(state, vec![button(false)]).0
    }

    fn open_menu(&self, state: &ToolbarState<'_>) {
        self.frame(state, vec![]);
        assert!(self.click(state, pos2(self.size.x - PADDING - 14.0, 20.0)).is_empty());
        self.frame(state, vec![]);
        assert!(menu_open(&self.ctx));
    }

    fn text_pos(&self, state: &ToolbarState<'_>, text: &str) -> Option<Pos2> {
        find_text(&self.frame(state, vec![]).1, text)
    }
}

fn find_text(shapes: &[Shape], text: &str) -> Option<Pos2> {
    texts(shapes).into_iter().find(|(t, _)| t == text).map(|(_, r)| r.center())
}

fn texts(shapes: &[Shape]) -> Vec<(String, Rect)> {
    shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Text(t) => Some((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2()))),
            _ => None,
        })
        .collect()
}

/// Whether the menu row called `label` has a tick in its gutter; panics if the row is not shown.
fn is_checked(shapes: &[Shape], label: &str) -> bool {
    let row = texts(shapes).into_iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("no row {label}")).1;
    shapes.iter().any(|s| match s {
        Shape::Path(p) if p.points.len() == 3 && !p.closed => {
            let c = s.visual_bounding_rect().center();
            (c.y - row.center().y).abs() < 4.0 && (row.left() - 22.0..row.left()).contains(&c.x)
        }
        _ => false,
    })
}

fn separators(shapes: &[Shape]) -> Vec<f32> {
    shapes
        .iter()
        .filter_map(|s| match s {
            Shape::LineSegment { points: [a, b], .. } if a.x == b.x && b.y < HEIGHT => Some(a.x),
            _ => None,
        })
        .collect()
}

fn key(key: egui::Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn smoke_all_widths_and_states() {
    for width in [1400.0, 1200.0, 700.0, 500.0, 420.0, 320.0, 60.0] {
        for state in [IMAGE, EMPTY, CLEAN, CROPPING, COMPARING, GALLERY, SELECTION] {
            let h = Harness::new(width);
            for _ in 0..3 {
                assert!(h.frame(&state, vec![]).0.is_empty());
            }
        }
    }
}

#[test]
fn runs_with_default_input() {
    let _ = Context::default().run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            show(ui, &IMAGE, &|_| None);
            for icon in [Icon::Close, Icon::Search, Icon::Save, Icon::Copy, Icon::Actual, Icon::FlipH, Icon::Crop, Icon::Undo, Icon::Redo, Icon::Gallery] {
                icon_button(ui, icon, "tip", true);
            }
        });
    });
}

#[test]
fn buttons_report_their_command_and_respect_has_image() {
    let h = Harness::new(1200.0);
    let open = pos2(PADDING + 14.0, 20.0);
    let prev = open + vec2(2.0 * (BUTTON + GAP) + SEPARATOR + GAP, 0.0);
    h.frame(&IMAGE, vec![]);
    assert_eq!(h.click(&IMAGE, open), [Command::OpenFileDialog]);
    assert_eq!(h.click(&IMAGE, prev), [Command::Prev]);
    let zoom = h.text_pos(&IMAGE, "100%").unwrap();
    assert_eq!(h.click(&IMAGE, zoom), [Command::ZoomActual]);

    assert_eq!(h.click(&EMPTY, open), [Command::OpenFileDialog]);
    assert!(h.click(&EMPTY, prev).is_empty());
}

#[test]
fn row_ends_at_the_right_edge() {
    let (counter_w, zoom_w) = (60.0, 50.0);
    for width in [1200.0, 700.0, 500.0, 420.0] {
        for state in [IMAGE, EMPTY, GALLERY, SELECTION] {
            let g = Groups::fitting(width, counter_w, zoom_w, state.is_animated, state.gallery_active, true);
            assert!(g.fixed_width(counter_w, zoom_w, state.is_animated, state.gallery_active) <= width);
            Harness::new(width).open_menu(&state);
        }
    }
}

#[test]
fn groups_drop_in_order() {
    let mut last = 7;
    for width in (100..1000).rev() {
        let g = Groups::fitting(width as f32, 62.0, 52.0, false, false, true);
        let unrated = Groups::fitting(width as f32, 62.0, 52.0, false, false, false);
        assert_eq!(Groups { rating: false, ..g }, unrated, "the stars cost a button its place at {width}");
        let flags = [g.gallery, g.crop, g.toggles, g.zoom, g.rotate, g.history, g.rating];
        let kept = flags.iter().filter(|&&f| f).count();
        assert!(flags[..kept].iter().all(|&f| f), "dropped out of order at {width}: {g:?}");
        assert!(kept <= last);
        last = kept;
        if width >= 860 {
            assert!(kept >= 6, "{width}");
        }
        if width >= 975 {
            assert_eq!(kept, 7, "{width}");
        }
        if width >= 408 {
            assert!(g.gallery && g.crop, "{width}");
        }
    }
    assert_eq!(last, 0);
}

/// The enabled buttons of the row, found by clicking along it, with the first spot that hit each.
fn row_buttons(h: &Harness, state: &ToolbarState<'_>) -> Vec<(Command, Pos2)> {
    let mut found: Vec<(Command, Pos2)> = Vec::new();
    h.frame(state, vec![]);
    for x in (0..h.size.x as i32).step_by(6) {
        let pos = pos2(x as f32, 20.0);
        if x as f32 > h.size.x - PADDING - BUTTON - SEPARATOR {
            break;
        }
        for cmd in h.click(state, pos) {
            if !found.iter().any(|(c, _)| *c == cmd) {
                found.push((cmd, pos));
            }
        }
    }
    found
}

fn commands(h: &Harness, state: &ToolbarState<'_>) -> Vec<Command> {
    row_buttons(h, state).into_iter().map(|(c, _)| c).collect()
}

#[test]
fn edit_buttons_follow_the_state() {
    let h = Harness::new(1400.0);
    let has = |state: &ToolbarState<'_>, cmd: Command| commands(&h, state).contains(&cmd);
    assert!(has(&IMAGE, Command::Save) && has(&IMAGE, Command::ToggleCrop) && has(&IMAGE, Command::Undo));
    assert!(!has(&IMAGE, Command::Redo));
    assert!(!has(&CLEAN, Command::Save) && !has(&CLEAN, Command::Undo) && has(&CLEAN, Command::ToggleCrop));
    assert!(!has(&EMPTY, Command::ToggleCrop));
    assert!(!has(&ToolbarState { can_save: false, ..IMAGE }, Command::Save));
    assert!(has(&ToolbarState { can_redo: true, ..CLEAN }, Command::Redo));
}

#[test]
fn save_and_crop_stay_on_narrow_rows() {
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        let all = commands(&h, &IMAGE);
        assert!(all.contains(&Command::Save) && all.contains(&Command::ToggleCrop), "{width}: {all:?}");
        assert!(all.contains(&Command::ToggleGallery), "{width}: {all:?}");
        assert_eq!(all.contains(&Command::Undo), width == 1400.0);
        assert_eq!(all.contains(&Command::RotateCw), width == 1400.0);
    }
}

#[test]
fn cropping_disables_what_would_disturb_it() {
    use Command::*;
    let h = Harness::new(1400.0);
    let all = commands(&h, &CROPPING);
    for cmd in [Prev, Next, RotateCw, RotateCcw, Delete, ToggleSlideshow, ToggleAdjust, ToggleAnimation] {
        assert!(!all.contains(&cmd), "{cmd:?}");
    }
    for cmd in [ZoomIn, ZoomOut, ZoomActual, ZoomFit, ToggleFullscreen, ToggleCrop] {
        assert!(all.contains(&cmd), "{cmd:?}");
    }
    assert!(!CROPPING.enabled(&FlipH) && !CROPPING.enabled(&FlipV));
    assert!(!ToolbarState { adjust_open: true, ..CROPPING }.enabled(&ToggleAdjust));
    h.open_menu(&CROPPING);
}

#[test]
fn crop_button_is_painted_as_selected() {
    let h = Harness::new(1400.0);
    let crop = row_buttons(&h, &IMAGE).into_iter().find(|(c, _)| *c == Command::ToggleCrop).unwrap().1;
    let filled = |state: &ToolbarState<'_>| {
        h.frame(state, vec![Event::PointerMoved(pos2(700.0, 500.0))]);
        h.frame(state, vec![]).1.iter().any(|s| {
            matches!(s, Shape::Rect(r) if r.rect.width() == BUTTON && r.rect.contains(crop)
                && r.fill == h.ctx.style().visuals.selection.bg_fill)
        })
    };
    assert!(filled(&CROPPING));
    assert!(!filled(&IMAGE));
}

#[test]
fn an_edit_moves_neither_the_name_nor_the_rotate_buttons() {
    for width in [420.0, 700.0, 860.0, 1400.0] {
        for file_name in ["a.jpg", IMAGE.file_name] {
            let h = Harness::new(width);
            let clean = ToolbarState { file_name, ..CLEAN };
            let dirty = ToolbarState { file_name, ..IMAGE };
            let find = |state: &ToolbarState<'_>| {
                let (_, rect) = texts(&h.frame(state, vec![]).1).into_iter().find(|(t, _)| t.ends_with('g')).unwrap();
                rect.left()
            };
            assert_eq!(find(&clean), find(&dirty));
            let steady = |state: &ToolbarState<'_>| {
                let mut buttons = row_buttons(&h, state);
                buttons.retain(|(c, _)| matches!(c, Command::RotateCw | Command::ToggleCrop | Command::Delete | Command::SetRating(_)));
                buttons
            };
            assert_eq!(steady(&clean), steady(&dirty), "{width}");
        }
    }
}

#[test]
fn a_press_survives_buttons_appearing() {
    let h = Harness::new(1400.0);
    let rotate = row_buttons(&h, &CLEAN).into_iter().find(|(c, _)| *c == Command::RotateCw).unwrap().1;
    let button = |pressed| Event::PointerButton {
        pos: rotate,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.frame(&CLEAN, vec![Event::PointerMoved(rotate)]);
    h.frame(&CLEAN, vec![button(true)]);
    h.frame(&IMAGE, vec![]);
    assert_eq!(h.frame(&IMAGE, vec![button(false)]).0, [Command::RotateCw]);
}

#[test]
fn menu_lists_the_edit_commands() {
    let y = |h: &Harness, state: &ToolbarState<'_>, text: &str| h.text_pos(state, text).unwrap().y;
    for width in [420.0, 700.0, 1400.0] {
        let mut h = Harness::new(width);
        h.size.y = 1400.0;
        h.open_menu(&CROPPING);
        let rows = ["Save", "Save as…", "Copy image", "Undo", "Redo", "Crop"].map(|t| y(&h, &CROPPING, t));
        assert!(rows.windows(2).all(|w| w[0] < w[1]), "{rows:?}");
        let shapes = h.frame(&CROPPING, vec![]).1;
        assert!(is_checked(&shapes, "Crop") && !is_checked(&shapes, "Undo"));
        let redo = find_text(&shapes, "Redo").unwrap();
        assert!(h.click(&CROPPING, redo).is_empty());
        let crop = find_text(&shapes, "Crop").unwrap();
        assert_eq!(h.click(&CROPPING, crop), [Command::ToggleCrop]);
    }
    let h = Harness::new(1400.0);
    h.open_menu(&CLEAN);
    let save = h.text_pos(&CLEAN, "Save").unwrap();
    assert!(h.click(&CLEAN, save).is_empty());
}

#[test]
fn menu_click_returns_command_and_closes() {
    let h = Harness::new(1200.0);
    h.open_menu(&IMAGE);
    assert!(h.text_pos(&IMAGE, "Ctrl+Shift+S").is_some());
    assert!(h.text_pos(&IMAGE, "Rotate right").is_none());
    let save = h.text_pos(&IMAGE, "Save as…").unwrap();
    assert_eq!(h.click(&IMAGE, save), [Command::SaveAs]);
    assert!(!menu_open(&h.ctx));
}

#[test]
fn submenu_opens_left_of_the_menu_and_works() {
    let h = Harness::new(1200.0);
    h.open_menu(&IMAGE);
    let sort = h.text_pos(&IMAGE, "Sort").unwrap();
    h.frame(&IMAGE, vec![Event::PointerMoved(sort)]);
    h.frame(&IMAGE, vec![]);
    let by_size = h.text_pos(&IMAGE, "Sort by size").unwrap();
    assert!(by_size.x < h.size.x - 270.0);
    assert_eq!(h.click(&IMAGE, by_size), [Command::SetSort(glint_core::SortKey::Size)]);
    assert!(!menu_open(&h.ctx));
}

#[test]
fn dropped_buttons_are_in_the_menu() {
    let mut h = Harness::new(400.0);
    h.size.y = 1200.0;
    h.open_menu(&IMAGE);
    for label in ["Zoom in", "Rotate right", "Image info", "Full screen", "Flip vertically", "Paste image"] {
        assert!(h.text_pos(&IMAGE, label).is_some(), "{label}");
    }
}

#[test]
fn menu_closes_on_escape_and_outside_press() {
    let h = Harness::new(1200.0);
    h.open_menu(&EMPTY);
    let save = h.text_pos(&EMPTY, "Save as…").unwrap();
    assert!(h.click(&EMPTY, save).is_empty());
    assert!(menu_open(&h.ctx));
    h.frame(&EMPTY, vec![key(egui::Key::Escape)]);
    assert!(!menu_open(&h.ctx));

    h.open_menu(&EMPTY);
    h.click(&EMPTY, pos2(300.0, 600.0));
    assert!(!menu_open(&h.ctx));
}

#[test]
fn counter_and_zoom_text() {
    assert_eq!(IMAGE.counter(), "12 / 240");
    assert_eq!(ToolbarState { index: usize::MAX, ..IMAGE }.counter(), "240 / 240");
    assert_eq!(EMPTY.counter(), "–");
    assert_eq!(IMAGE.zoom_text(), "100%");
    assert_eq!(ToolbarState { zoom_percent: f32::NAN, ..IMAGE }.zoom_text(), "–");
}

#[test]
fn a_broken_file_does_not_block_navigation() {
    let broken = ToolbarState { has_image: false, ..IMAGE };
    assert!(broken.enabled(&Command::Next) && broken.enabled(&Command::Prev));
    assert!(!broken.enabled(&Command::SaveAs));
    assert!(!EMPTY.enabled(&Command::Next));
}

#[test]
fn active_options_are_checked() {
    let state = ToolbarState {
        sort: SortKey::Size,
        sort_ascending: false,
        theme: ThemeMode::Light,
        background: Background::Checker,
        pixel_grid: true,
        ..IMAGE
    };
    for width in [420.0, 700.0, 1400.0] {
        for (submenu, on, off) in [
            ("Sort", &["Sort by size", "Reverse sort order"][..], "Sort by name"),
            ("Theme", &["Theme: light"], "Theme: dark"),
            ("Background", &["Background: checkerboard"], "Background: theme"),
        ] {
            let mut h = Harness::new(width);
            h.size.y = 1400.0;
            h.open_menu(&state);
            let row = h.text_pos(&state, submenu).unwrap();
            assert!(h.click(&state, row).is_empty());
            h.frame(&state, vec![]);
            let shapes = h.frame(&state, vec![]).1;
            assert!(on.iter().all(|label| is_checked(&shapes, label)), "{submenu} at {width}");
            assert!(!is_checked(&shapes, off), "{submenu} at {width}");
            assert!(is_checked(&shapes, "Pixel grid"));
        }
    }

    let h = Harness::new(1400.0);
    h.open_menu(&IMAGE);
    let shapes = h.frame(&IMAGE, vec![]).1;
    assert!(!is_checked(&shapes, "Pixel grid"));
    let grid = find_text(&shapes, "Pixel grid").unwrap();
    assert_eq!(h.click(&IMAGE, grid), [Command::TogglePixelGrid]);
}

#[test]
fn recent_files_open_from_the_menu() {
    let paths = recent_paths(12);
    let state = ToolbarState { recent: &paths, ..EMPTY };
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        h.open_menu(&state);
        let row = h.text_pos(&state, "Open recent").unwrap();
        h.click(&state, row);
        h.frame(&state, vec![]);
        let shapes = h.frame(&state, vec![]).1;
        assert!(find_text(&shapes, "trip9").is_some());
        assert!(find_text(&shapes, "img10.jpg").is_none());
        let third = find_text(&shapes, "img2.jpg").unwrap();
        assert_eq!(h.click(&state, third), [Command::OpenPath(paths[2].clone())]);
        assert!(!menu_open(&h.ctx));
    }

    let h = Harness::new(1400.0);
    h.open_menu(&EMPTY);
    assert!(h.text_pos(&EMPTY, "Open recent").is_none());
}

#[test]
fn recent_submenu_goes_away_with_its_entries() {
    let paths = recent_paths(2);
    let state = ToolbarState { recent: &paths, ..EMPTY };
    let h = Harness::new(1400.0);
    h.open_menu(&state);
    let row = h.text_pos(&state, "Open recent").unwrap();
    h.click(&state, row);
    assert!(h.text_pos(&state, "img0.jpg").is_some());
    assert!(h.text_pos(&EMPTY, "img0.jpg").is_none());
    assert!(menu_open(&h.ctx));
}

#[test]
fn long_recent_names_do_not_run_into_the_folder() {
    let name = format!("{}.jpeg", "Panorama_Wide_".repeat(12));
    let paths = [PathBuf::from(format!("/photos/{}/{name}", "Holiday in the mountains ".repeat(4)))];
    let state = ToolbarState { recent: &paths, ..EMPTY };
    let h = Harness::new(1400.0);
    h.open_menu(&state);
    let row = h.text_pos(&state, "Open recent").unwrap();
    h.click(&state, row);
    h.frame(&state, vec![]);
    let all = texts(&h.frame(&state, vec![]).1);
    let find = |start: &str| all.iter().find(|(t, _)| t.starts_with(start) && t.contains('…')).unwrap().1;
    let (name, folder) = (find("Panorama"), find("Holiday"));
    assert!(name.right() + 8.0 <= folder.left(), "{name:?} {folder:?}");
}

#[test]
fn file_name_never_reaches_its_neighbours() {
    for ppp in [1.0, 1.25, 1.5] {
        let h = Harness::new(420.0);
        h.ctx.set_pixels_per_point(ppp);
        for width in (420..1400).step_by(7) {
            for state in [IMAGE, GALLERY, ToolbarState { count: 123_456, index: 99_999, dirty: false, ..IMAGE }] {
                let h = Harness { ctx: h.ctx.clone(), size: vec2(width as f32, 800.0) };
                let shapes = h.frame(&state, vec![]).1;
                let name = texts(&shapes).into_iter().find(|(t, _)| t.starts_with("IM")).unwrap().1;
                let lines = separators(&shapes);
                let before = lines.iter().copied().filter(|&x| x < name.center().x).fold(0.0, f32::max);
                let after = lines.iter().copied().filter(|&x| x > name.center().x).fold(f32::MAX, f32::min);
                assert!(before < name.left() && name.right() < after, "{width} at {ppp}: {name:?} {before} {after}");
            }
        }
    }
}

#[test]
fn separators_never_double_up() {
    for width in (200..1400).step_by(9) {
        for state in [IMAGE, EMPTY, GALLERY, SELECTION, ToolbarState { is_animated: false, file_name: "", ..IMAGE }] {
            let lines = separators(&Harness::new(width as f32).frame(&state, vec![]).1);
            assert!(lines.windows(2).all(|w| w[1] - w[0] >= BUTTON), "{width}: {lines:?}");
        }
    }
}

#[test]
fn numbers_do_not_move_their_surroundings() {
    let h = Harness::new(1400.0);
    let rect = |state: &ToolbarState<'_>, text: &str| {
        let shapes = h.frame(state, vec![]).1;
        let label = texts(&shapes).into_iter().find(|(t, _)| t == text).unwrap().1;
        (label, separators(&shapes))
    };
    let (one, lines) = rect(&ToolbarState { index: 0, ..IMAGE }, "1 / 240");
    let (all, same) = rect(&ToolbarState { index: 239, ..IMAGE }, "240 / 240");
    assert_eq!(lines, same);
    assert!((one.right() - all.right()).abs() <= 1.0);
    assert!(all.left() >= PADDING + 2.0 * BUTTON + SEPARATOR + 2.0 * GAP);

    let (_, small) = rect(&ToolbarState { zoom_percent: 1.0, ..IMAGE }, "1%");
    let (big, large) = rect(&ToolbarState { zoom_percent: 6400.0, ..IMAGE }, "6400%");
    assert_eq!(small, large);
    let font = TextStyle::Button.resolve(&h.ctx.style());
    let mut reserved = 0.0;
    let _ = h.ctx.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            reserved = 4.0 * widest_digit(ui, &font) + text_width(ui, &font, "%");
        });
    });
    assert!(big.width() <= reserved + 0.5);
}

#[test]
fn nothing_takes_keyboard_focus() {
    let h = Harness::new(1400.0);
    let focused = || h.ctx.memory(|m| m.focused());
    for x in [PADDING + 14.0, 60.0, 1300.0] {
        h.click(&IMAGE, pos2(x, 20.0));
        assert_eq!(focused(), None);
    }
    for _ in 0..4 {
        h.frame(&IMAGE, vec![key(egui::Key::Tab)]);
        assert_eq!(focused(), None);
    }
    assert!(h.frame(&IMAGE, vec![key(egui::Key::Space), key(egui::Key::Enter)]).0.is_empty());
}

#[test]
fn tooltip_shows_label_and_shortcut() {
    let ctx = Context::default();
    let mut seen = Vec::new();
    for i in 0..4 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 800.0))),
            time: Some(f64::from(i) * 2.0),
            events: if i == 0 { vec![Event::PointerMoved(pos2(PADDING + 14.0, 20.0))] } else { vec![] },
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                show(ui, &IMAGE, &|_| Some("Ctrl+O".to_owned()));
            });
        });
        seen = output.shapes.into_iter().map(|s| s.shape).collect();
    }
    assert!(find_text(&seen, "Open… (Ctrl+O)").is_some());
}

#[test]
fn disabled_content_stays_readable() {
    fn luminance(rgb: [f32; 3]) -> f32 {
        let [r, g, b] = rgb.map(|c| egui::ecolor::linear_f32_from_gamma_u8(c.round() as u8));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
    for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
        let panel = visuals.panel_fill;
        let text = visuals.widgets.inactive.text_color().gamma_multiply(DISABLED_ALPHA);
        let channel = |i: usize| f32::from(text[i]) + f32::from(panel[i]) * (1.0 - f32::from(text.a()) / 255.0);
        let (a, b) = (luminance([0, 1, 2].map(channel)), luminance([0, 1, 2].map(|i| f32::from(panel[i]))));
        let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(contrast >= 2.4, "{contrast}");
    }
}

#[test]
fn menu_survives_tiny_windows() {
    let paths = recent_paths(10);
    let state = ToolbarState { recent: &paths, ..IMAGE };
    for (width, height) in [(420.0, 300.0), (700.0, 200.0), (1400.0, 120.0), (420.0, 60.0)] {
        let mut h = Harness::new(width);
        h.size.y = height;
        h.open_menu(&state);
        let row = pos2(width - 100.0, HEIGHT + 24.0);
        h.click(&state, row);
        for _ in 0..3 {
            h.frame(&state, vec![]);
        }
    }
}

#[test]
fn gallery_button_sits_after_open_and_toggles() {
    let pos = pos2(PADDING + BUTTON + GAP + 14.0, 20.0);
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        let broken = ToolbarState { has_image: false, ..IMAGE };
        for state in [IMAGE, broken, GALLERY, SELECTION] {
            h.frame(&state, vec![]);
            assert_eq!(h.click(&state, pos), [Command::ToggleGallery], "{width}");
        }
        assert!(h.click(&EMPTY, pos).is_empty());
        let filled = |state: &ToolbarState<'_>| {
            h.frame(state, vec![Event::PointerMoved(pos2(200.0, 500.0))]);
            h.frame(state, vec![]).1.iter().any(|s| {
                matches!(s, Shape::Rect(r) if r.rect.width() == BUTTON && r.rect.contains(pos)
                    && r.fill == h.ctx.style().visuals.selection.bg_fill)
            })
        };
        assert!(filled(&GALLERY) && !filled(&IMAGE), "{width}");
    }
}

#[test]
fn gallery_row_has_only_folder_commands() {
    use Command::*;
    let cropping = ToolbarState { crop_active: true, ..GALLERY };
    let broken = ToolbarState { has_image: false, ..SELECTION };
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        for state in [GALLERY, SELECTION, cropping, broken] {
            let mut expected = vec![OpenFileDialog, ToggleGallery, Prev, Next];
            if width > 420.0 {
                expected.extend([1, 2, 0, 4, 5].map(SetRating));
                expected.extend([ToggleSlideshow, ToggleFilmstrip, Delete, ToggleFullscreen]);
            }
            assert_eq!(commands(&h, &state), expected, "{width}");
            assert!(h.text_pos(&state, "12 / 240").is_some());
            assert!(h.text_pos(&state, "100%").is_none());
        }
    }
}

#[test]
fn gallery_shows_the_selection_in_place_of_the_name() {
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        let color = |state: &ToolbarState<'_>, start: &str| {
            h.frame(state, vec![]).1.iter().find_map(|s| match s {
                Shape::Text(t) if t.galley.text().starts_with(start) => Some(t.galley.job.sections[0].format.color),
                _ => None,
            })
        };
        let visuals = &h.ctx.style().visuals;
        assert_eq!(color(&SELECTION, "3 selected"), Some(visuals.hyperlink_color), "{width}");
        assert_eq!(color(&SELECTION, "IMG"), None);
        assert_eq!(color(&GALLERY, "IMG"), Some(visuals.strong_text_color()));
        assert_eq!(color(&ToolbarState { selected: 3, ..IMAGE }, "3 selected"), None);
    }
}

#[test]
fn new_menu_rows_report_their_commands() {
    use Command::*;
    for width in [420.0, 700.0, 1400.0] {
        let mut h = Harness::new(width);
        h.size.y = 1400.0;
        for (state, disabled) in [
            (IMAGE, &[][..]),
            (CROPPING, &[Resize, MoveTo, BatchConvert, Reject, ToggleCompare]),
            (COMPARING, &[Resize]),
            (GALLERY, &[Resize, ToggleCompare]),
            (SELECTION, &[Resize, ToggleCompare]),
            (ToolbarState { count: 1, index: 0, ..IMAGE }, &[ToggleCompare]),
            (EMPTY, &[Resize, CopyTo, MoveTo, BatchConvert, ToggleGallery, Reject, ToggleCompare]),
        ] {
            for cmd in [Resize, CopyTo, MoveTo, BatchConvert, Reject, ToggleGallery, ToggleCompare, ToggleZoomLock] {
                h.open_menu(&state);
                let row = h.text_pos(&state, cmd.label()).unwrap();
                let expected = if disabled.contains(&cmd) { vec![] } else { vec![cmd.clone()] };
                assert_eq!(h.click(&state, row), expected, "{cmd:?} at {width}");
                h.frame(&state, vec![key(egui::Key::Escape)]);
            }
        }
    }
}

#[test]
fn new_menu_rows_sit_in_their_groups_with_ticks() {
    let mut h = Harness::new(1400.0);
    h.size.y = 1400.0;
    let locked = ToolbarState { zoom_lock: true, ..GALLERY };
    h.open_menu(&locked);
    let shapes = h.frame(&locked, vec![]).1;
    let order = [
        "Crop", "Resize…", "Rename…", "Copy to folder…", "Move to folder…", "Convert or resize…",
        "Reject (move to _Rejected)", "Rating", "Show in Explorer", "Gallery", "Compare side by side", "Sort",
        "Pixel grid", "Keep zoom between pictures", "Settings…",
    ];
    let ys = order.map(|t| find_text(&shapes, t).unwrap().y);
    assert!(ys.windows(2).all(|w| w[0] < w[1]), "{ys:?}");
    assert!(is_checked(&shapes, "Gallery") && is_checked(&shapes, "Keep zoom between pictures"));
    let shapes = h.frame(&IMAGE, vec![]).1;
    assert!(!is_checked(&shapes, "Gallery") && !is_checked(&shapes, "Keep zoom between pictures"));
}

#[test]
fn gallery_icon_is_an_even_grid_on_whole_pixels() {
    for ppp in [1.0, 1.25, 1.5, 2.0] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(ppp);
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let output = ctx.run(RawInput::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                paint_icon(&painter, Rect::from_min_size(pos2(10.0, 10.0), vec2(ICON, ICON)), Icon::Gallery, Color32::WHITE);
            });
            shapes = output.shapes;
        }
        let rects: Vec<Rect> =
            shapes.iter().filter_map(|s| if let Shape::Rect(r) = &s.shape { Some(r.rect) } else { None }).collect();
        assert_eq!(rects.len(), 4);
        for r in &rects {
            assert!((r.width() - rects[0].width()).abs() < 0.01 && (r.width() - r.height()).abs() < 0.01);
            for v in [r.left(), r.right(), r.top(), r.bottom()] {
                assert!((v * ppp - (v * ppp).round()).abs() < 0.01, "{v} at {ppp}");
            }
        }
        assert!(rects[1].left() - rects[0].right() >= 2.0, "{ppp}");
    }
}

/// Boxes of the filled and of the outlined stars, from left to right.
fn stars(shapes: &[Shape]) -> (Vec<Rect>, Vec<Rect>) {
    let boxes = |wanted: fn(&Shape) -> bool| {
        shapes.iter().filter(|s| wanted(s)).map(Shape::visual_bounding_rect).collect::<Vec<_>>()
    };
    (
        boxes(|s| matches!(s, Shape::Mesh(_))),
        boxes(|s| matches!(s, Shape::Path(p) if p.closed && p.points.len() == 10)),
    )
}

#[test]
fn stars_show_set_and_clear_the_rating() {
    let h = Harness::new(1400.0);
    for state in [IMAGE, CLEAN, COMPARING, GALLERY, SELECTION] {
        for rating in 0..=5 {
            let state = ToolbarState { rating: Some(rating), ..state };
            h.frame(&state, vec![Event::PointerMoved(pos2(700.0, 500.0))]);
            let (filled, outlined) = stars(&h.frame(&state, vec![]).1);
            assert_eq!((filled.len(), outlined.len()), (usize::from(rating), 5 - usize::from(rating)));
            for (star, rect) in (1..).zip(filled.iter().chain(&outlined)) {
                let expected = if star == rating { 0 } else { star };
                assert_eq!(h.click(&state, rect.center()), [Command::SetRating(expected)]);
                assert_eq!(stars(&h.frame(&state, vec![]).1).0.len(), usize::from(star), "previews under the pointer");
            }
        }
    }
    let (filled, outlined) = stars(&h.frame(&ToolbarState { rating: None, ..IMAGE }, vec![]).1);
    assert!(filled.is_empty() && outlined.is_empty());
}

#[test]
fn stars_stay_between_the_name_and_the_next_group() {
    for width in (420..1400).step_by(7) {
        let h = Harness::new(width as f32);
        for state in [IMAGE, CLEAN, GALLERY, SELECTION, ToolbarState { file_name: "a.jpg", ..IMAGE }] {
            let shapes = h.frame(&state, vec![]).1;
            let (filled, outlined) = stars(&shapes);
            assert!(filled.len() + outlined.len() == 5 || width < 1010, "{width}");
            let (Some(first), Some(last)) = (filled.first(), outlined.last()) else { continue };
            let starts = |t: &str| ["IM", "a", "3 sel"].iter().any(|s| t.starts_with(s));
            let name = texts(&shapes).into_iter().find(|(t, _)| starts(t)).unwrap().1;
            let after = separators(&shapes).into_iter().filter(|&x| x > name.center().x).fold(f32::MAX, f32::min);
            assert!(name.right() < first.left() && last.right() < after, "{width}");
            assert!(first.left() - name.right() < 20.0, "{width}");
        }
    }
}

#[test]
fn stars_never_replace_a_button() {
    for width in [420.0, 700.0, 1400.0] {
        let h = Harness::new(width);
        for state in [IMAGE, CLEAN, GALLERY] {
            let mut rated = commands(&h, &state);
            let had_stars = rated.iter().any(|c| matches!(c, Command::SetRating(_)));
            assert_eq!(had_stars, width == 1400.0 || (width == 700.0 && state.gallery_active));
            rated.retain(|c| !matches!(c, Command::SetRating(_)));
            assert_eq!(rated, commands(&h, &ToolbarState { rating: None, ..state }), "{width}");
        }
    }
}

#[test]
fn rating_tooltip_names_the_real_keys() {
    let default = |c: &Command| match c {
        Command::SetRating(n) => Some(format!("Alt+{n}")),
        _ => None,
    };
    assert_eq!(rating_tooltip(&default), "Rate (Alt+1 to Alt+5, Alt+0 clears)");
    assert_eq!(rating_tooltip(&|c| default(c).filter(|k| k != "Alt+0")), "Rate (Alt+1 to Alt+5)");
    assert_eq!(rating_tooltip(&|_| None), "Rate");
}

#[test]
fn rating_submenu_ticks_the_current_one() {
    for width in [420.0, 700.0, 1400.0] {
        for state in [IMAGE, GALLERY, COMPARING] {
            let mut h = Harness::new(width);
            h.size.y = 1500.0;
            h.open_menu(&state);
            let row = h.text_pos(&state, "Rating").unwrap();
            assert!(h.click(&state, row).is_empty());
            h.frame(&state, vec![]);
            let shapes = h.frame(&state, vec![]).1;
            for label in ["None", "1 star", "2 stars", "3 stars", "4 stars", "5 stars"] {
                assert_eq!(is_checked(&shapes, label), label == "3 stars", "{label} at {width}");
            }
            let none = find_text(&shapes, "None").unwrap();
            assert_eq!(h.click(&state, none), [Command::SetRating(0)]);
            assert!(!menu_open(&h.ctx));
        }
    }
    assert!(!EMPTY.enabled(&Command::SetRating(1)));
}

#[test]
fn comparing_disables_edits_but_not_browsing() {
    use Command::*;
    let state = ToolbarState { can_redo: true, ..COMPARING };
    let all = commands(&Harness::new(1400.0), &state);
    for cmd in [RotateCw, RotateCcw, FlipH, FlipV, ToggleCrop, Undo, Redo, Save, SaveAs, ToggleAdjust, Resize, ToggleSlideshow] {
        assert!(!all.contains(&cmd) && !state.enabled(&cmd), "{cmd:?}");
    }
    for cmd in [Prev, Next, ZoomIn, ZoomOut, ZoomActual, ZoomFit, Delete, SetRating(5), ToggleFullscreen] {
        assert!(all.contains(&cmd), "{cmd:?}");
    }
    assert!(ToolbarState { count: 1, ..COMPARING }.enabled(&ToggleCompare), "it can always be left again");

    let mut h = Harness::new(1400.0);
    h.size.y = 1400.0;
    h.open_menu(&COMPARING);
    assert!(is_checked(&h.frame(&COMPARING, vec![]).1, "Compare side by side"));
    assert!(!is_checked(&h.frame(&IMAGE, vec![]).1, "Compare side by side"));
}
