//! The toolbar: one compact strip of icon buttons that reports clicks as [`Command`]s.

mod autohide;
mod elide;
mod icons;
mod menu;
mod star;

pub use autohide::AutoHide;
pub use elide::elide_middle;
pub use icons::{paint_icon, Icon};
pub use menu::menu_open;

use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Id, Layout, Rect, Response, Sense, Stroke, TextStyle, Ui, UiBuilder,
    WidgetInfo, WidgetType,
};
use glint_core::{Background, Command, SortKey, ThemeMode};
use star::{paint_star, paint_star_outline};
use std::borrow::Cow;
use std::path::PathBuf;

/// Height of the toolbar strip in points.
pub const HEIGHT: f32 = 40.0;

const BUTTON: f32 = 28.0;
const ICON: f32 = 18.0;
const GAP: f32 = 2.0;
const SEPARATOR: f32 = 6.0;
const PADDING: f32 = 6.0;
const MIN_NAME: f32 = 60.0;
/// Room on each side of a text label.
const TEXT_PAD: f32 = 4.0;
/// From the end of the file name to the stars or the Save button; the unsaved dot sits in between.
const DOT: f32 = 12.0;
/// Always kept free after the file name, so that the first edit does not move or shorten it.
const SAVE_SLOT: f32 = DOT + BUTTON;
const MAX_RATING: u8 = 5;
const STAR: f32 = 13.0;
const STAR_STEP: f32 = 16.0;
const RATING: f32 = MAX_RATING as f32 * STAR_STEP;
/// The stars and a little air before the Save button.
const RATING_SLOT: f32 = RATING + 4.0;
/// Fades disabled content while keeping it legible on light and dark panels.
pub(crate) const DISABLED_ALPHA: f32 = 0.5;
/// Clickable but never focusable, so Space and Enter keep their viewer meaning after a click or Tab.
pub(crate) const CLICK: Sense = Sense::CLICK;

/// What the toolbar shows this frame. `index` is zero-based; `dirty` means unsaved rotation or adjustments.
#[derive(Clone, Copy, Debug)]
pub struct ToolbarState<'a> {
    pub has_image: bool,
    pub file_name: &'a str,
    pub index: usize,
    pub count: usize,
    pub zoom_percent: f32,
    pub fullscreen: bool,
    pub filmstrip_open: bool,
    pub info_open: bool,
    pub adjust_open: bool,
    pub slideshow_running: bool,
    pub is_animated: bool,
    pub animation_playing: bool,
    pub dirty: bool,
    pub sort: SortKey,
    pub sort_ascending: bool,
    pub theme: ThemeMode,
    pub background: Background,
    pub pixel_grid: bool,
    /// Most recent first; the menu lists the first ten.
    pub recent: &'a [PathBuf],
    /// The crop tool is open; commands that would pull the image from under it are disabled.
    pub crop_active: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Whether the edits can be written back to this file.
    pub can_save: bool,
    /// The thumbnail grid is shown instead of the picture; commands for a single picture are hidden or disabled.
    pub gallery_active: bool,
    pub zoom_lock: bool,
    /// Files selected in the gallery, 0 outside it.
    pub selected: usize,
    /// Stars of the picture, or of the focused or selected ones in the gallery; `None` hides the control.
    pub rating: Option<u8>,
    pub rejected: bool,
    /// Two pictures are shown side by side; commands that edit a single one are disabled.
    pub compare_active: bool,
}

pub(crate) type Shortcut<'a> = &'a dyn Fn(&Command) -> Option<String>;

