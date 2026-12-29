use super::*;
use egui::{pos2, vec2, Modifiers, RawInput, TextureId};

const A: CanvasImage = CanvasImage { texture: TextureId::User(1), size: [6000, 4000] };
const B: CanvasImage = CanvasImage { texture: TextureId::User(2), size: [6000, 4000] };
const HALF: CanvasImage = CanvasImage { texture: TextureId::User(3), size: [3000, 2000] };
const TINY: CanvasImage = CanvasImage { texture: TextureId::User(4), size: [40, 90] };
const EMPTY: CanvasImage = CanvasImage { texture: TextureId::User(5), size: [0, 10] };
const LONG: &str = "a very long file name that will never fit under a narrow pane, not even remotely (copy 2).jpeg";

fn pane(image: Option<&CanvasImage>) -> Pane<'_> {
    Pane { image, caption: "IMG_0001.jpg", detail: "6000 x 4000  ·  3 / 120", rating: 3, loading: image.is_none() }
}

fn params<'a>(panes: &'a [Pane<'a>]) -> CompareParams<'a> {
    CompareParams {
        panes,
        active: 0,
        background: Some(Color32::BLACK),
        dark: true,
        pixel_grid: true,
        smooth_zoom: false,
    }
}

struct Rig {
    ctx: egui::Context,
    compare: Compare,
    view: View,
    time: f64,
    screen: Vec2,
    ppp: f32,
    repaint: Duration,
}

impl Rig {
    fn new(screen: Vec2) -> Self {
        Self {
            ctx: egui::Context::default(),
            compare: Compare::new(),
            view: View::default(),
            time: 0.0,
            screen,
            ppp: 1.0,
            repaint: Duration::MAX,
        }
    }

    fn frame(&mut self, p: &CompareParams<'_>, events: Vec<Event>) -> CompareResponse {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        if let Some(v) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            v.native_pixels_per_point = Some(self.ppp);
        }
        let mut out = CompareResponse::default();
        let full = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| out = self.compare.show(ui, &mut self.view, p));
        });
        self.repaint = full.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.ctx.tessellate(full.shapes, full.pixels_per_point);
        out
    }

    fn hover(&mut self, p: &CompareParams<'_>, at: Pos2) -> CompareResponse {
        self.frame(p, vec![]);
        self.frame(p, vec![Event::PointerMoved(at)])
    }

    fn click(&mut self, p: &CompareParams<'_>, at: Pos2, button: PointerButton) -> CompareResponse {
        self.frame(p, vec![Event::PointerMoved(at)]);
        let mut out = self.frame(p, vec![press(at, button, true)]);
        let up = self.frame(p, vec![press(at, button, false)]);
        out.activate = out.activate.or(up.activate);
        out.commands.extend(up.commands);
        out
    }

    /// Image point of pane `i` under a screen position.
    fn image_point(&self, p: &CompareParams<'_>, i: usize, at: Pos2) -> [f32; 2] {
        let rects = geom::pane_rects(Rect::from_min_size(Pos2::ZERO, self.screen), p.panes.len(), self.ppp);
        let vp = self.compare.pane_viewport();
        let img = self.compare.sizes[i].unwrap();
        geom::pane_view(&self.view, self.compare.reference_size().unwrap(), img, vp)
            .screen_to_image(geom::to_pane(at, rects[i], self.ppp), vp)
    }
}

fn press(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
}

fn wheel(y: f32) -> Vec<Event> {
    vec![Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, y), modifiers: Modifiers::NONE }]
}

fn assert_near(a: [f32; 2], b: [f32; 2], tolerance: f32) {
    assert!((a[0] - b[0]).abs() <= tolerance && (a[1] - b[1]).abs() <= tolerance, "{a:?} != {b:?}");
}

fn free(zoom: f32, center: [f32; 2]) -> View {
    View { zoom, center, mode: ZoomMode::Free }
}

