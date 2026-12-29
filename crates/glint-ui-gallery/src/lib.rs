//! Full-window thumbnail grid with keyboard navigation and multi-selection.
//!
//! Cells have a fixed size, so layout is O(1) and only the rows on screen are ever looked at.

mod layout;
mod selection;
mod star;

use egui::epaint::RectShape;
use egui::{
    pos2, vec2, Align2, Color32, Event, FontId, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextureId, Ui, Vec2, Visuals,
};
use layout::{Grid, Nav, LABEL_H, THUMB_ASPECT};
use selection::{span, Selection};
use star::paint_star;
use std::ops::Range;

/// Smallest useful cell width.
pub const MIN_CELL: f32 = 96.0;
/// Largest useful cell width.
pub const MAX_CELL: f32 = 320.0;

/// Rows reported in [`GalleryResponse::visible`] above and below the screen, for preloading.
const OVERSCAN_ROWS: usize = 2;
const BAR_WIDTH: f32 = 12.0;
const MIN_HANDLE: f32 = 28.0;
const INSET: f32 = 6.0;
const CELL_RADIUS: f32 = 6.0;
const THUMB_RADIUS: f32 = 4.0;
const LABEL_SIZE: f32 = 12.0;
const MAX_RATING: u8 = 5;
const STAR_GAP: f32 = 1.0;
const STAR_COLOR: Color32 = Color32::from_rgb(255, 200, 60);
const PILL_COLOR: Color32 = Color32::from_black_alpha(150);
const REJECT_COLOR: Color32 = Color32::from_rgb(205, 45, 45);
const REJECTED_OPACITY: f32 = 0.45;

/// Rating and rejection drawn on a cell's thumbnail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellMark {
    /// Stars, 0 to 5.
    pub rating: u8,
    /// Dims the thumbnail and shows a red cross in place of the stars.
    pub rejected: bool,
}

/// Thumbnail grid state: scroll position, focused cell and selection.
#[derive(Clone, Debug, Default)]
pub struct Gallery {
    offset: f64,
    grid: Option<Grid>,
    count: usize,
    current: Option<usize>,
    focus: usize,
    anchor: usize,
    selection: Selection,
    /// The selection is just the cell that was clicked, so it goes away when the focus moves on.
    from_click: bool,
    reveal: bool,
    last_click: Option<usize>,
    grab: Option<f32>,
}

/// What happened in the gallery this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GalleryResponse {
    /// Show this image: it was double-clicked, or Enter was pressed while it had the focus.
    pub open: Option<usize>,
    /// Cells on screen plus two rows above and below: the ones that want thumbnails.
    pub visible: Range<usize>,
    /// Cell with keyboard focus; valid whenever there are any cells.
    pub focus: usize,
    /// The user changed the selection this frame.
    pub selection_changed: bool,
    /// Ctrl+wheel or pinch: add this to the cell size.
    pub cell_size_delta: f32,
    /// Cell that was right-clicked; it now has the focus and is part of the selection.
    pub context_menu: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Move(Nav, bool),
    SelectAll,
    Toggle,
    Clear,
    Open,
}

impl Gallery {
    /// A gallery that focuses the current image the first time it is shown.
    pub fn new() -> Self {
        Self::default()
    }