impl ToolbarState<'_> {
    fn is_on(&self, cmd: &Command) -> bool {
        match cmd {
            Command::ToggleSlideshow => self.slideshow_running,
            Command::ToggleAdjust => self.adjust_open,
            Command::ToggleCrop => self.crop_active,
            Command::ToggleInfo => self.info_open,
            Command::ToggleFilmstrip => self.filmstrip_open,
            Command::ToggleFullscreen => self.fullscreen,
            Command::TogglePixelGrid => self.pixel_grid,
            Command::ToggleGallery => self.gallery_active,
            Command::ToggleZoomLock => self.zoom_lock,
            Command::ToggleCompare => self.compare_active,
            Command::Reject => self.rejected,
            Command::SetRating(stars) => self.rating == Some(*stars),
            Command::ToggleSortOrder => !self.sort_ascending,
            Command::SetSort(key) => *key == self.sort,
            Command::SetTheme(theme) => *theme == self.theme,
            Command::SetBackground(background) => *background == self.background,
            _ => false,
        }
    }

    /// An open panel can always be closed again, even once its image is gone, and a file that fails to decode
    /// must not block the way to its neighbours.
    fn enabled(&self, cmd: &Command) -> bool {
        use Command::*;
        let cropping = self.crop_active && !self.gallery_active;
        let comparing = self.compare_active && !self.gallery_active;
        match cmd {
            SetRating(_) => return self.rating.is_some(),
            Reject | BatchConvert => return self.count > 0 && !cropping,
            ToggleCompare => return !self.gallery_active && !cropping && (self.count > 1 || comparing),
            RotateCw | RotateCcw | FlipH | FlipV | ToggleCrop | Undo | Redo | Save | SaveAs | ToggleAdjust | Resize
            | ToggleSlideshow
                if comparing =>
            {
                return false
            }
            _ => {}
        }
        if self.gallery_active {
            match cmd {
                ZoomIn | ZoomOut | ZoomFit | ZoomFill | ZoomActual | RotateCw | RotateCcw | FlipH | FlipV | ToggleCrop
                | Resize | Undo | Redo | Save | SaveAs | CopyImage | ToggleAdjust | ToggleInfo | ToggleAnimation
                | NextFrame | PrevFrame => return false,
                Delete | ToggleSlideshow if self.count > 0 => return true,
                _ => {}
            }
        }
        match cmd {
            Save => return self.has_image && self.dirty && self.can_save,
            Undo => return self.can_undo,
            Redo => return self.can_redo,
            Prev | Next | First | Last | GoTo(_) | RotateCw | RotateCcw | FlipH | FlipV | Delete | MoveTo
            | Resize | ToggleSlideshow | ToggleAdjust | ToggleAnimation | NextFrame | PrevFrame
                if cropping =>
            {
                return false
            }
            CopyTo | MoveTo => return self.count > 0,
            _ => {}
        }
        self.has_image
            || self.is_on(cmd)
            || (self.count > 0 && matches!(cmd, Prev | Next | ToggleGallery))
            || matches!(
                cmd,
                OpenFileDialog
                    | OpenPath(_)
                    | Paste
                    | ToggleFilmstrip
                    | ToggleFullscreen
                    | TogglePixelGrid
                    | ToggleZoomLock
                    | SetSort(_)
                    | ToggleSortOrder
                    | SetTheme(_)
                    | SetBackground(_)
                    | OpenSettings
                    | ShowShortcuts
                    | ShowAbout
            )
    }

    fn shows_history(&self) -> bool {
        self.dirty || self.can_redo
    }

    fn selection(&self) -> Option<String> {
        (self.gallery_active && self.selected > 0).then(|| format!("{} selected", self.selected))
    }

    fn counter(&self) -> String {
        if self.count == 0 {
            "–".to_owned()
        } else {
            format!("{} / {}", self.index.saturating_add(1).min(self.count), self.count)
        }
    }

    fn zoom_text(&self) -> String {
        if self.has_image && self.zoom_percent.is_finite() {
            format!("{:.0}%", self.zoom_percent)
        } else {
            "–".to_owned()
        }
    }
}

/// Optional button groups that fit on the row; the rest move into the "More" menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Groups {
    pub rating: bool,
    pub history: bool,
    pub rotate: bool,
    pub zoom: bool,
    pub toggles: bool,
    pub crop: bool,
    pub gallery: bool,
}