#[test]
fn panes_are_equal_disjoint_and_pixel_aligned() {
    for ppp in [1.0, 1.25, 1.5, 2.0] {
        for (w, h) in [(600.0, 400.0), (1001.0, 777.0), (2560.0, 1400.0)] {
            let area = Rect::from_min_size(pos2(3.0, 41.0), vec2(w, h));
            for n in 1..=4 {
                let r = geom::pane_rects(area, n, ppp);
                for i in 0..n {
                    assert!((r[i].size() - r[0].size()).length() < 1e-2);
                    assert!(area.expand(0.51).contains_rect(r[i]));
                    let x = r[i].left() * ppp;
                    assert!((x - x.round()).abs() < 1e-2);
                    for j in 0..i {
                        assert!(!r[i].intersect(r[j]).is_positive());
                    }
                }
                assert!(r[n..].iter().all(|r| *r == Rect::ZERO));
            }
            let two = geom::pane_rects(area, 2, ppp);
            assert_eq!(two[0].top(), two[1].top());
            let three = geom::pane_rects(area, 3, ppp);
            assert_eq!(three[2].left(), three[0].left());
            assert!(three[2].top() > three[0].bottom());
        }
    }
    let none = geom::pane_rects(Rect::from_min_size(Pos2::ZERO, vec2(1.0, 0.0)), 4, 1.0);
    assert!(none.iter().all(|r| r.width() >= 0.0 && r.height() >= 0.0));
}

#[test]
fn pane_view_keeps_relative_position() {
    let v = geom::pane_view(&free(1.0, [1500.0, 1000.0]), [6000.0, 4000.0], [3000.0, 2000.0], [500.0, 500.0]);
    assert_eq!((v.zoom, v.center), (1.0, [750.0, 500.0]));
    let same = geom::pane_view(&free(1.0, [1500.0, 1000.0]), [6000.0, 4000.0], [6000.0, 4000.0], [500.0, 500.0]);
    assert_near(same.center, [1500.0, 1000.0], 1e-2);
}

#[test]
fn shared_clamp_matches_view_for_equal_sizes() {
    let (img, vp) = ([6000.0, 4000.0], [800.0, 600.0]);
    let sizes = [Some(img), Some(img), None, None];
    for center in [[-50.0, 9000.0], [3000.0, 2000.0], [5900.0, 10.0], [f32::NAN, 0.0]] {
        for zoom in [0.05, 0.14, 0.5, 1.0, 20.0] {
            let (mut a, mut b) = (free(zoom, center), free(zoom, center));
            a.clamp(img, vp);
            geom::clamp_shared(&mut b, img, &sizes, vp);
            assert_near(a.center, b.center, 0.01);
            let once = b;
            geom::clamp_shared(&mut b, img, &sizes, vp);
            assert_eq!(b, once);
        }
    }
}

#[test]
fn larger_second_picture_stays_pannable() {
    let (small, big, vp) = ([400.0, 400.0], [4000.0, 4000.0], [800.0, 600.0]);
    let sizes = [Some(small), Some(big), None, None];
    let mut v = free(1.0, [200.0, 200.0]);
    geom::pan(&mut v, [-100.0, 50.0], big, small, &sizes, vp);
    assert_near(geom::pane_view(&v, small, big, vp).center, [2100.0, 1950.0], 0.01);
    assert_eq!(geom::pane_view(&v, small, small, vp).center, [200.0, 200.0]);
    geom::zoom_about(&mut v, 1.1, [10.0, 10.0], small, small, &sizes, vp);
    assert_near(geom::pane_view(&v, small, big, vp).center, [2100.0, 1950.0], 0.01);
}

#[test]
fn zoom_about_keeps_the_point_in_any_pane() {
    let (a, b, vp) = ([6000.0, 4000.0], [3000.0, 2500.0], [700.0, 500.0]);
    let sizes = [Some(a), Some(b), None, None];
    for img in [a, b] {
        let mut v = free(1.0, [3000.0, 2000.0]);
        let at = [123.0, 456.0];
        let before = geom::pane_view(&v, a, img, vp).screen_to_image(at, vp);
        for zoom in [1.3, 4.0, 40.0, 2.0] {
            geom::zoom_about(&mut v, zoom, at, img, a, &sizes, vp);
            assert_near(geom::pane_view(&v, a, img, vp).screen_to_image(at, vp), before, 0.05);
        }
    }
}