    /// Draw the grid across the available space. `thumb` and `label` are only called for cells on screen.
    ///
    /// When `current` changes between calls, the focus moves there and it is scrolled into view.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        count: usize,
        current: usize,
        cell_size: f32,
        thumb: &mut dyn FnMut(usize) -> Option<(TextureId, Vec2)>,
        label: &dyn Fn(usize) -> String,
    ) -> GalleryResponse {
        self.show_marked(ui, count, current, cell_size, thumb, label, &|_| None)
    }

    /// Like [`Self::show`], with a mark per cell (`None` = not known yet or nothing to draw).
    ///
    /// `mark` is called once per frame for each cell on screen.
    #[allow(clippy::too_many_arguments)]
    pub fn show_marked(
        &mut self,
        ui: &mut Ui,
        count: usize,
        current: usize,
        cell_size: f32,
        thumb: &mut dyn FnMut(usize) -> Option<(TextureId, Vec2)>,
        label: &dyn Fn(usize) -> String,
        mark: &dyn Fn(usize) -> Option<CellMark>,
    ) -> GalleryResponse {
        let available = ui.available_size().min(ui.ctx().screen_rect().size()).max(Vec2::ZERO);
        let (rect, _) = ui.allocate_exact_size(available, Sense::hover());
        if count == 0 {
            let selection_changed = !self.selection.is_empty();
            *self = Self::default();
            return GalleryResponse { selection_changed, ..Default::default() };
        }

        let current = current.min(count - 1);
        let cell_size = if cell_size.is_finite() { cell_size.clamp(MIN_CELL, MAX_CELL) } else { MIN_CELL };
        let (view, bar) = rect.split_left_right_at_x((rect.right() - BAR_WIDTH).max(rect.left()));
        let grid = Grid::new(count, view.width(), view.height(), cell_size);
        let mut out = GalleryResponse { selection_changed: self.sync(grid, current), ..Default::default() };

        // Not focusable: egui would otherwise turn Enter and Space into clicks and arrows into focus changes.
        let response = ui.interact(view, ui.id().with("glint_gallery"), Sense::CLICK);
        let cell_at = |p: Pos2, offset: f64| grid.index_at((p - view.min).to_pos2(), offset);
        let pointer = response.interact_pointer_pos();
        if response.clicked_by(PointerButton::Primary) {
            let hit = pointer.and_then(|p| cell_at(p, self.offset));
            let modifiers = ui.input(|i| i.modifiers);
            let (ctrl, shift) = (modifiers.command || modifiers.ctrl, modifiers.shift);
            out.selection_changed |= match hit {
                Some(i) => self.click(i, ctrl, shift),
                None => self.deselect(),
            };
            let same_cell = std::mem::replace(&mut self.last_click, hit) == hit;
            if same_cell && !ctrl && !shift && response.double_clicked_by(PointerButton::Primary) {
                out.open = hit;
            }
        } else if response.clicked_by(PointerButton::Secondary) {
            if let Some(i) = pointer.and_then(|p| cell_at(p, self.offset)) {
                out.selection_changed |= self.secondary_click(i);
                out.context_menu = Some(i);
            }
        }

        if ui.is_enabled() && ui.memory(|m| m.focused().is_none() && !m.any_popup_open()) {
            for command in take_commands(ui, !self.selection.is_empty()) {
                if command == Command::Open {
                    out.open = Some(self.focus);
                } else {
                    out.selection_changed |= self.run(command, &grid);
                }
            }
        }

        if ui.is_enabled() && ui.rect_contains_pointer(rect) {
            let (wheel, zoom) = ui.input_mut(|i| {
                let wheel = std::mem::take(&mut i.smooth_scroll_delta);
                let ctrl = i.modifiers.command || i.modifiers.ctrl;
                (if ctrl { 0.0 } else { wheel.x + wheel.y }, i.zoom_delta())
            });
            if wheel != 0.0 && wheel.is_finite() {
                self.offset = grid.clamp(self.offset - f64::from(wheel));
            }
            if zoom != 1.0 && zoom.is_finite() {
                out.cell_size_delta = (cell_size * zoom).clamp(MIN_CELL, MAX_CELL) - cell_size;
            }
        }
        if std::mem::take(&mut self.reveal) {
            self.offset = grid.reveal(self.focus, self.offset);
        }
        self.scroll_bar(ui, bar, &grid);

        if ui.is_rect_visible(view) {
            let hovered = response.hover_pos().and_then(|p| cell_at(p, self.offset));
            let elided = self.paint(ui, view, &grid, current, hovered, thumb, label, mark);
            if let Some(name) = elided {
                response.on_hover_ui_at_pointer(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.label(name);
                });
            }
        }
        out.visible = grid.visible(self.offset, OVERSCAN_ROWS);
        out.focus = self.focus;
        out
    }

    /// Selected cells in ascending order; empty when nothing is explicitly selected.
    pub fn selection(&self) -> Vec<usize> {
        self.selection.to_vec()
    }

    /// What an action applies to: the selection, or just the focused cell when nothing is selected.
    pub fn targets(&self) -> Vec<usize> {
        if self.selection.is_empty() && self.count > 0 {
            vec![self.focus]
        } else {
            self.selection()
        }
    }

    /// Select nothing.
    pub fn clear_selection(&mut self) {
        self.deselect();
    }

    /// Select all of `count` files.
    pub fn select_all(&mut self, count: usize) {
        self.select_first(count);
    }

    /// The file list changed: move selection and focus along. `keep` maps an old index to its new one, `None` = gone.
    ///
    /// When the focused file is gone, the focus goes to the next surviving one, else the previous one.
    pub fn retain(&mut self, count: usize, keep: &dyn Fn(usize) -> Option<usize>) {
        let map = |i: usize| keep(i).filter(|&new| new < count);
        let old_count = self.count;
        let nearest = |i: usize| {
            let after = (i..old_count).find_map(map);
            after.or_else(|| (0..i.min(old_count)).rev().find_map(map)).unwrap_or(0)
        };
        let focus_was_visible = self.focus_visible();
        let anchor = map(self.anchor);
        self.focus = nearest(self.focus);
        self.anchor = anchor.unwrap_or(self.focus);
        self.selection.remap(map);
        self.current = self.current.map(|i| map(i).unwrap_or(usize::MAX));
        self.last_click = None;
        self.count = count;
        self.reveal |= focus_was_visible;
    }

    fn focus_visible(&self) -> bool {
        self.grid.is_some_and(|g| g.visible_rows(self.offset).contains(&g.row_of(self.focus)))
    }

    /// Take over this frame's layout and current image; true if the selection changed.
    fn sync(&mut self, grid: Grid, current: usize) -> bool {
        let last = grid.count - 1;
        self.count = grid.count;
        self.focus = self.focus.min(last);
        self.anchor = self.anchor.min(last);
        let mut changed = self.selection.truncate(grid.count);

        let focus_was_visible = self.focus_visible();
        if let Some(old) = self.grid.replace(grid) {
            if (old.columns, old.cell, old.height) != (grid.columns, grid.cell, grid.height) {
                // Keep what the user is looking at in place while the cells reflow around it.
                let pinned = if focus_was_visible { self.focus } else { old.visible(self.offset, 0).start.min(last) };
                let on_screen = old.row_top(old.row_of(pinned)) - self.offset;
                self.offset = grid.row_top(grid.row_of(pinned)) - on_screen;
                self.reveal |= focus_was_visible;
            }
        }
        self.offset = grid.clamp(self.offset);

        match self.current.replace(current) {
            None => {
                changed |= self.move_focus(current, false);
                self.offset = grid.center(current);
            }
            Some(old) if old != current => changed |= self.move_focus(current, false),
            Some(_) => {}
        }
        changed
    }

    fn click(&mut self, index: usize, ctrl: bool, shift: bool) -> bool {
        self.focus = index;
        self.reveal = true;
        if shift {
            self.from_click = false;
            let range = span(self.anchor, index);
            return if ctrl { self.selection.add(range) } else { self.selection.set(range) };
        }
        self.anchor = index;
        self.from_click = !ctrl;
        if ctrl {
            self.selection.toggle(index);
            true
        } else {
            self.selection.set(index..index + 1)
        }
    }

    fn secondary_click(&mut self, index: usize) -> bool {
        if self.selection.contains(index) {
            self.focus = index;
            false
        } else {
            self.click(index, false, false)
        }
    }

    fn deselect(&mut self) -> bool {
        self.anchor = self.focus;
        self.from_click = false;
        self.selection.clear()
    }

    fn select_first(&mut self, count: usize) -> bool {
        self.from_click = false;
        self.selection.set(0..count)
    }

    fn move_focus(&mut self, to: usize, extend: bool) -> bool {
        self.reveal = true;
        let moved = std::mem::replace(&mut self.focus, to) != to;
        if extend {
            self.from_click = false;
            return self.selection.set(span(self.anchor, to));
        }
        self.anchor = to;
        moved && std::mem::take(&mut self.from_click) && self.selection.clear()
    }

    fn run(&mut self, command: Command, grid: &Grid) -> bool {
        match command {
            Command::Move(nav, extend) => self.move_focus(grid.next_focus(self.focus, nav), extend),
            Command::SelectAll => self.select_first(self.count),
            Command::Toggle => self.click(self.focus, true, false),
            Command::Clear => self.deselect(),
            Command::Open => false,
        }
    }

    fn scroll_bar(&mut self, ui: &Ui, bar: Rect, grid: &Grid) {
        let max = grid.max_offset();
        if max <= 0.0 || bar.height() <= MIN_HANDLE {
            self.grab = None;
            return;
        }
        let length = (f64::from(bar.height()) * f64::from(grid.height) / grid.content_height()) as f32;
        let length = length.max(MIN_HANDLE);
        let travel = f64::from(bar.height() - length);
        let handle_top = |offset: f64| bar.top() + (offset / max * travel) as f32;

        let response = ui.interact(bar, ui.id().with("glint_gallery_bar"), Sense::DRAG);
        match response.interact_pointer_pos().filter(|_| response.is_pointer_button_down_on()) {
            Some(p) => {
                let grab = *self.grab.get_or_insert_with(|| {
                    let inside = p.y - handle_top(self.offset);
                    if (0.0..=length).contains(&inside) { inside } else { length * 0.5 }
                });
                self.offset = grid.clamp(f64::from(p.y - grab - bar.top()) / travel * max);
            }
            None => self.grab = None,
        }

        let active = self.grab.is_some() || response.hovered();
        let color = ui.visuals().weak_text_color().gamma_multiply(if active { 0.9 } else { 0.45 });
        let handle = Rect::from_min_size(pos2(bar.left(), handle_top(self.offset)), vec2(bar.width(), length));
        ui.painter().rect_filled(handle.shrink2(vec2(if active { 2.0 } else { 3.5 }, 2.0)), 4.0, color);
    }

    /// Paint the rows on screen; returns the full name of the hovered cell if it had to be shortened.
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        ui: &Ui,
        view: Rect,
        grid: &Grid,
        current: usize,
        hovered: Option<usize>,
        thumb: &mut dyn FnMut(usize) -> Option<(TextureId, Vec2)>,
        label: &dyn Fn(usize) -> String,
        mark: &dyn Fn(usize) -> Option<CellMark>,
    ) -> Option<String> {
        let painter = ui.painter_at(view);
        let visuals = ui.visuals();
        let accent = visuals.selection.bg_fill;
        let cells = grid.visible(self.offset, 0);
        let pixels = f64::from(ui.ctx().pixels_per_point());
        let offset = (self.offset * pixels).round() / pixels;
        let cell_rect = |i: usize| grid.cell_rect(i, offset).translate(view.min.to_vec2());

        let marks: Vec<CellMark> = cells.clone().map(|i| mark(i).unwrap_or_default()).collect();

        // Three passes, so that shapes sharing a texture end up in the same draw call.
        for i in cells.clone().filter(|&i| self.selection.contains(i)) {
            painter.rect_filled(cell_rect(i), CELL_RADIUS, accent.gamma_multiply(0.35));
        }
        for (i, mark) in cells.clone().zip(&marks) {
            let slot = thumb_slot(cell_rect(i));
            let opacity = if mark.rejected { REJECTED_OPACITY } else { 1.0 };
            match thumb(i) {
                Some((texture, size)) => {
                    let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                    let image = RectShape::filled(contain(size, slot), THUMB_RADIUS, Color32::WHITE.gamma_multiply(opacity));
                    painter.add(image.with_texture(texture, uv));
                }
                None => {
                    let fill = visuals.widgets.inactive.weak_bg_fill.gamma_multiply(0.6 * opacity);
                    painter.rect_filled(slot, THUMB_RADIUS, fill);
                }
            }
        }
        let font = FontId::proportional(LABEL_SIZE);
        let mut hovered_name = None;
        for (i, &mark) in cells.zip(&marks) {
            let rect = cell_rect(i);
            let selected = self.selection.contains(i);
            let name = label(i);
            let short = ui.fonts(|f| elide(&name, rect.width() - 2.0 * INSET, |c| f.glyph_width(&font, c)));
            let color = if selected || i == self.focus { visuals.strong_text_color() } else { visuals.text_color() };
            let center = pos2(rect.center().x, rect.bottom() - LABEL_H * 0.5);
            match short {
                Some(short) => {
                    painter.text(center, Align2::CENTER_CENTER, short, font.clone(), color);
                    if hovered == Some(i) {
                        hovered_name = Some(name);
                    }
                }
                None => {
                    painter.text(center, Align2::CENTER_CENTER, name, font.clone(), color);
                }
            }

            paint_mark(&painter, thumb_slot(rect), mark);
            if i == current {
                let bar = Rect::from_center_size(pos2(rect.center().x, rect.top() + 3.0), vec2(28.0, 3.0));
                painter.rect_filled(bar, 1.5, accent);
            }
            if selected {
                paint_badge(&painter, thumb_slot(rect).right_top() + vec2(-11.0, 11.0), visuals);
            }
            let outline = if i == self.focus {
                Stroke::new(2.0_f32, accent)
            } else if hovered == Some(i) {
                Stroke::new(1.0_f32, visuals.weak_text_color())
            } else {
                continue;
            };
            painter.rect_stroke(rect, CELL_RADIUS, outline, StrokeKind::Outside);
        }
        hovered_name
    }
}