impl Groups {
    /// Width of everything except the file name and what follows it: the stars and the Save slot.
    fn fixed_width(self, counter_w: f32, zoom_w: f32, animated: bool, in_gallery: bool) -> f32 {
        const SEP: f32 = SEPARATOR + GAP;
        const BTN: f32 = BUTTON + GAP;
        let mut w = BTN + SEP + 2.0 * BTN + counter_w + GAP + SEP + GAP + SEP + BUTTON;
        if self.gallery {
            w += BTN;
        }
        if in_gallery {
            return if self.toggles { w + SEP + 4.0 * BTN } else { w };
        }
        if self.zoom {
            w += SEP + 3.0 * BTN + zoom_w + GAP;
        }
        if self.history {
            w += SEP + 2.0 * BTN;
        }
        if self.crop {
            w += SEP + BTN;
        }
        // Shares the separator of the crop button, which outlasts it.
        if self.rotate {
            w += 2.0 * BTN;
        }
        if animated {
            w += SEP + BTN;
        }
        if self.toggles {
            w += SEP + 6.0 * BTN;
        }
        w
    }

    /// The stars go first, so they never cost a button its place. Undo and redo come and go with the edits, so
    /// they are next: the others then depend on the width alone, and an edit never pushes them off the row. The
    /// last two are worth a shorter file name.
    fn fitting(width: f32, counter_w: f32, zoom_w: f32, animated: bool, in_gallery: bool, rating: bool) -> Self {
        let mut g = Self { rating, history: true, rotate: true, zoom: true, toggles: true, crop: true, gallery: true };
        let drops: [fn(&mut Self); 7] = [
            |g| g.rating = false,
            |g| g.history = false,
            |g| g.rotate = false,
            |g| g.zoom = false,
            |g| g.toggles = false,
            |g| g.crop = false,
            |g| g.gallery = false,
        ];
        for drop in drops {
            let min_name = if g.rating {
                MIN_NAME * 1.5 + RATING_SLOT
            } else if g.toggles {
                MIN_NAME
            } else {
                MIN_NAME * 0.75
            };
            if g.fixed_width(counter_w, zoom_w, animated, in_gallery) + min_name + SAVE_SLOT <= width {
                break;
            }
            drop(&mut g);
        }
        g
    }
}