#[test]
fn elides_in_the_middle() {
    let width = |s: &str| s.chars().count() as f32;
    assert_eq!(caption::elide_middle("short.jpg", 9.0, width), "short.jpg");
    assert_eq!(caption::elide_middle("abcdefghij.jpg", 9.0, width), "abcd….jpg");
    assert_eq!(caption::elide_middle("žluťoučký.jpg", 4.0, width), "žl…g");
    assert_eq!(caption::elide_middle("abc", 1.0, width), "…");
    assert_eq!(caption::elide_middle("abc", 0.0, width), "");
    assert_eq!(caption::elide_middle("", 0.0, width), "");
}

#[test]
fn detail_gives_way_to_the_name() {
    assert!(caption::rooms(600.0, 130.0, 5).1);
    assert!(!caption::rooms(180.0, 130.0, 0).1);
    assert!(!caption::rooms(600.0, 0.0, 0).1);
    assert_eq!(caption::rooms(5.0, 130.0, 9).0, 0.0);
}

#[test]
fn smoke_all_layouts() {
    let images = [Some(&A), None, Some(&TINY), Some(&HALF), Some(&EMPTY)];
    for (w, h) in [(600.0, 400.0), (1280.0, 800.0), (2560.0, 1400.0), (30.0, 20.0), (0.0, 0.0)] {
        for ppp in [1.0, 1.5] {
            for n in 0..=5 {
                for shift in 0..images.len() {
                    let mut rig = Rig::new(vec2(w, h));
                    rig.ppp = ppp;
                    let panes: Vec<_> = (0..n)
                        .map(|i| Pane {
                            caption: if i % 2 == 0 { LONG } else { "" },
                            rating: i as u8 * 2,
                            ..pane(images[(i + shift) % images.len()])
                        })
                        .collect();
                    let p = CompareParams { background: None, active: n, ..params(&panes) };
                    for zoom in [0.01, 1.0, 64.0, f32::NAN] {
                        rig.view = free(zoom, [10.0, f32::NAN]);
                        rig.hover(&p, pos2(w * 0.7, h * 0.4));
                        rig.frame(&p, wheel(1.0));
                        if rig.compare.reference_size().is_some() {
                            assert!(rig.view.zoom.is_finite() && rig.view.center[1].is_finite());
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn fits_first_picture_into_one_pane_above_the_caption() {
    let mut rig = Rig::new(vec2(1202.0, 628.0));
    let panes = [pane(Some(&A)), pane(Some(&B))];
    rig.frame(&params(&panes), vec![]);
    assert_eq!(rig.compare.pane_viewport(), [600.0, 600.0]);
    assert!((rig.view.zoom - 0.1).abs() < 1e-6);
    assert_eq!(rig.view.center, [3000.0, 2000.0]);
}

#[test]
fn drag_in_second_pane_moves_the_shared_view() {
    let mut rig = Rig::new(vec2(1200.0, 700.0));
    let panes = [pane(Some(&A)), pane(Some(&HALF))];
    let p = params(&panes);
    rig.view = free(1.0, [3000.0, 2000.0]);
    rig.hover(&p, pos2(900.0, 300.0));
    rig.frame(&p, vec![press(pos2(900.0, 300.0), PointerButton::Primary, true)]);
    rig.frame(&p, vec![Event::PointerMoved(pos2(860.0, 320.0))]);
    let out = rig.frame(&p, vec![press(pos2(860.0, 320.0), PointerButton::Primary, false)]);
    assert_eq!(out.activate, None);
    // 40 px in the half-size picture are 80 px of the first one.
    assert_near(rig.view.center, [3080.0, 1960.0], 0.01);
}

#[test]
fn wheel_keeps_the_point_under_the_cursor() {
    for ppp in [1.0, 1.5] {
        for (i, at) in [(0, pos2(200.0, 150.0)), (1, pos2(1100.0, 420.0))] {
            let mut rig = Rig::new(vec2(1200.0, 700.0));
            rig.ppp = ppp;
            let panes = [pane(Some(&A)), pane(Some(&HALF))];
            let p = params(&panes);
            rig.view = free(1.0, [3000.0, 2000.0]);
            assert_eq!(rig.hover(&p, at).hovered_pane, Some(i));
            let before = rig.image_point(&p, i, at);
            rig.frame(&p, wheel(3.0));
            assert!(rig.view.zoom > 1.1);
            assert_near(rig.image_point(&p, i, at), before, 0.05);
        }
    }
}

#[test]
fn smooth_zoom_settles_on_the_same_point() {
    let mut rig = Rig::new(vec2(1200.0, 700.0));
    let panes = [pane(Some(&A)), pane(Some(&B))];
    let p = CompareParams { smooth_zoom: true, ..params(&panes) };
    let at = pos2(800.0, 200.0);
    rig.view = free(1.0, [3000.0, 2000.0]);
    rig.hover(&p, at);
    let before = rig.image_point(&p, 1, at);
    rig.frame(&p, wheel(3.0));
    let target = 1.0015_f32.powf(120.0);
    assert!(rig.view.zoom > 1.0 && rig.view.zoom < target);
    for _ in 0..60 {
        rig.frame(&p, vec![]);
    }
    assert!((rig.view.zoom - target).abs() < 1e-4 && rig.compare.anim.is_none());
    assert_near(rig.image_point(&p, 1, at), before, 0.05);
    assert!(rig.repaint > Duration::from_secs(1));
}

#[test]
fn clicks_activate_and_double_click_toggles() {
    let mut rig = Rig::new(vec2(1200.0, 700.0));
    let panes = [pane(Some(&A)), pane(Some(&B))];
    let p = params(&panes);
    let (left, right) = (pos2(200.0, 200.0), pos2(900.0, 300.0));
    rig.hover(&p, right);
    assert_eq!(rig.click(&p, left, PointerButton::Primary).activate, Some(0));
    let out = rig.click(&p, right, PointerButton::Primary);
    assert_eq!((out.activate, out.commands.len()), (Some(1), 0));
    assert_eq!(rig.view.mode, ZoomMode::Fit, "quick clicks on two panes are not a double-click");
    for mode in [ZoomMode::Actual, ZoomMode::Fit] {
        rig.time += 2.0;
        rig.frame(&p, vec![]);
        rig.click(&p, right, PointerButton::Primary);
        rig.click(&p, right, PointerButton::Primary);
        assert_eq!(rig.view.mode, mode);
        rig.frame(&p, vec![]);
        assert_eq!(rig.view.mode, mode);
    }
    assert_eq!(rig.click(&p, right, PointerButton::Middle).commands, [Command::ZoomFit]);
    assert_eq!(rig.click(&p, right, PointerButton::Extra2).commands, [Command::Next]);
}

#[test]
fn position_survives_reloading_the_first_picture() {
    let mut rig = Rig::new(vec2(1200.0, 700.0));
    let full = [pane(Some(&A)), pane(Some(&B))];
    let missing = [pane(None), pane(Some(&B))];
    let half = [pane(Some(&HALF)), pane(Some(&B))];
    rig.view = free(2.0, [1500.0, 1000.0]);
    rig.frame(&params(&full), vec![]);
    rig.frame(&params(&missing), vec![]);
    assert_eq!(rig.view, free(2.0, [1500.0, 1000.0]));
    rig.frame(&params(&half), vec![]);
    assert_eq!(rig.view, free(2.0, [750.0, 500.0]));
}

#[test]
fn only_a_loading_pane_keeps_repainting() {
    let mut rig = Rig::new(vec2(1200.0, 700.0));
    let busy = [pane(Some(&A)), pane(None)];
    let idle = [pane(Some(&A)), Pane { loading: false, ..pane(None) }];
    for _ in 0..15 {
        rig.frame(&params(&busy), vec![]);
    }
    assert!(rig.repaint < Duration::from_millis(50));
    for _ in 0..5 {
        rig.frame(&params(&idle), vec![]);
    }
    assert!(rig.repaint > Duration::from_secs(1));
}
