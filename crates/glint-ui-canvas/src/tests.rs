use super::*;
use egui::{pos2, vec2, Modifiers, RawInput};

const SCREEN: Vec2 = Vec2::new(800.0, 600.0);
const BIG: CanvasImage = CanvasImage { texture: TextureId::User(1), size: [4000, 3000] };
const SMALL: CanvasImage = CanvasImage { texture: TextureId::User(2), size: [100, 50] };

fn params(image: Option<&CanvasImage>) -> CanvasParams<'_> {
    CanvasParams {
        image,
        fade_from: None,
        background: Some(Color32::BLACK),
        dark: true,
        pixel_grid: true,
        smooth_zoom: false,
        loading: false,
        message: None,
    }
}

struct Rig {
    ctx: egui::Context,
    canvas: Canvas,
    view: View,
    time: f64,
    ppp: f32,
    repaint: Duration,
}

impl Rig {
    fn new() -> Self {
        Self {
            ctx: egui::Context::default(),
            canvas: Canvas::new(),
            view: View::default(),
            time: 0.0,
            ppp: 1.0,
            repaint: Duration::MAX,
        }
    }

    fn frame(&mut self, p: &CanvasParams<'_>, events: Vec<Event>) -> CanvasResponse {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.native_pixels_per_point = Some(self.ppp);
        }
        let mut out = CanvasResponse::default();
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| out = self.canvas.show(ui, &mut self.view, p));
        });
        self.repaint = full.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.ctx.tessellate(full.shapes, full.pixels_per_point);
        out
    }

    fn hover(&mut self, p: &CanvasParams<'_>, x: f32, y: f32) -> CanvasResponse {
        self.frame(p, vec![]);
        self.frame(p, vec![Event::PointerMoved(pos2(x, y))])
    }

    fn click(&mut self, p: &CanvasParams<'_>, x: f32, y: f32, button: PointerButton) -> Vec<Command> {
        let mut commands = Vec::new();
        for pressed in [true, false] {
            commands.extend(self.frame(p, vec![press(x, y, button, pressed)]).commands);
        }
        commands
    }
}

fn press(x: f32, y: f32, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton { pos: pos2(x, y), button, pressed, modifiers: Modifiers::NONE }
}

fn wheel(x: f32, y: f32, modifiers: Modifiers) -> Vec<Event> {
    vec![Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(x, y), modifiers }]
}

#[test]
fn wheel_factor_is_clamped_and_symmetric() {
    assert_eq!(geom::wheel_factor(0.0), 1.0);
    assert_eq!(geom::wheel_factor(1e9), 2.0);
    assert_eq!(geom::wheel_factor(-1e9), 0.5);
    assert_eq!(geom::wheel_factor(f32::NAN), 1.0);
    assert!((geom::wheel_factor(40.0) * geom::wheel_factor(-40.0) - 1.0).abs() < 1e-5);
}

#[test]
fn edge_zones() {
    assert_eq!(geom::edge_zone(0.0, 1000.0), Some(Edge::Left));
    assert_eq!(geom::edge_zone(119.0, 1000.0), Some(Edge::Left));
    assert_eq!(geom::edge_zone(121.0, 1000.0), None);
    assert_eq!(geom::edge_zone(879.0, 1000.0), None);
    assert_eq!(geom::edge_zone(881.0, 1000.0), Some(Edge::Right));
    assert_eq!(geom::edge_zone(-1.0, 1000.0), None);
    assert_eq!(geom::edge_zone(1001.0, 1000.0), None);
}

#[test]
fn grid_lines_cover_only_visible_interior() {
    assert_eq!(geom::grid_lines(0.0, 10.0, 5, 0.0, 100.0), 1..5);
    assert_eq!(geom::grid_lines(-95.0, 10.0, 1000, 0.0, 50.0), 10..15);
    assert_eq!(geom::grid_lines(200.0, 10.0, 5, 0.0, 100.0), 0..0);
    assert_eq!(geom::grid_lines(-500.0, 10.0, 5, 0.0, 100.0), 0..0);
    assert_eq!(geom::grid_lines(0.0, 10.0, 1, 0.0, 100.0), 0..0);
    assert_eq!(geom::grid_lines(0.0, 0.01, 1_000_000, 0.0, 5000.0), 0..0);
    assert_eq!(geom::grid_lines(0.0, 0.0, 5, 0.0, 100.0), 0..0);
}

