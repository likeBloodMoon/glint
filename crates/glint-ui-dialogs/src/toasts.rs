use egui::{pos2, vec2, Align2, Area, Color32, Context, CursorIcon, Id, Order, Painter, Pos2, Rect, Sense, Stroke};

const LIFE: f64 = 3.5;
const LIFE_ERROR: f64 = 6.0;
const FADE: f64 = 0.3;
const MAX_TOASTS: usize = 5;

/// Severity of a toast; picks its icon, colour and lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

struct Toast {
    id: u64,
    kind: ToastKind,
    text: String,
    /// Set the first time the toast is on screen, so an idle app does not eat into its lifetime.
    born: Option<f64>,
}

impl Toast {
    fn remaining(&self, now: f64) -> f64 {
        let life = if self.kind == ToastKind::Error { LIFE_ERROR } else { LIFE };
        life - (now - self.born.unwrap_or(now))
    }

    fn alpha(&self, now: f64) -> f32 {
        (self.remaining(now) / FADE).clamp(0.0, 1.0) as f32
    }
}

/// Timing and ordering, oldest first. Knows nothing about egui.
#[derive(Default)]
struct Queue {
    items: Vec<Toast>,
    next_id: u64,
}

impl Queue {
    fn push(&mut self, kind: ToastKind, text: String) {
        if self.items.len() >= MAX_TOASTS {
            self.items.remove(0);
        }
        self.items.push(Toast { id: self.next_id, kind, text, born: None });
        self.next_id += 1;
    }

    fn tick(&mut self, now: f64) {
        self.items.retain_mut(|t| {
            t.born.get_or_insert(now);
            t.remaining(now) > 0.0
        });
    }

    fn dismiss(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
    }

    /// Seconds until something changes on screen; 0 while a toast is fading.
    fn next_change(&self, now: f64) -> Option<f64> {
        self.items.iter().map(|t| (t.remaining(now) - FADE).max(0.0)).min_by(f64::total_cmp)
    }
}

/// Short-lived messages stacked at the bottom centre of the window.
#[derive(Default)]
pub struct Toasts {
    queue: Queue,
}

impl Toasts {
    /// An empty stack.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a message; its lifetime starts when it is first shown.
    pub fn push(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.queue.push(kind, text.into());
    }

    /// True when nothing is on screen or waiting to be.
    pub fn is_empty(&self) -> bool {
        self.queue.items.is_empty()
    }

    /// Draws the stack above any bottom panels, expires old messages and handles click-to-dismiss.
    pub fn show(&mut self, ctx: &Context) {
        if self.is_empty() {
            return;
        }
        let now = ctx.input(|i| i.time);
        self.queue.tick(now);

        let mut bounds = ctx.available_rect();
        if bounds.width() < 200.0 || bounds.height() < 120.0 {
            bounds = ctx.screen_rect();
        }
        let style = ctx.style();
        let visuals = &style.visuals;
        let font = egui::TextStyle::Body.resolve(&style);
        let max_text = (bounds.width() - 100.0).clamp(80.0, 480.0);
        let mut bottom = bounds.bottom() - 24.0;
        let mut dismissed = None;

        for toast in self.queue.items.iter().rev() {
            let galley = ctx.fonts(|f| f.layout(toast.text.clone(), font.clone(), Color32::PLACEHOLDER, max_text));
            let size = vec2(galley.size().x + 50.0, galley.size().y + 18.0);
            let rect = Align2::CENTER_BOTTOM.anchor_size(pos2(bounds.center().x, bottom), size);
            bottom = rect.top() - 8.0;

            let clicked = Area::new(Id::new(("glint_toast", toast.id)))
                .order(Order::Foreground)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    ui.multiply_opacity(toast.alpha(now));
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let painter = ui.painter();
                    painter.add(visuals.popup_shadow.as_shape(rect, 8));
                    painter.rect(rect, 8, visuals.window_fill, visuals.window_stroke, egui::StrokeKind::Inside);
                    paint_icon(painter, pos2(rect.left() + 20.0, rect.center().y), toast.kind, visuals);
                    painter.galley(pos2(rect.left() + 36.0, rect.top() + 9.0), galley, visuals.text_color());
                    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
                })
                .inner;
            if clicked {
                dismissed = Some(toast.id);
            }
        }

        if let Some(id) = dismissed {
            self.queue.dismiss(id);
            ctx.request_repaint();
        }
        match self.queue.next_change(now) {
            Some(wait) if wait > 0.0 => ctx.request_repaint_after_secs(wait as f32),
            Some(_) => ctx.request_repaint(),
            None => {}
        }
    }
}

