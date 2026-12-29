use crate::icons::paint_check;
use crate::{elide, text_width, Groups, Shortcut, ToolbarState, CLICK, DISABLED_ALPHA};
use egui::{
    pos2, vec2, Align2, Area, Color32, Context, FontId, Frame, Id, Key, Margin, Modifiers, Order, Pos2, Rect, Response,
    ScrollArea, Sense, Shape, Stroke, TextStyle, Ui, UiKind, Vec2, WidgetInfo, WidgetType,
};
use glint_core::{Background, Command, SortKey, ThemeMode};
use std::path::Path;

const MENU_WIDTH: f32 = 270.0;
const SUBMENU_WIDTH: f32 = 250.0;
const RECENT_WIDTH: f32 = 340.0;
const MAX_RECENT_ROWS: usize = 10;
const ROW_HEIGHT: f32 = 28.0;
const GUTTER: f32 = 22.0;

const SORT: &[Command] = &[
    Command::SetSort(SortKey::Name),
    Command::SetSort(SortKey::Modified),
    Command::SetSort(SortKey::Size),
    Command::SetSort(SortKey::Type),
    Command::ToggleSortOrder,
];
const THEME: &[Command] = &[
    Command::SetTheme(ThemeMode::Dark),
    Command::SetTheme(ThemeMode::Light),
    Command::SetTheme(ThemeMode::System),
];
const BACKGROUND: &[Command] = &[
    Command::SetBackground(Background::Theme),
    Command::SetBackground(Background::Black),
    Command::SetBackground(Background::White),
    Command::SetBackground(Background::Checker),
];
const RATING: [&str; 6] = ["None", "1 star", "2 stars", "3 stars", "4 stars", "5 stars"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Submenu {
    Recent,
    Rating,
    Sort,
    Theme,
    Background,
}

impl Submenu {
    fn label(self) -> &'static str {
        match self {
            Self::Recent => "Open recent",
            Self::Rating => "Rating",
            Self::Sort => "Sort",
            Self::Theme => "Theme",
            Self::Background => "Background",
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Recent => RECENT_WIDTH,
            _ => SUBMENU_WIDTH,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct MenuState {
    open: bool,
    /// The open submenu and the top of the row it hangs from.
    submenu: Option<(Submenu, f32)>,
}

fn menu_id() -> Id {
    Id::new("glint_toolbar_more")
}

/// True while the "More" menu is open; pin `AutoHide` on it so the menu does not lose its toolbar.
pub fn menu_open(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<MenuState>(menu_id())).is_some_and(|s| s.open)
}

struct Rows<'a> {
    state: &'a ToolbarState<'a>,
    shortcut: Shortcut<'a>,
    out: &'a mut Vec<Command>,
    menu: MenuState,
    /// The pointer is on its way to the open submenu, so rows it crosses must not close it.
    heading_to_submenu: bool,
    /// The window is too narrow for submenus beside the menu, so they unfold inside it on click.
    inline: bool,
}

impl Rows<'_> {
    fn command(&mut self, ui: &mut Ui, cmd: &Command) -> Response {
        self.labelled(ui, cmd, cmd.label())
    }

    fn labelled(&mut self, ui: &mut Ui, cmd: &Command, label: &str) -> Response {
        let enabled = self.state.enabled(cmd);
        let response = row(ui, label, enabled, self.state.is_on(cmd), Trailing::Shortcut((self.shortcut)(cmd)));
        if response.clicked() {
            self.out.push(cmd.clone());
        }
        response
    }

    fn top_level(&mut self, ui: &mut Ui, commands: &[Command]) {
        for cmd in commands {
            if self.command(ui, cmd).hovered() && !self.heading_to_submenu && !self.inline {
                self.menu.submenu = None;
            }
        }
    }

    fn submenu(&mut self, ui: &mut Ui, which: Submenu) {
        let was_open = self.menu.submenu.is_some_and(|(open, _)| open == which);
        let response = row(ui, which.label(), true, false, Trailing::Arrow { is_open: was_open, down: self.inline });
        let here = Some((which, response.rect.top()));
        if !self.inline {
            if was_open || response.clicked() || (response.hovered() && !self.heading_to_submenu) {
                self.menu.submenu = here;
            }
            return;
        }
        if response.clicked() {
            self.menu.submenu = if was_open { None } else { here };
        }
        if was_open != response.clicked() {
            let indent = Margin { left: 12, ..Margin::ZERO };
            let items = Frame::new().inner_margin(indent).show(ui, |ui| self.submenu_items(ui, which));
            if response.clicked() {
                ui.scroll_to_rect(items.response.rect, None);
            }
        }
    }

    fn submenu_items(&mut self, ui: &mut Ui, which: Submenu) {
        let commands = match which {
            Submenu::Recent => {
                for path in self.state.recent.iter().take(MAX_RECENT_ROWS) {
                    if recent_row(ui, path).clicked() {
                        self.out.push(Command::OpenPath(path.clone()));
                    }
                }
                return;
            }
            Submenu::Rating => {
                for (stars, label) in (0..).zip(RATING) {
                    self.labelled(ui, &Command::SetRating(stars), label);
                }
                return;
            }
            Submenu::Sort => SORT,
            Submenu::Theme => THEME,
            Submenu::Background => BACKGROUND,
        };
        for cmd in commands {
            self.command(ui, cmd);
        }
    }

    fn main(&mut self, ui: &mut Ui, shown: Groups) {
        use Command::*;
        if !self.state.recent.is_empty() {
            self.submenu(ui, Submenu::Recent);
            separator(ui);
        }
        if !shown.zoom && !self.state.gallery_active {
            self.top_level(ui, &[ZoomIn, ZoomOut, ZoomFit, ZoomActual]);
            separator(ui);
        }
        if !shown.toggles {
            self.top_level(
                ui,
                &[ToggleSlideshow, ToggleAdjust, ToggleInfo, ToggleFilmstrip, Delete, ToggleFullscreen],
            );
            separator(ui);
        }
        self.top_level(ui, &[Save, SaveAs, CopyImage, CopyPath, Paste]);
        separator(ui);
        self.top_level(ui, &[Undo, Redo, ToggleCrop, Resize]);
        separator(ui);
        if !shown.rotate {
            self.top_level(ui, &[RotateCcw, RotateCw]);
        }
        self.top_level(ui, &[FlipH, FlipV]);
        separator(ui);
        self.top_level(ui, &[Rename, CopyTo, MoveTo, BatchConvert, Reject]);
        self.submenu(ui, Submenu::Rating);
        self.top_level(ui, &[Print, ShowInExplorer, OpenWith, SetWallpaper]);
        separator(ui);
        self.top_level(ui, &[ToggleGallery, ToggleCompare]);
        for which in [Submenu::Sort, Submenu::Theme, Submenu::Background] {
            self.submenu(ui, which);
        }
        self.top_level(ui, &[TogglePixelGrid, ToggleZoomLock]);
        separator(ui);
        self.top_level(ui, &[OpenSettings, ShowShortcuts, ShowAbout]);
    }
}