#[test]
fn snaps_only_at_actual_size() {
    let r = Rect::from_min_size(pos2(10.5, 3.3), vec2(101.0, 51.0));
    assert_eq!(geom::snap_rect(r, 1.0), Rect::from_min_size(pos2(11.0, 3.0), vec2(101.0, 51.0)));
    assert_eq!(geom::snap_rect(r, 1.5), r);
}

#[test]
fn pixel_lookup_respects_bounds() {
    let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 100.0));
    assert_eq!(geom::pixel_at(pos2(10.0, 10.0), r, [20, 10]), Some((0, 0)));
    assert_eq!(geom::pixel_at(pos2(209.0, 109.0), r, [20, 10]), Some((19, 9)));
    assert_eq!(geom::pixel_at(pos2(210.0, 50.0), r, [20, 10]), None);
    assert_eq!(geom::pixel_at(pos2(9.0, 50.0), r, [20, 10]), None);
    assert_eq!(geom::pixel_at(pos2(0.0, 0.0), Rect::ZERO, [20, 10]), None);
}

#[test]
fn ease_reaches_target_exactly_and_mostly_within_120ms() {
    let mut z = 1.0;
    for _ in 0..12 {
        z = geom::ease_zoom(z, 2.0, 0.01, ZOOM_TAU_S);
    }
    assert!(z > 1.9 && z < 2.0, "{z}");
    for _ in 0..30 {
        z = geom::ease_zoom(z, 2.0, 0.01, ZOOM_TAU_S);
    }
    assert_eq!(z, 2.0);
}

#[test]
fn strips_tile_the_uncovered_area() {
    let outer = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 80.0));
    let inner = Rect::from_min_size(pos2(20.0, 10.0), vec2(50.0, 40.0));
    let area: f32 = geom::outside(outer, inner).map(|r| r.area()).sum();
    assert_eq!(area, outer.area() - inner.area());
    assert_eq!(geom::outside(outer, outer).count(), 0);
}

#[test]
fn checker_stays_inside_area_and_bounded() {
    let canvas = Rect::from_min_size(Pos2::ZERO, vec2(8000.0, 5000.0));
    let mesh = paint::checker_mesh(canvas, canvas, true);
    assert!(mesh.is_valid() && mesh.vertices.len() < 60_000);
    let area = Rect::from_min_size(pos2(5.0, 7.0), vec2(40.0, 33.0));
    assert_eq!(paint::checker_mesh(canvas, area, false).calc_bounds(), area);
}

#[test]
fn runs_with_default_raw_input() {
    let ctx = egui::Context::default();
    let (mut canvas, mut view) = (Canvas::new(), View::default());
    let _ = ctx.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            canvas.show(ui, &mut view, &params(Some(&BIG)));
        });
    });
    assert!(canvas.viewport()[0] > 0.0);
}

#[test]
fn no_image_smoke() {
    let mut rig = Rig::new();
    let p = CanvasParams { message: Some("Drop an image here or press Ctrl+O"), ..params(None) };
    let out = rig.hover(&p, 5.0, 300.0);
    assert_eq!((out.hovered_pixel, out.view_changed), (None, false));
    assert!(rig.click(&p, 5.0, 300.0, PointerButton::Primary).is_empty());
    let empty = CanvasImage { texture: TextureId::User(3), size: [0, 10] };
    rig.frame(&params(Some(&empty)), vec![]);
}

#[test]
fn paints_every_view_state() {
    let mut rig = Rig::new();
    for background in [None, Some(Color32::WHITE)] {
        for image in [&BIG, &SMALL] {
            for zoom in [0.01, 0.5, 1.0, 8.0, 64.0] {
                for alpha in [0.0, 0.5, 1.0, f32::NAN] {
                    rig.view = View { zoom, center: [30.0, 20.0], mode: ZoomMode::Free };
                    let p = CanvasParams { background, fade_from: Some((&SMALL, alpha)), ..params(Some(image)) };
                    rig.frame(&p, vec![]);
                    assert_eq!(rig.view.zoom, zoom);
                }
            }
        }
    }
    rig.view = View { zoom: f32::NAN, center: [f32::NAN; 2], mode: ZoomMode::Free };
    rig.frame(&params(Some(&BIG)), vec![]);
    assert!(rig.view.zoom.is_finite());
}

