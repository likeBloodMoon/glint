//! Ctrl+K command palette with fuzzy search.

mod fuzzy;

pub use fuzzy::{fuzzy_score, rank};

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    pos2, vec2, Align, Align2, Color32, Context, Event, FontId, Frame, Id, Key, Margin, Modal, Modifiers, Rect,
    ScrollArea, Sense, TextEdit, TextStyle, Ui, Vec2,
};
use glint_core::Command;

const WIDTH: f32 = 520.0;
const TOP: f32 = 64.0;
const MARGIN: i8 = 8;
const ROW_HEIGHT: f32 = 32.0;
const ROW_PADDING: f32 = 10.0;
const MAX_ROWS: usize = 9;

/// One runnable entry; `hint` is the shortcut text or empty.
#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub label: String,
    pub hint: String,
    pub command: Command,
}

/// Command palette state.
#[derive(Debug, Default)]
pub struct Palette {
    open: bool,
    just_opened: bool,
    query: String,
    selected: usize,
}

#[derive(Default)]
struct Keys {
    delta: i64,
    run: bool,
    close: bool,
}

impl Keys {
    fn consume(ctx: &Context) -> Self {
        ctx.input_mut(|i| Self {
            delta: i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as i64
                - i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as i64,
            run: i.consume_key(Modifiers::NONE, Key::Enter),
            close: i.consume_key(Modifiers::NONE, Key::Escape),
        })
    }
}

/// Drops whatever keyboard input is left so nothing below the palette reacts to it.
fn swallow_keyboard(ctx: &Context) {
    ctx.input_mut(|i| {
        i.events.retain(|e| {
            !matches!(
                e,
                Event::Key { pressed: true, .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
            )
        })
    });
}

fn step(selected: usize, delta: i64, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected.min(len - 1) as i64 + delta).rem_euclid(len as i64) as usize
}

impl Palette {
    /// A closed palette.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens with an empty query; the text field takes focus on the next frame.
    pub fn open(&mut self) {
        *self = Self { open: true, just_opened: true, ..Self::default() };
    }

    /// Closes without running anything.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the palette is showing.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Draws the palette if open; returns the command the user ran, having closed itself.
    ///
    /// While open, all key presses, typed text and clipboard events are removed from the input.
    pub fn show(&mut self, ctx: &Context, items: &[PaletteItem]) -> Option<Command> {
        if !self.open {
            return None;
        }
        // Input from the opening frame belongs to whatever opened the palette.
        let just_opened = std::mem::take(&mut self.just_opened);
        if just_opened {
            swallow_keyboard(ctx);
        }
        let keys = Keys::consume(ctx);

        let id = Id::new("glint_palette");
        let screen = ctx.screen_rect();
        let width = WIDTH.min(screen.width() - 16.0).max(80.0);
        let top = TOP.min(screen.height() * 0.1);
        let modal = Modal::new(id)
            .area(Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, top)).fade_in(false))
            .backdrop_color(Color32::from_black_alpha(110))
            .frame(Frame::popup(&ctx.style()).inner_margin(Margin::same(MARGIN)))
            .show(ctx, |ui| {
                ui.set_width(width - 2.0 * f32::from(MARGIN));
                self.contents(ui, items, &keys, just_opened, screen.bottom() - f32::from(MARGIN) * 2.0)
            });

        swallow_keyboard(ctx);
        if modal.inner.is_some() || keys.close || modal.backdrop_response.clicked() {
            self.close();
            ctx.request_repaint();
        }
        if keys.close {
            return None;
        }
        modal.inner
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        items: &[PaletteItem],
        keys: &Keys,
        just_opened: bool,
        bottom: f32,
    ) -> Option<Command> {
        let edit = ui.add(
            TextEdit::singleline(&mut self.query)
                .id(Id::new("glint_palette_query"))
                .hint_text("Type a command…")
                .font(TextStyle::Body)
                .margin(Margin::symmetric(ROW_PADDING as i8, 7))
                .desired_width(f32::INFINITY)
                .lock_focus(true),
        );
        if !edit.has_focus() {
            edit.request_focus();
        }
        let reset = just_opened || edit.changed();
        if reset {
            self.selected = 0;
        }

        let hits = rank(&self.query, items);
        self.selected = step(self.selected, keys.delta, hits.len());
        if hits.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
            ui.painter().text(
                rect.left_center() + vec2(ROW_PADDING, 0.0),
                Align2::LEFT_CENTER,
                "No matching commands",
                TextStyle::Body.resolve(ui.style()),
                ui.visuals().weak_text_color(),
            );
            return None;
        }

        let max_height = (bottom - ui.cursor().top()).clamp(ROW_HEIGHT, MAX_ROWS as f32 * ROW_HEIGHT);
        let mut area = ScrollArea::vertical().max_height(max_height).min_scrolled_height(max_height);
        area = area.auto_shrink([false, true]);
        if reset {
            area = area.vertical_scroll_offset(0.0);
        }
        let pointer_moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
        let clicked = area
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().left_top();
                let row_width = ui.available_width();
                ui.set_height(hits.len() as f32 * ROW_HEIGHT);
                let row_rect = |row: usize| {
                    Rect::from_min_size(
                        pos2(origin.x, origin.y + row as f32 * ROW_HEIGHT),
                        vec2(row_width, ROW_HEIGHT),
                    )
                };

                if keys.delta != 0 {
                    ui.scroll_to_rect_animation(
                        row_rect(self.selected),
                        None,
                        egui::style::ScrollAnimation::none(),
                    );
                    ui.ctx().request_repaint();
                }

                let first = (viewport.top() / ROW_HEIGHT).floor().max(0.0) as usize;
                let last = ((viewport.bottom() / ROW_HEIGHT).ceil().max(0.0) as usize).min(hits.len());
                let responses: Vec<_> = (first..last)
                    .map(|row| (row, ui.interact(row_rect(row), ui.id().with(row), Sense::CLICK)))
                    .collect();
                // A resting pointer must not fight the arrow keys as rows scroll beneath it.
                if pointer_moved {
                    if let Some((row, _)) = responses.iter().find(|(_, r)| r.hovered()) {
                        self.selected = *row;
                    }
                }
                let mut clicked = None;
                for (row, response) in responses {
                    let Some((item, matched)) = hits.get(row) else { continue };
                    paint_row(ui, response.rect, item, matched, row == self.selected);
                    if response.clicked() {
                        clicked = Some(row);
                    }
                }
                clicked
            })
            .inner;

        let run = clicked.or(keys.run.then_some(self.selected))?;
        hits.get(run).map(|(item, _)| item.command.clone())
    }
}