/// Draw the toolbar across the available width and return the commands clicked this frame.
pub fn show(ui: &mut Ui, state: &ToolbarState<'_>, shortcut: &dyn Fn(&Command) -> Option<String>) -> Vec<Command> {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    let inner = rect.shrink2(vec2(PADDING, 0.0));
    let mut ui = ui.new_child(
        UiBuilder::new().id_salt("glint_toolbar").max_rect(inner).layout(Layout::left_to_right(Align::Center)),
    );
    ui.shrink_clip_rect(rect);
    ui.spacing_mut().item_spacing = vec2(GAP, 0.0);

    let font = TextStyle::Button.resolve(ui.style());
    let digit_w = widest_digit(&ui, &font);
    let digits = state.count.checked_ilog10().unwrap_or(0) as f32 + 1.0;
    let counter_w = 2.0 * digits * digit_w + text_width(&ui, &font, " / ") + 2.0 * TEXT_PAD;
    let zoom_w = 4.0 * digit_w + text_width(&ui, &font, "%") + 2.0 * TEXT_PAD;
    let in_gallery = state.gallery_active;
    let rating = state.rating.is_some();
    let mut shown = Groups::fitting(inner.width(), counter_w, zoom_w, state.is_animated, in_gallery, rating);
    shown.history &= state.shows_history();
    let name_w = (inner.width() - shown.fixed_width(counter_w, zoom_w, state.is_animated, in_gallery)).max(0.0);

    let mut bar = Bar { ui: &mut ui, state, shortcut, out: Vec::new() };
    bar.button(Icon::Open, Command::OpenFileDialog);
    if shown.gallery {
        bar.button(Icon::Gallery, Command::ToggleGallery);
    }
    bar.separator();
    bar.button(Icon::Prev, Command::Prev);
    bar.counter(counter_w, &font);
    bar.button(Icon::Next, Command::Next);
    // Without a name between them this line and the next would read as a double separator.
    let has_name = !state.file_name.is_empty() || state.selection().is_some() || shown.rating;
    bar.separator_if(has_name && name_w - SAVE_SLOT >= MIN_NAME * 0.5);
    bar.file_name(name_w, &font, shown.rating);
    if shown.zoom && !in_gallery {
        bar.separator();
        bar.button(Icon::ZoomOut, Command::ZoomOut);
        bar.zoom_label(zoom_w, &font);
        bar.button(Icon::ZoomIn, Command::ZoomIn);
        bar.button(Icon::Fit, Command::ZoomFit);
    }
    // The row is anchored at the right, so with undo and redo on this side the rotate buttons stay under the
    // pointer when the first rotation makes them appear.
    if shown.history && !in_gallery {
        bar.separator();
        bar.button(Icon::Undo, Command::Undo);
        bar.button(Icon::Redo, Command::Redo);
    }
    if shown.crop && !in_gallery {
        bar.separator();
        if shown.rotate {
            bar.button(Icon::RotateCcw, Command::RotateCcw);
            bar.button(Icon::RotateCw, Command::RotateCw);
        }
        bar.button(Icon::Crop, Command::ToggleCrop);
    }
    if state.is_animated && !in_gallery {
        bar.separator();
        let icon = if state.animation_playing { Icon::Pause } else { Icon::Play };
        bar.button(icon, Command::ToggleAnimation);
    }
    if shown.toggles {
        bar.separator();
        bar.button(Icon::Slideshow, Command::ToggleSlideshow);
        if !in_gallery {
            bar.button(Icon::Adjust, Command::ToggleAdjust);
            bar.button(Icon::Info, Command::ToggleInfo);
        }
        bar.button(Icon::Filmstrip, Command::ToggleFilmstrip);
        bar.button(Icon::Delete, Command::Delete);
        let icon = if state.fullscreen { Icon::ExitFullscreen } else { Icon::Fullscreen };
        bar.button(icon, Command::ToggleFullscreen);
    }
    bar.separator();
    let mut out = bar.out;

    let is_open = menu_open(ui.ctx());
    let rect = allocate_button(&mut ui, BUTTON);
    let mut more = raw_icon_button(&ui, rect, ui.id().with("more"), Icon::More, "More", is_open, true);
    if !is_open {
        more = more.on_hover_text("More");
    }
    menu::more_menu(&more, state, shown, shortcut, &mut out);
    out
}

/// A square, frameless icon button; `selected` paints it as an active toggle.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, selected: bool) -> Response {
    let id = ui.next_auto_id();
    let rect = allocate_button(ui, BUTTON);
    let response = raw_icon_button(ui, rect, id, icon, tooltip, selected, true);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

fn allocate_button(ui: &mut Ui, width: f32) -> Rect {
    let size = vec2(width, BUTTON);
    let (_, rect) = ui.allocate_space(size);
    ui.layout().align_size_within_rect(size, rect)
}

fn raw_icon_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    name: &str,
    selected: bool,
    enabled: bool,
) -> Response {
    let response = ui.interact(rect, id, if enabled { CLICK } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled && ui.is_enabled(), selected, name));
    if ui.is_rect_visible(rect) {
        let color = paint_background(ui, &response, selected);
        paint_icon(ui.painter(), Rect::from_center_size(rect.center(), vec2(ICON, ICON)), icon, color);
    }
    response
}

/// Hover, press and selection feedback. Returns the colour for the content on top.
fn paint_background(ui: &Ui, response: &Response, selected: bool) -> Color32 {
    let interactive = response.sense.interactive();
    let visuals = ui.style().interact_selectable(response, selected);
    let active = response.hovered() || response.is_pointer_button_down_on();
    if selected || (interactive && active) {
        ui.painter().rect_filled(response.rect, 5.0, visuals.weak_bg_fill);
    }
    if interactive {
        visuals.text_color()
    } else {
        ui.visuals().widgets.inactive.text_color().gamma_multiply(DISABLED_ALPHA)
    }
}

/// Advance of `c` as the text layout places it: every glyph is snapped to whole physical pixels, so plain
/// widths would add up to less than what ends up on screen.
fn glyph_width(fonts: &egui::text::Fonts, font: &FontId, c: char) -> f32 {
    let ppp = fonts.pixels_per_point();
    (fonts.glyph_width(font, c) * ppp).round() / ppp
}