#[test]
fn refits_on_image_change() {
    let mut rig = Rig::new();
    assert!(rig.frame(&params(Some(&BIG)), vec![]).view_changed);
    assert_eq!(rig.canvas.viewport(), [800.0, 600.0]);
    assert!((rig.view.zoom - 0.2).abs() < 1e-6);
    assert!(!rig.frame(&params(Some(&BIG)), vec![]).view_changed);
    assert!(rig.frame(&params(Some(&SMALL)), vec![]).view_changed);
    assert_eq!(rig.view.zoom, 1.0);
}

#[test]
fn works_in_physical_pixels() {
    let mut rig = Rig::new();
    rig.ppp = 2.0;
    rig.frame(&params(Some(&BIG)), vec![]);
    let out = rig.frame(&params(Some(&BIG)), vec![]);
    assert_eq!(rig.canvas.viewport(), [out.rect.width() * 2.0, out.rect.height() * 2.0]);
    let small = Rect::from_center_size(out.rect.center(), vec2(50.0, 25.0));
    let view = View::new(ZoomMode::Actual, [100.0, 50.0], rig.canvas.viewport());
    let drawn = geom::image_rect_points(&view, [100.0, 50.0], rig.canvas.viewport(), out.rect, 2.0);
    assert_eq!(drawn.size(), small.size());
}

#[test]
fn wheel_zooms_about_cursor() {
    for modifiers in [Modifiers::NONE, Modifiers::CTRL] {
        let mut rig = Rig::new();
        let p = params(Some(&BIG));
        rig.view.mode = ZoomMode::Actual;
        let before = rig.hover(&p, 300.0, 200.0).hovered_pixel;
        let z = rig.view.zoom;
        let out = rig.frame(&p, wheel(0.0, 3.0, modifiers));
        assert!(out.view_changed);
        assert!((rig.view.zoom / z - 1.0015f32.powf(120.0)).abs() < 1e-3);
        let (a, b) = (before.unwrap(), out.hovered_pixel.unwrap());
        assert!(a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1);
        let settled = rig.view.zoom;
        for _ in 0..10 {
            rig.frame(&p, vec![]);
        }
        assert_eq!(rig.view.zoom, settled);
    }
}

#[test]
fn smooth_zoom_animates_then_settles() {
    let mut rig = Rig::new();
    let p = CanvasParams { smooth_zoom: true, ..params(Some(&BIG)) };
    rig.hover(&p, 400.0, 300.0);
    let start = rig.view.zoom;
    let target = start * 1.0015f32.powf(120.0);
    rig.frame(&p, wheel(0.0, 3.0, Modifiers::NONE));
    assert!(rig.view.zoom > start && rig.view.zoom < target);
    assert_eq!(rig.repaint, Duration::ZERO);
    for _ in 0..60 {
        rig.frame(&p, vec![]);
    }
    assert!((rig.view.zoom - target).abs() < 1e-5);
    assert!(rig.canvas.anim.is_none());
}

#[test]
fn external_view_change_cancels_animation() {
    let mut rig = Rig::new();
    let p = CanvasParams { smooth_zoom: true, ..params(Some(&BIG)) };
    rig.hover(&p, 400.0, 300.0);
    rig.frame(&p, wheel(0.0, 3.0, Modifiers::NONE));
    let vp = rig.canvas.viewport();
    rig.view.set_mode(ZoomMode::Actual, [4000.0, 3000.0], vp);
    rig.frame(&p, vec![]);
    assert_eq!((rig.view.zoom, rig.view.mode), (1.0, ZoomMode::Actual));
}

#[test]
fn pinch_and_shift_wheel() {
    let mut rig = Rig::new();
    let p = params(Some(&BIG));
    rig.view.mode = ZoomMode::Actual;
    rig.hover(&p, 400.0, 300.0);
    rig.frame(&p, vec![Event::Zoom(1.5)]);
    assert!((rig.view.zoom - 1.5).abs() < 1e-6);
    rig.view.set_mode(ZoomMode::Actual, [4000.0, 3000.0], [800.0, 600.0]);
    let x = rig.view.center[0];
    rig.frame(&p, wheel(0.0, 1.0, Modifiers::SHIFT));
    assert_eq!(rig.view.zoom, 1.0);
    assert!(rig.view.center[0] < x);
}