/// Drop-down of the "More" button. egui's own menus only open submenus to the right, where this one, sitting at
/// the window's right edge, has no room.
pub(crate) fn more_menu(
    button: &Response,
    state: &ToolbarState<'_>,
    shown: Groups,
    shortcut: Shortcut<'_>,
    out: &mut Vec<Command>,
) {
    let ctx = &button.ctx;
    let id = menu_id();
    let mut menu = ctx.data(|d| d.get_temp::<MenuState>(id)).unwrap_or_default();
    if button.clicked() {
        menu = MenuState { open: !menu.open, submenu: None };
        ctx.data_mut(|d| d.insert_temp(id, menu));
    }
    if !menu.open {
        return;
    }

    let already_clicked = out.len();
    let heading_to_submenu = menu.submenu.is_some() && ctx.input(|i| i.pointer.delta().x < 0.0);
    let anchor = button.rect.right_bottom() + vec2(0.0, 4.0);
    let screen = ctx.screen_rect();
    let margin = Frame::menu(&ctx.style()).total_margin();
    let widest = if state.recent.is_empty() { SUBMENU_WIDTH } else { RECENT_WIDTH };
    let inline = anchor.x - screen.left() < MENU_WIDTH + widest + 2.0 * margin.sum().x;
    if state.recent.is_empty() && menu.submenu.is_some_and(|(open, _)| open == Submenu::Recent) {
        menu.submenu = None;
    }
    let mut rows = Rows { state, shortcut, out, menu, heading_to_submenu, inline };

    let below = screen.bottom() - anchor.y - 20.0;
    let main = popup(ctx, id.with("main"), anchor, vec2(MENU_WIDTH, below), |ui| rows.main(ui, shown));

    let mut sub = Rect::NOTHING;
    if let Some((which, top)) = rows.menu.submenu.filter(|_| !inline) {
        let anchor = pos2(main.left() - 2.0, top - margin.top);
        let size = vec2(which.width(), screen.height() - 20.0);
        sub = popup(ctx, id.with(("sub", which)), anchor, size, |ui| rows.submenu_items(ui, which));
    }

    menu = rows.menu;
    let pressed_outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer.interact_pos().is_some_and(|p| ![button.rect, main, sub].iter().any(|r| r.contains(p)))
    });
    let escaped = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if out.len() > already_clicked || pressed_outside || escaped {
        menu = MenuState::default();
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, menu));
}