fn widest_digit(ui: &Ui, font: &FontId) -> f32 {
    ui.fonts(|f| ('0'..='9').map(|c| glyph_width(f, font, c)).fold(0.0, f32::max))
}

pub(crate) fn text_width(ui: &Ui, font: &FontId, text: &str) -> f32 {
    ui.fonts(|f| text.chars().map(|c| glyph_width(f, font, c)).sum())
}

pub(crate) fn elide<'t>(ui: &Ui, font: &FontId, text: &'t str, max_width: f32) -> Cow<'t, str> {
    ui.fonts(|f| elide_middle(text, max_width, |c| glyph_width(f, font, c)))
}

struct Bar<'a> {
    ui: &'a mut Ui,
    state: &'a ToolbarState<'a>,
    shortcut: Shortcut<'a>,
    out: Vec<Command>,
}

impl Bar<'_> {
    /// Ids come from the command, so buttons that appear or vanish do not disturb a press on another one.
    fn id(&self, cmd: &Command) -> Id {
        self.ui.id().with(cmd.id())
    }

    fn button(&mut self, icon: Icon, cmd: Command) {
        let rect = allocate_button(self.ui, BUTTON);
        self.button_at(rect, icon, cmd);
    }

    fn button_at(&mut self, rect: Rect, icon: Icon, cmd: Command) {
        let (selected, enabled) = (self.state.is_on(&cmd), self.state.enabled(&cmd));
        let response = raw_icon_button(self.ui, rect, self.id(&cmd), icon, cmd.label(), selected, enabled);
        self.finish(response, cmd);
    }

    fn finish(&mut self, response: Response, cmd: Command) {
        let response = response.on_hover_ui(|ui| {
            ui.label(match (self.shortcut)(&cmd) {
                Some(keys) => format!("{} ({keys})", cmd.label()),
                None => cmd.label().to_owned(),
            });
        });
        if response.clicked() {
            self.out.push(cmd);
        }
    }

    fn separator(&mut self) {
        self.separator_if(true);
    }

    /// The space is taken either way, so hiding the line moves nothing.
    fn separator_if(&mut self, visible: bool) {
        let (rect, _) = self.ui.allocate_exact_size(vec2(SEPARATOR, BUTTON), Sense::hover());
        if !visible {
            return;
        }
        let stroke = self.ui.visuals().widgets.noninteractive.bg_stroke;
        self.ui.painter().vline(rect.center().x, rect.shrink(5.0).y_range(), stroke);
    }

    fn counter(&mut self, width: f32, font: &FontId) {
        let (rect, _) = self.ui.allocate_exact_size(vec2(width, BUTTON), Sense::hover());
        let color = self.ui.visuals().text_color();
        // Right-aligned so that the "/ 240" part stays put while the index gains digits.
        let (pos, align) = if self.state.count == 0 {
            (rect.center(), Align2::CENTER_CENTER)
        } else {
            (rect.right_center() - vec2(TEXT_PAD, 0.0), Align2::RIGHT_CENTER)
        };
        self.ui.painter().text(pos, align, self.state.counter(), font.clone(), color);
    }

    fn zoom_label(&mut self, width: f32, font: &FontId) {
        let cmd = Command::ZoomActual;
        let enabled = self.state.enabled(&cmd);
        let sense = if enabled { CLICK } else { Sense::hover() };
        let rect = allocate_button(self.ui, width);
        let response = self.ui.interact(rect, self.id(&cmd), sense);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, cmd.label()));
        let color = paint_background(self.ui, &response, false);
        self.ui.painter().text(rect.center(), Align2::CENTER_CENTER, self.state.zoom_text(), font.clone(), color);
        self.finish(response, cmd);
    }

    /// The name, then the unsaved dot, the stars and the Save button right behind it. They only fill reserved
    /// room, so an edit moves none of them. The gallery has no Save button and leaves its room to the name or the
    /// number of selected files.
    fn file_name(&mut self, width: f32, font: &FontId, rating: bool) {
        let rect = allocate_button(self.ui, width);
        let in_gallery = self.state.gallery_active;
        let selection = self.state.selection();
        let name = selection.as_deref().unwrap_or(self.state.file_name);
        let dirty = self.state.dirty && !in_gallery;
        let stars_w = if rating { RATING_SLOT } else { 0.0 };
        let after_dot = stars_w + if in_gallery { 0.0 } else { BUTTON };
        let slot = if after_dot > 0.0 { DOT + after_dot } else { 0.0 };
        let accent = self.ui.visuals().hyperlink_color;
        let left = rect.left() + TEXT_PAD;
        let mid = rect.center().y;
        let painter = self.ui.painter().with_clip_rect(rect.intersect(self.ui.clip_rect()));
        let shown = elide(self.ui, font, name, (rect.right() - TEXT_PAD - slot - left).max(0.0));
        let elided = *shown != *name;
        let color = if selection.is_some() { accent } else { self.ui.visuals().strong_text_color() };
        let mut end = painter.text(pos2(left, mid), Align2::LEFT_CENTER, shown, font.clone(), color).right();

        let next = (end + DOT).min(rect.right() - after_dot);
        if rating {
            self.rating(Rect::from_min_size(pos2(next, rect.top()), vec2(RATING, BUTTON)));
        }
        if dirty && width >= SAVE_SLOT {
            painter.circle_filled(pos2(next - 5.0, mid), 3.0, accent);
            end = next;
            let slot = Rect::from_min_size(pos2(next + stars_w, rect.top()), vec2(BUTTON, BUTTON));
            self.button_at(slot, Icon::Save, Command::Save);
        }
        if elided || dirty {
            let hover = rect.with_max_x(end.min(rect.right()));
            self.ui.interact(hover, self.ui.id().with("file_name"), Sense::hover()).on_hover_ui(|ui| {
                ui.label(name);
                if dirty {
                    ui.weak("Unsaved changes");
                }
            });
        }
    }

    /// Five stars, one per [`STAR_STEP`] of `rect`. Clicking the current rating clears it.
    fn rating(&mut self, rect: Rect) {
        let current = self.state.rating.unwrap_or(0).min(MAX_RATING);
        let response = self.ui.interact(rect, self.ui.id().with("rating"), CLICK);
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, Command::SetRating(current).label()));
        let star_at = |x: f32| ((x - rect.left()) / STAR_STEP).floor().clamp(0.0, f32::from(MAX_RATING - 1)) as u8 + 1;

        let filled = response.hover_pos().map_or(current, |p| star_at(p.x));
        let visuals = self.ui.visuals();
        let gold = if visuals.dark_mode { Color32::from_rgb(255, 200, 60) } else { Color32::from_rgb(214, 146, 0) };
        let outline = Stroke::new(1.0_f32, visuals.weak_text_color());
        for star in 1..=MAX_RATING {
            let center = pos2(rect.left() + (f32::from(star) - 0.5) * STAR_STEP, rect.center().y);
            if star <= filled {
                paint_star(self.ui.painter(), center, STAR, gold);
            } else {
                paint_star_outline(self.ui.painter(), center, STAR, outline);
            }
        }

        if let Some(p) = response.interact_pointer_pos().filter(|_| response.clicked()) {
            let star = star_at(p.x);
            self.out.push(Command::SetRating(if star == current { 0 } else { star }));
        }
        response.on_hover_ui(|ui| {
            ui.label(rating_tooltip(self.shortcut));
        });
    }
}

fn rating_tooltip(shortcut: Shortcut<'_>) -> String {
    let keys = |stars| shortcut(&Command::SetRating(stars));
    let set = keys(1).zip(keys(MAX_RATING)).map(|(first, last)| format!("{first} to {last}"));
    let clear = keys(0).map(|key| format!("{key} clears"));
    let hints: Vec<String> = set.into_iter().chain(clear).collect();
    if hints.is_empty() {
        "Rate".to_owned()
    } else {
        format!("Rate ({})", hints.join(", "))
    }
}

#[cfg(test)]
mod tests;