#[test]
fn drag_pans() {
    let mut rig = Rig::new();
    let p = params(Some(&BIG));
    rig.view.mode = ZoomMode::Actual;
    rig.hover(&p, 400.0, 300.0);
    rig.view.set_mode(ZoomMode::Actual, [4000.0, 3000.0], [800.0, 600.0]);
    let c = rig.view.center;
    rig.frame(&p, vec![press(400.0, 300.0, PointerButton::Primary, true)]);
    rig.frame(&p, vec![Event::PointerMoved(pos2(450.0, 320.0))]);
    rig.frame(&p, vec![Event::PointerMoved(pos2(500.0, 340.0))]);
    let out = rig.frame(&p, vec![press(500.0, 340.0, PointerButton::Primary, false)]);
    assert!(rig.view.center[0] < c[0] && rig.view.center[1] < c[1]);
    assert!(out.commands.is_empty());
}

#[test]
fn double_click_toggles_fit_and_actual() {
    let mut rig = Rig::new();
    let p = params(Some(&BIG));
    rig.hover(&p, 400.0, 300.0);
    for mode in [ZoomMode::Actual, ZoomMode::Fit] {
        rig.click(&p, 400.0, 300.0, PointerButton::Primary);
        rig.click(&p, 400.0, 300.0, PointerButton::Primary);
        assert_eq!(rig.view.mode, mode);
        rig.time += 2.0;
        rig.frame(&p, vec![]);
    }
}

#[test]
fn edge_clicks_and_buttons_navigate() {
    let mut rig = Rig::new();
    let p = params(Some(&BIG));
    rig.hover(&p, 10.0, 300.0);
    assert_eq!(rig.click(&p, 10.0, 300.0, PointerButton::Primary), [Command::Prev]);
    assert_eq!(rig.click(&p, 790.0, 300.0, PointerButton::Primary), [Command::Next]);
    assert_eq!(rig.click(&p, 790.0, 300.0, PointerButton::Primary), [Command::Next]);
    assert_eq!(rig.view.mode, ZoomMode::Fit);
    assert_eq!(rig.click(&p, 400.0, 300.0, PointerButton::Middle), [Command::ZoomFit]);
    assert_eq!(rig.click(&p, 400.0, 300.0, PointerButton::Extra1), [Command::Prev]);
    assert_eq!(rig.click(&p, 400.0, 300.0, PointerButton::Extra2), [Command::Next]);

    rig.view.set_mode(ZoomMode::Actual, [4000.0, 3000.0], [800.0, 600.0]);
    assert!(rig.click(&p, 10.0, 300.0, PointerButton::Primary).is_empty());
}

#[test]
fn dismissing_the_context_menu_does_not_navigate() {
    let mut rig = Rig::new();
    let p = params(Some(&BIG));
    rig.hover(&p, 300.0, 300.0);
    rig.click(&p, 300.0, 300.0, PointerButton::Secondary);
    rig.frame(&p, vec![]);
    assert!(rig.canvas.menu_open);
    assert!(rig.click(&p, 10.0, 300.0, PointerButton::Primary).is_empty());
    rig.time += 2.0;
    rig.frame(&p, vec![]);
    assert!(!rig.canvas.menu_open);
    assert_eq!(rig.click(&p, 10.0, 300.0, PointerButton::Primary), [Command::Prev]);
}

#[test]
fn loading_bar_waits_for_grace_period_and_idle_does_not_repaint() {
    let mut rig = Rig::new();
    let p = CanvasParams { loading: true, ..params(None) };
    for _ in 0..4 {
        rig.frame(&p, vec![]);
    }
    assert!(rig.repaint > Duration::ZERO && rig.repaint <= Duration::from_millis(150));
    for _ in 0..12 {
        rig.frame(&p, vec![]);
    }
    assert_eq!(rig.repaint, Duration::ZERO);
    for _ in 0..4 {
        rig.frame(&params(None), vec![]);
    }
    assert!(rig.repaint > Duration::from_secs(1));
}