fn paint_icon(painter: &Painter, c: Pos2, kind: ToastKind, visuals: &egui::Visuals) {
    let color = match kind {
        ToastKind::Info => visuals.hyperlink_color,
        ToastKind::Success if visuals.dark_mode => Color32::from_rgb(90, 200, 120),
        ToastKind::Success => Color32::from_rgb(24, 135, 60),
        ToastKind::Error => visuals.error_fg_color,
    };
    let stroke = Stroke::new(1.5_f32, color);
    painter.circle_stroke(c, 7.5, stroke);
    match kind {
        ToastKind::Info => {
            painter.line_segment([c + vec2(0.0, -0.5), c + vec2(0.0, 4.0)], stroke);
            painter.rect_filled(Rect::from_center_size(c + vec2(0.0, -3.2), vec2(1.8, 1.8)), 0, color);
        }
        ToastKind::Success => {
            painter.line_segment([c + vec2(-3.2, 0.2), c + vec2(-0.8, 2.6)], stroke);
            painter.line_segment([c + vec2(-0.8, 2.6), c + vec2(3.4, -2.4)], stroke);
        }
        ToastKind::Error => {
            painter.line_segment([c + vec2(-2.6, -2.6), c + vec2(2.6, 2.6)], stroke);
            painter.line_segment([c + vec2(-2.6, 2.6), c + vec2(2.6, -2.6)], stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::frame;
    use egui::{Event, Modifiers, PointerButton};

    fn texts(q: &Queue) -> Vec<&str> {
        q.items.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn expires_by_kind_and_keeps_order() {
        let mut q = Queue::default();
        q.push(ToastKind::Error, "e".into());
        q.push(ToastKind::Info, "i".into());
        q.tick(100.0);
        q.push(ToastKind::Success, "s".into());
        q.tick(102.0);
        assert_eq!(texts(&q), ["e", "i", "s"]);
        q.tick(103.5);
        assert_eq!(texts(&q), ["e", "s"]);
        q.tick(105.5);
        assert_eq!(texts(&q), ["e"]);
        q.tick(106.0);
        assert!(q.items.is_empty());
        assert_eq!(q.next_change(106.0), None);
    }

    #[test]
    fn fades_only_at_the_end() {
        let mut q = Queue::default();
        q.push(ToastKind::Info, "i".into());
        q.tick(0.0);
        assert_eq!(q.items[0].alpha(3.0), 1.0);
        assert!((q.items[0].alpha(3.35) - 0.5).abs() < 1e-3);
        assert!((q.next_change(1.0).unwrap() - 2.2).abs() < 1e-9);
        assert_eq!(q.next_change(3.4), Some(0.0));
    }

    #[test]
    fn overflow_drops_the_oldest() {
        let mut q = Queue::default();
        for n in 0..MAX_TOASTS + 2 {
            q.push(ToastKind::Info, n.to_string());
        }
        assert_eq!(texts(&q), ["2", "3", "4", "5", "6"]);
        q.dismiss(4);
        assert_eq!(texts(&q), ["2", "3", "5", "6"]);
    }

    #[test]
    fn shows_expires_and_dismisses_newest_at_bottom() {
        let ctx = Context::default();
        let mut toasts = Toasts::new();
        assert!(toasts.is_empty());
        for kind in [ToastKind::Info, ToastKind::Success, ToastKind::Error] {
            toasts.push(kind, format!("{kind:?}"));
        }
        for n in 0..3 {
            frame(&ctx, n as f64 * 0.1, vec![], |ctx| toasts.show(ctx));
        }
        let pos = pos2(500.0, 660.0);
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&ctx, 0.3, vec![Event::PointerMoved(pos)], |ctx| toasts.show(ctx));
        frame(&ctx, 0.4, vec![button(true)], |ctx| toasts.show(ctx));
        frame(&ctx, 0.5, vec![button(false)], |ctx| toasts.show(ctx));
        assert_eq!(texts(&toasts.queue), ["Info", "Success"]);
        frame(&ctx, 10.0, vec![], |ctx| toasts.show(ctx));
        assert!(toasts.is_empty());
    }
}