/// Show a menu panel whose top-right corner is at `anchor`, scrolling once it is taller than `size.y`. It moves
/// up when it would leave the window.
fn popup(ctx: &Context, id: Id, anchor: Pos2, size: Vec2, contents: impl FnOnce(&mut Ui)) -> Rect {
    let screen = ctx.screen_rect();
    let area = Area::new(id)
        .kind(UiKind::Menu)
        .order(Order::Foreground)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(anchor)
        .constrain_to(screen)
        .show(ctx, |ui| {
            Frame::menu(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.set_width(size.x);
                let max_height = size.y.max(ROW_HEIGHT * 5.0);
                ui.set_max_height(max_height);
                ScrollArea::vertical().max_height(max_height).show(ui, contents);
            });
        });
    area.response.rect
}

enum Trailing {
    Shortcut(Option<String>),
    /// `down`: the submenu unfolds below the row instead of beside it.
    Arrow { is_open: bool, down: bool },
}

struct RowStyle {
    font: FontId,
    text: Color32,
    weak: Color32,
}

/// Allocates a row and paints its background. The style is `None` when the row is scrolled out of view.
fn row_base(ui: &mut Ui, label: &str, enabled: bool, checked: bool, held: bool) -> (Response, Option<RowStyle>) {
    let sense = if enabled { CLICK } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled && ui.is_enabled(), checked, label));
    if !ui.is_rect_visible(rect) {
        return (response, None);
    }

    let visuals = ui.visuals();
    let mut text = visuals.widgets.inactive.text_color();
    if held || (enabled && response.hovered()) {
        text = visuals.widgets.hovered.text_color();
        ui.painter().rect_filled(rect, 4.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let mut weak = visuals.text_color().gamma_multiply(0.7);
    if !enabled {
        text = text.gamma_multiply(DISABLED_ALPHA);
        weak = weak.gamma_multiply(DISABLED_ALPHA);
    }
    let font = TextStyle::Button.resolve(ui.style());
    (response, Some(RowStyle { font, text, weak }))
}

fn row(ui: &mut Ui, label: &str, enabled: bool, checked: bool, trailing: Trailing) -> Response {
    let held = matches!(trailing, Trailing::Arrow { is_open: true, down: false });
    let (response, style) = row_base(ui, label, enabled, checked, held);
    let Some(RowStyle { font, text, weak }) = style else { return response };

    let rect = response.rect;
    let mid = rect.center().y;
    if checked {
        paint_check(ui.painter(), pos2(rect.left() + 11.0, mid), text);
    }
    ui.painter().text(pos2(rect.left() + GUTTER, mid), Align2::LEFT_CENTER, label, font.clone(), text);
    match trailing {
        Trailing::Shortcut(Some(keys)) => {
            ui.painter().text(pos2(rect.right() - 8.0, mid), Align2::RIGHT_CENTER, keys, font, weak);
        }
        Trailing::Shortcut(None) => {}
        Trailing::Arrow { is_open, down } => {
            let center = pos2(rect.right() - 11.0, mid);
            let flip = if is_open && down { -1.0 } else { 1.0 };
            let points = [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)]
                .map(|p| center + if down { vec2(p.y, p.x * flip) } else { p });
            ui.painter().add(Shape::line(points.to_vec(), Stroke::new(1.5_f32, weak)));
        }
    }
    response
}

/// File name on the left, its folder muted on the right, the full path as tooltip.
fn recent_row(ui: &mut Ui, path: &Path) -> Response {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let (response, style) = row_base(ui, &name, true, false, false);
    let Some(RowStyle { font, text, weak }) = style else { return response };

    const SPACE: f32 = 12.0;
    let folder = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let (left, right) = (response.rect.left() + GUTTER, response.rect.right() - 8.0);
    let mid = response.rect.center().y;
    let room = (right - left - SPACE).max(0.0);
    let folder_w = text_width(ui, &font, &folder).min((room - text_width(ui, &font, &name)).max(room * 0.35));
    let folder = elide(ui, &font, &folder, folder_w);
    let name = elide(ui, &font, &name, room - text_width(ui, &font, &folder));
    ui.painter().text(pos2(left, mid), Align2::LEFT_CENTER, name, font.clone(), text);
    ui.painter().text(pos2(right, mid), Align2::RIGHT_CENTER, folder, font, weak);
    response.on_hover_ui(|ui| {
        ui.label(path.to_string_lossy());
    })
}

fn separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, ui.visuals().widgets.noninteractive.bg_stroke);
}