/// Remove the key presses the gallery handles from the input, in the order they were typed.
fn take_commands(ui: &Ui, mut has_selection: bool) -> Vec<Command> {
    let mut commands = Vec::new();
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let &Event::Key { key, pressed: true, repeat, modifiers, .. } = event else { return true };
            let Some(command) = command_for(key, modifiers) else { return true };
            match command {
                Command::Clear if !has_selection => return true,
                Command::Clear => has_selection = false,
                Command::SelectAll | Command::Toggle | Command::Move(_, true) => has_selection = true,
                Command::Move(_, false) | Command::Open => {}
            }
            if !repeat || matches!(command, Command::Move(..)) {
                commands.push(command);
            }
            false
        });
    });
    commands
}

fn command_for(key: Key, modifiers: Modifiers) -> Option<Command> {
    let Modifiers { alt, ctrl, shift, command, .. } = modifiers;
    let ctrl = ctrl || command;
    let nav = match key {
        Key::ArrowLeft => Nav::Left,
        Key::ArrowRight => Nav::Right,
        Key::ArrowUp => Nav::Up,
        Key::ArrowDown => Nav::Down,
        Key::Home => Nav::Home,
        Key::End => Nav::End,
        Key::PageUp => Nav::PageUp,
        Key::PageDown => Nav::PageDown,
        Key::A if ctrl && !alt && !shift => return Some(Command::SelectAll),
        _ if alt || ctrl || shift => return None,
        Key::Space => return Some(Command::Toggle),
        Key::Escape => return Some(Command::Clear),
        Key::Enter => return Some(Command::Open),
        _ => return None,
    };
    (!alt && !ctrl).then_some(Command::Move(nav, shift))
}