fn paint_row(ui: &Ui, rect: Rect, item: &PaletteItem, matched: &[usize], selected: bool) {
    let visuals = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, visuals.widgets.hovered.corner_radius, visuals.widgets.hovered.weak_bg_fill);
    }
    let font = TextStyle::Body.resolve(ui.style());
    let inner = rect.shrink2(vec2(ROW_PADDING, 0.0));
    let mut label_width = inner.width();
    if !item.hint.is_empty() {
        let hint = ui.painter().layout_no_wrap(item.hint.clone(), font.clone(), visuals.weak_text_color());
        label_width -= hint.size().x + ROW_PADDING;
        let pos = pos2(inner.right() - hint.size().x, inner.center().y - hint.size().y * 0.5);
        ui.painter().galley(pos, hint, visuals.weak_text_color());
    }

    let text = if selected { visuals.strong_text_color() } else { visuals.text_color() };
    let mut job = highlight(&item.label, matched, font, text, visuals.hyperlink_color);
    job.wrap = TextWrapping::truncate_at_width(label_width.max(0.0));
    let galley = ui.fonts(|f| f.layout_job(job));
    let pos = pos2(inner.left(), inner.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, text);
}

/// `matched` holds ascending char indices into `label`.
fn highlight(label: &str, matched: &[usize], font: FontId, text: Color32, accent: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut append = |run: &str, hit: bool| {
        if !run.is_empty() {
            let color = if hit { accent } else { text };
            job.append(run, 0.0, TextFormat { font_id: font.clone(), color, valign: Align::Center, ..Default::default() });
        }
    };
    let mut matched = matched.iter().copied().peekable();
    let (mut start, mut run_hit) = (0, false);
    for (index, (byte, _)) in label.char_indices().enumerate() {
        let hit = matched.next_if_eq(&index).is_some();
        if hit != run_hit {
            append(&label[start..byte], run_hit);
            (start, run_hit) = (byte, hit);
        }
    }
    append(&label[start..], run_hit);
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, RawInput};

    fn items() -> Vec<PaletteItem> {
        Command::all()
            .into_iter()
            .map(|c| PaletteItem { label: c.label().to_owned(), hint: "Ctrl+X".to_owned(), command: c })
            .collect()
    }

    fn key(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    struct Harness {
        ctx: Context,
        palette: Palette,
        items: Vec<PaletteItem>,
        leaked: usize,
    }

    impl Harness {
        fn opened() -> Self {
            let mut h = Self { ctx: Context::default(), palette: Palette::new(), items: items(), leaked: 0 };
            h.palette.open();
            h.frame(vec![]);
            h.frame(vec![]);
            h
        }

        fn frame(&mut self, events: Vec<Event>) -> Option<Command> {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0)));
            let mut out = None;
            let _ = self.ctx.run(RawInput { screen_rect, events, ..Default::default() }, |ctx| {
                out = self.palette.show(ctx, &self.items);
                self.leaked = ctx.input(|i| i.events.iter().filter(|e| !matches!(e, Event::PointerMoved(_))).count());
            });
            out
        }

        fn click(&mut self, pos: Pos2) -> Option<Command> {
            self.frame(vec![Event::PointerMoved(pos)]);
            let button = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![button(true)]).or_else(|| self.frame(vec![button(false)]))
        }
    }

    #[test]
    fn step_wraps() {
        assert_eq!(step(0, -1, 5), 4);
        assert_eq!(step(4, 1, 5), 0);
        assert_eq!(step(9, 0, 3), 2);
        assert_eq!(step(3, 1, 0), 0);
    }

    #[test]
    fn highlight_runs_follow_char_indices() {
        let job = highlight("Őz és", &[0, 3, 4], FontId::default(), Color32::WHITE, Color32::RED);
        let runs: Vec<_> =
            job.sections.iter().map(|s| (&job.text[s.byte_range.clone()], s.format.color == Color32::RED)).collect();
        assert_eq!(runs, [("Ő", true), ("z ", false), ("és", true)]);
        assert!(highlight("", &[], FontId::default(), Color32::WHITE, Color32::RED).sections.is_empty());
    }

    #[test]
    fn closed_palette_leaves_input_alone() {
        let mut palette = Palette::new();
        let ctx = Context::default();
        let input = RawInput { events: vec![key(Key::Enter)], ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            assert_eq!(palette.show(ctx, &items()), None);
            assert!(ctx.input(|i| i.key_pressed(Key::Enter)));
        });
        assert!(!palette.is_open());
    }

    #[test]
    fn smoke_default_input_and_no_items() {
        let mut palette = Palette::new();
        palette.open();
        let ctx = Context::default();
        for _ in 0..3 {
            let _ = ctx.run(RawInput::default(), |ctx| assert_eq!(palette.show(ctx, &[]), None));
        }
        assert!(palette.is_open());
    }

    #[test]
    fn typing_then_enter_runs_best_match() {
        let mut h = Harness::opened();
        h.frame(vec![key(Key::ArrowDown)]);
        assert_eq!(h.palette.selected, 1);
        h.frame(vec![Event::Text("zi".into()), key(Key::Z), key(Key::Delete)]);
        assert_eq!((h.palette.query.as_str(), h.palette.selected, h.leaked), ("zi", 0, 0));
        assert_eq!(h.frame(vec![key(Key::Enter)]), Some(Command::ZoomIn));
        assert!(!h.palette.is_open());
        h.palette.open();
        assert!(h.palette.query.is_empty());
    }

    #[test]
    fn opening_keystroke_is_not_typed_or_run() {
        let mut h = Harness::opened();
        h.palette.open();
        assert_eq!(h.frame(vec![Event::Text("/".into()), key(Key::Enter)]), None);
        h.frame(vec![]);
        assert!(h.palette.is_open() && h.palette.query.is_empty());
    }

    #[test]
    fn enter_without_matches_stays_open() {
        let mut h = Harness::opened();
        h.frame(vec![Event::Text("qqqq".into())]);
        assert_eq!(h.frame(vec![key(Key::Enter)]), None);
        assert!(h.palette.is_open());
    }

    #[test]
    fn escape_closes() {
        let mut h = Harness::opened();
        assert_eq!(h.frame(vec![key(Key::Escape)]), None);
        assert!(!h.palette.is_open());
        assert_eq!(h.leaked, 0);
    }

    #[test]
    fn scrim_click_closes_and_panel_click_does_not() {
        let mut h = Harness::opened();
        assert_eq!(h.click(pos2(500.0, 66.0)), None);
        assert!(h.palette.is_open());
        assert_eq!(h.click(pos2(20.0, 600.0)), None);
        assert!(!h.palette.is_open());
    }

    #[test]
    fn hover_selects_and_click_runs() {
        let mut h = Harness::opened();
        let pos = pos2(500.0, 250.0);
        h.frame(vec![Event::PointerMoved(pos)]);
        h.frame(vec![Event::PointerMoved(pos + vec2(1.0, 0.0))]);
        let row = h.palette.selected;
        assert!(row > 0);
        let expected = h.items[row].command.clone();
        assert_eq!(h.click(pos), Some(expected));
        assert!(!h.palette.is_open());
    }

    #[test]
    fn keyboard_selection_scrolls_into_view() {
        let mut h = Harness::opened();
        h.frame(vec![key(Key::ArrowUp)]);
        assert_eq!(h.palette.selected, h.items.len() - 1);
        h.frame(vec![]);
        h.frame(vec![]);
        let pos = pos2(500.0, 250.0);
        h.frame(vec![Event::PointerMoved(pos)]);
        h.frame(vec![Event::PointerMoved(pos + vec2(1.0, 0.0))]);
        let row = h.palette.selected;
        assert!(row >= h.items.len() - MAX_ROWS, "row {row} is under the pointer");
    }
}