/// Where the thumbnail goes inside a cell.
fn thumb_slot(cell: Rect) -> Rect {
    let height = (cell.width() * THUMB_ASPECT).round();
    Rect::from_min_size(cell.min, vec2(cell.width(), height)).shrink(INSET.min(cell.width() * 0.25))
}

fn paint_badge(painter: &Painter, center: Pos2, visuals: &Visuals) {
    let color = visuals.selection.stroke.color;
    painter.circle(center, 8.0, visuals.selection.bg_fill, Stroke::new(1.5_f32, color));
    let tick = [vec2(-3.5, 0.2), vec2(-1.0, 2.8), vec2(3.6, -2.6)].map(|v| center + v);
    painter.line(tick.to_vec(), Stroke::new(1.8_f32, color));
}

/// Stars or the rejected cross in the bottom-left corner of the thumbnail area, unless it is too small for them.
fn paint_mark(painter: &Painter, slot: Rect, mark: CellMark) {
    if mark.rejected {
        if slot.width().min(slot.height()) < 22.0 {
            return;
        }
        let center = slot.left_bottom() + vec2(11.0, -11.0);
        painter.circle(center, 8.0, REJECT_COLOR, Stroke::new(1.5_f32, Color32::WHITE));
        for (from, to) in [(vec2(-2.8, -2.8), vec2(2.8, 2.8)), (vec2(-2.8, 2.8), vec2(2.8, -2.8))] {
            painter.line_segment([center + from, center + to], Stroke::new(1.8_f32, Color32::WHITE));
        }
        return;
    }
    let stars = mark.rating.min(MAX_RATING);
    if stars == 0 {
        return;
    }
    let size = star_size(slot.width());
    let step = size + STAR_GAP;
    let pill = vec2(f32::from(stars) * step - STAR_GAP + 8.0, size + 5.0);
    if pill.x + 3.0 > slot.width() || pill.y + 3.0 > slot.height() {
        return;
    }
    let pill = Rect::from_min_size(slot.left_bottom() + vec2(3.0, -3.0 - pill.y), pill);
    painter.rect_filled(pill, pill.height() * 0.5, PILL_COLOR);
    for star in 0..stars {
        let x = pill.left() + 4.0 + size * 0.5 + f32::from(star) * step;
        paint_star(painter, pos2(x, pill.center().y), size, STAR_COLOR);
    }
}

/// 9 px in the smallest cells to 11 px in the largest.
fn star_size(slot_width: f32) -> f32 {
    egui::remap_clamp(slot_width + 2.0 * INSET, MIN_CELL..=MAX_CELL, 9.0..=11.0)
}

/// Largest rect with the aspect of `size` centred in `slot`; the whole slot when `size` is unusable.
fn contain(size: Vec2, slot: Rect) -> Rect {
    let scale = (slot.width() / size.x).min(slot.height() / size.y);
    if size.x > 0.0 && size.y > 0.0 && scale.is_finite() {
        Rect::from_center_size(slot.center(), (size * scale).max(Vec2::splat(1.0)))
    } else {
        slot
    }
}

/// `name` with its middle replaced by an ellipsis so that it fits `max`; `None` when it already does.
fn elide(name: &str, max: f32, mut width: impl FnMut(char) -> f32) -> Option<String> {
    let chars: Vec<(char, f32)> = name.chars().map(|c| (c, width(c))).collect();
    if chars.iter().map(|c| c.1).sum::<f32>() <= max {
        return None;
    }
    let budget = max - width('\u{2026}');
    let (mut head, mut tail) = (0, chars.len());
    let (mut head_width, mut tail_width) = (0.0, 0.0);
    while head < tail {
        let from_tail = tail_width <= head_width;
        let next = if from_tail { chars[tail - 1].1 } else { chars[head].1 };
        if head_width + tail_width + next > budget {
            break;
        }
        if from_tail {
            tail -= 1;
            tail_width += next;
        } else {
            head += 1;
            head_width += next;
        }
    }
    let kept = |part: &[(char, f32)]| part.iter().map(|c| c.0).collect::<String>();
    Some(format!("{}\u{2026}{}", kept(&chars[..head]), kept(&chars[tail..])))
}

#[cfg(test)]
mod tests;
