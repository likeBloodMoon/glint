use crate::modal::{buttons, show_modal};
use crate::take_key;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{
    pos2, vec2, Button, Context, Id, Key, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, TextEdit, Ui,
    WidgetInfo, WidgetType,
};

/// Longest side, in pixels, [`ResizeDialog`] lets the user ask for.
pub const MAX_RESIZE_SIDE: u32 = 32768;

const MAX: u64 = MAX_RESIZE_SIDE as u64;
const LARGE_PIXELS: u64 = 100_000_000;
const PERCENT_PRESETS: [u32; 4] = [25, 50, 75, 200];
const LONG_SIDE_PRESETS: [u32; 4] = [1280, 1920, 2560, 3840];

/// Index of the percent field; 0 and 1 are width and height.
const PERCENT: usize = 2;
const LABELS: [&str; 3] = ["Width (px)", "Height (px)", "Percent"];

/// Outcome of [`ResizeDialog::show`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeResult {
    Pending,
    Apply([u32; 2]),
    Cancelled,
}

/// A size plus the side it was derived from, so locking again never works from a rounded value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sized {
    size: [u32; 2],
    driver: usize,
}

fn clamp_side(v: u64) -> u32 {
    v.clamp(1, MAX) as u32
}

fn long_axis(original: [u32; 2]) -> usize {
    (original[1] > original[0]) as usize
}

/// Unclamped length of the other side when side `axis` is `value`, in the ratio of `original`.
fn dependent(original: [u32; 2], axis: usize, value: u32) -> u64 {
    let (a, b) = (original[axis] as u64, original[1 - axis] as u64);
    (2 * value as u64 * b + a) / (2 * a)
}

/// Side `axis` set to `value` in the original ratio. When the other side would pass the maximum, that side is
/// set to the maximum instead, which keeps the ratio.
fn locked_size(original: [u32; 2], axis: usize, value: u64) -> Sized {
    let mut driver = axis;
    let mut value = clamp_side(value);
    if dependent(original, axis, value) > MAX {
        driver = 1 - axis;
        value = MAX_RESIZE_SIDE;
    }
    let mut size = [value; 2];
    size[1 - driver] = clamp_side(dependent(original, driver, value));
    Sized { size, driver }
}

fn long_side_size(original: [u32; 2], value: u64) -> Sized {
    locked_size(original, long_axis(original), value)
}

fn percent_size(original: [u32; 2], percent: f64) -> Sized {
    let long = original[long_axis(original)] as f64;
    long_side_size(original, (long * percent / 100.0).round() as u64)
}

/// Linear scale of `s` as text; empty when the two sides are scaled differently.
fn percent_text(original: [u32; 2], s: Sized) -> String {
    if locked_size(original, s.driver, s.size[s.driver] as u64).size != s.size {
        return String::new();
    }
    let text = format!("{:.1}", s.size[s.driver] as f64 * 100.0 / original[s.driver] as f64);
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn pixels(size: [u32; 2]) -> u64 {
    size[0] as u64 * size[1] as u64
}

fn summary(original: [u32; 2], size: [u32; 2]) -> String {
    let mp = pixels(size) as f64 / 1e6;
    let mp = match mp {
        m if m < 0.01 => "<0.01".to_owned(),
        m if m < 0.1 => format!("{m:.2}"),
        m => format!("{m:.1}"),
    };
    let share = pixels(size) as f64 * 100.0 / pixels(original) as f64;
    let share = if share < 1.0 { "<1".to_owned() } else { format!("{share:.0}") };
    format!("{} x {} px, {mp} MP ({share}% of original)", size[0], size[1])
}

fn warning(original: [u32; 2], size: [u32; 2]) -> &'static str {
    let enlarging = size[0] > original[0] || size[1] > original[1];
    let large = size != original && pixels(size) > LARGE_PIXELS;
    match (enlarging, large) {
        (true, true) => "Enlarging cannot add detail; over 100 MP is slow",
        (true, false) => "Enlarging cannot add detail",
        (false, true) => "Over 100 MP: slow and needs a lot of memory",
        (false, false) => "",
    }
}

/// Modal resize prompt; keep it alive until `show` returns something other than `Pending`.
pub struct ResizeDialog {
    original: [u32; 2],
    current: Sized,
    /// What `current` was when the focused field got the focus; restored if it is left empty.
    saved: Sized,
    locked: bool,
    text: [String; 3],
    invalid: bool,
    focused: Option<usize>,
    opened: bool,
}

impl ResizeDialog {
    /// Prompt starting at the `current` size with the aspect ratio locked.
    pub fn new(current: [u32; 2]) -> Self {
        let original = current.map(|v| v.max(1));
        let start = if original.iter().any(|&v| v > MAX_RESIZE_SIDE) {
            long_side_size(original, MAX)
        } else {
            Sized { size: original, driver: 0 }
        };
        let mut dialog = Self {
            original,
            current: start,
            saved: start,
            locked: true,
            text: Default::default(),
            invalid: false,
            focused: None,
            opened: false,
        };
        dialog.set(start);
        dialog
    }

    /// The size Apply would return right now; the last valid one while a field is empty.
    pub fn size(&self) -> [u32; 2] {
        self.current.size
    }

    /// Draws the prompt. Enter = Resize (ignored while the size is unchanged or invalid), Escape = Cancel; the key
    /// press that opened the dialog does not count.
    pub fn show(&mut self, ctx: &Context) -> ResizeResult {
        let opening = !std::mem::replace(&mut self.opened, true);
        let escape = take_key(ctx, Key::Escape) && !opening;
        // Taken before a text field sees it, so an ignored Enter does not cost the field its focus.
        let in_field = ctx.memory(|m| m.focused().is_none_or(|f| (0..3).any(|n| f == field_id(n))));
        let enter = in_field && take_key(ctx, Key::Enter) && !opening;

        let (ok, cancel) = show_modal(ctx, Id::new("glint_resize"), "Resize image", |ui| {
            self.fields(ui, opening);
            ui.add_space(6.0);
            self.presets(ui);
            ui.add_space(6.0);
            let result =
                if self.invalid { "Enter a size".to_owned() } else { summary(self.original, self.current.size) };
            ui.weak(result);
            let warning = if self.invalid { "" } else { warning(self.original, self.current.size) };
            ui.label(RichText::new(warning).small().color(ui.visuals().warn_fg_color));
            let selection = ui.visuals().selection;
            let resize =
                Button::new(RichText::new("Resize").color(selection.stroke.color)).fill(selection.bg_fill);
            buttons(ui, resize, self.can_apply())
        })
        .inner;

        if escape || cancel {
            ResizeResult::Cancelled
        } else if (ok || enter) && self.can_apply() {
            ResizeResult::Apply(self.current.size)
        } else {
            ResizeResult::Pending
        }
    }

    fn can_apply(&self) -> bool {
        !self.invalid && self.current.size != self.original
    }

    fn fields(&mut self, ui: &mut Ui, opening: bool) {
        let lock_width = 24.0;
        let width = ((ui.available_width() - lock_width - 3.0 * ui.spacing().item_spacing.x) / 3.0).max(40.0);
        ui.horizontal_top(|ui| {
            self.field(ui, 0, width, opening);
            let lock = ui
                .vertical(|ui| {
                    ui.label("");
                    ui.allocate_space(vec2(lock_width, ui.spacing().interact_size.y)).1
                })
                .inner;
            self.field(ui, 1, width, false);
            // Registered after Height, so Tab goes straight from Width to Height.
            if lock_toggle(ui, lock, self.locked).clicked() {
                self.set_locked(!self.locked);
            }
            self.field(ui, PERCENT, width, false);
        });
    }

    fn field(&mut self, ui: &mut Ui, n: usize, width: f32, opening: bool) {
        ui.vertical(|ui| {
            let label = ui.label(LABELS[n]);
            let id = field_id(n);
            let edit = TextEdit::singleline(&mut self.text[n]).id(id).char_limit(7).desired_width(width - 8.0);
            let edit = ui.add(edit).labelled_by(label.id);
            if opening {
                edit.request_focus();
            }
            if edit.has_focus() {
                if self.focused != Some(n) {
                    self.leave_field();
                    self.focused = Some(n);
                    self.saved = self.current;
                    let by_pointer = ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
                    if opening || !(by_pointer || edit.changed()) {
                        select_all(ui.ctx(), id, &self.text[n]);
                    }
                }
            } else if self.focused == Some(n) {
                self.leave_field();
            }
            if edit.changed() {
                self.typed(n);
            }
        });
    }

    fn presets(&mut self, ui: &mut Ui) {
        let original = self.original;
        let mut picked = None;
        let mut preset = |ui: &mut Ui, label: String, target: Sized| {
            if target.size != original && ui.small_button(label).clicked() {
                picked = Some(target);
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.label("Scale");
            for p in PERCENT_PRESETS {
                preset(ui, format!("{p}%"), percent_size(original, p as f64));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Long side");
            for v in LONG_SIDE_PRESETS {
                preset(ui, v.to_string(), long_side_size(original, v as u64));
            }
        });
        if let Some(target) = picked {
            self.set(target);
        }
    }

    /// Makes `target` the current size and rewrites every field from it.
    fn set(&mut self, target: Sized) {
        self.current = target;
        self.invalid = false;
        self.text = [target.size[0].to_string(), target.size[1].to_string(), percent_text(self.original, target)];
    }

    fn set_side(&mut self, axis: usize, value: u64) {
        let target = if self.locked {
            locked_size(self.original, axis, value)
        } else {
            let mut size = self.current.size;
            size[axis] = clamp_side(value);
            Sized { size, driver: axis }
        };
        self.set(target);
    }

    fn set_percent(&mut self, percent: f64) {
        self.set(percent_size(self.original, percent));
    }

    fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        if locked {
            let Sized { size, driver } = self.current;
            self.set(locked_size(self.original, driver, size[driver] as u64));
        }
    }

    /// Applies the text of field `n` after an edit.
    fn typed(&mut self, n: usize) {
        if n == PERCENT {
            let mut text = self.text[n].replace(',', ".");
            text.retain(|c| c.is_ascii_digit() || c == '.');
            let percent = text.parse::<f64>().ok().filter(|p| *p > 0.0);
            // Typing a character that is filtered out must not re-apply the rounded percentage.
            let same = text == percent_text(self.original, self.current);
            match percent {
                Some(_) if same => self.set(self.current),
                Some(p) => {
                    self.set_percent(p);
                    // Keep "12." as typed, but show what a value past the limit was cut to.
                    if self.original[long_axis(self.original)] as f64 * p / 100.0 < MAX as f64 + 0.5 {
                        self.text[PERCENT] = text;
                    }
                }
                None => {
                    self.text[PERCENT] = text;
                    self.invalid = true;
                }
            }
        } else {
            self.text[n].retain(|c| c.is_ascii_digit());
            match self.text[n].parse::<u64>().ok().filter(|v| *v > 0) {
                Some(v) if v == self.current.size[n] as u64 => self.set(self.current),
                Some(v) => self.set_side(n, v),
                None => self.invalid = true,
            }
        }
    }

    fn leave_field(&mut self) {
        self.focused = None;
        if self.invalid {
            self.set(self.saved);
        }
    }
}

fn field_id(n: usize) -> Id {
    Id::new(("glint_resize_field", n))
}

pub(crate) fn select_all(ctx: &Context, id: Id, text: &str) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let end = CCursor::new(text.chars().count());
    state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), end)));
    state.store(ctx, id);
}

fn lock_toggle(ui: &Ui, rect: Rect, locked: bool) -> Response {
    let response = ui.interact(rect, Id::new("glint_resize_lock"), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), locked, "Lock aspect ratio"));
    let visuals = ui.style().interact(&response);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let color = if locked { visuals.text_color() } else { ui.visuals().weak_text_color() };
    paint_padlock(ui, rect.center(), color, locked);
    response.on_hover_text(if locked { "Aspect ratio locked" } else { "Aspect ratio unlocked" })
}

fn paint_padlock(ui: &Ui, center: Pos2, color: egui::Color32, locked: bool) {
    let body = Rect::from_center_size(center + vec2(0.0, 3.0), vec2(11.0, 8.0));
    ui.painter().rect_filled(body, 1.5, color);
    let radius = 3.5;
    // Open: the shackle swings out to the right and only its near leg reaches the body.
    let (x, far_leg) = if locked { (center.x, body.top()) } else { (center.x + 2.0 * radius, body.top() - 2.0) };
    let top = body.top() - 3.0;
    let mut points = vec![pos2(x - radius, body.top())];
    points.extend((0..=8).map(|i| {
        let angle = std::f32::consts::PI * (1.0 + i as f32 / 8.0);
        pos2(x, top) + radius * vec2(angle.cos(), angle.sin())
    }));
    points.push(pos2(x + radius, far_leg));
    ui.painter().add(Shape::line(points, Stroke::new(1.5_f32, color)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{click_events, frame, key, release, sized_frame, text_rect};
    use egui::{Event, Vec2};

    const M: u32 = MAX_RESIZE_SIDE;

    #[test]
    fn locked_sides_follow_the_original_ratio() {
        assert_eq!(locked_size([3000, 2000], 0, 1920).size, [1920, 1280]);
        assert_eq!(locked_size([3000, 2000], 1, 1000).size, [1500, 1000]);
        assert_eq!(locked_size([3, 2], 0, 0).size, [1, 1]);
        assert_eq!(locked_size([100, 100], 0, u64::MAX).size, [M, M]);
        assert_eq!(locked_size([1000, 2000], 0, 30000), Sized { size: [16384, M], driver: 1 });
    }

    #[test]
    fn extreme_ratios() {
        let strip = [30000, 3];
        assert_eq!(locked_size(strip, 0, 1000).size, [1000, 1]);
        assert_eq!(locked_size(strip, 1, 1).size, [10000, 1]);
        assert_eq!(locked_size(strip, 1, 100).size, [M, 3]);
        assert_eq!(percent_size(strip, 50.0).size, [15000, 2]);
        assert_eq!(percent_size([3, 30000], 0.0001).size, [1, 1]);
        assert_eq!(locked_size([u32::MAX, 1], 1, M as u64).size, [M, 1]);
    }

    #[test]
    fn percent_and_long_side() {
        assert_eq!(percent_size([3000, 2000], 50.0).size, [1500, 1000]);
        assert_eq!(percent_size([3000, 2000], 1e30).size, [M, 21845]);
        assert_eq!(long_side_size([3000, 2000], 1920).size, [1920, 1280]);
        assert_eq!(long_side_size([2000, 3000], 1920).size, [1280, 1920]);
        assert_eq!(long_side_size([500, 500], 1920).size, [1920, 1920]);
    }

    #[test]
    fn fifty_alternating_edits_do_not_drift() {
        let original = [4031, 3023];
        let mut d = ResizeDialog::new(original);
        for n in 0..50u32 {
            let (axis, value) = ((n % 2) as usize, 7 + n * 13);
            d.set_side(axis, value as u64);
            assert_eq!(d.size(), locked_size(original, axis, value as u64).size);
            d.set_locked(false);
            d.set_locked(true);
            assert_eq!(d.size(), locked_size(original, axis, value as u64).size, "locking again");
        }
        d.set_side(1, 3023);
        assert_eq!(d.size(), original);
    }

    #[test]
    fn unlocked_sides_are_independent_until_locked_again() {
        let mut d = ResizeDialog::new([3000, 2000]);
        d.set_locked(false);
        d.set_side(0, 600);
        assert_eq!(d.size(), [600, 2000]);
        assert_eq!(d.text, ["600", "2000", ""]);
        d.set_side(1, 99999);
        assert_eq!(d.size(), [600, M]);
        assert_eq!(d.text[1], M.to_string());
        d.set_side(1, 1000);
        d.set_locked(true);
        assert_eq!(d.size(), [1500, 1000]);
        assert_eq!(d.text, ["1500", "1000", "50"]);
    }

    #[test]
    fn typed_text_is_filtered_and_clamped() {
        let mut d = ResizeDialog::new([3001, 2000]);
        let mut typed = |n: usize, text: &str| {
            d.text[n] = text.into();
            d.typed(n);
            (d.size(), d.text[n].clone(), d.invalid)
        };
        assert_eq!(typed(PERCENT, "12,5x"), ([375, 250], "12.5".into(), false));
        assert_eq!(typed(PERCENT, "9999"), ([M, 21838], "1091.9".into(), false));
        assert_eq!(typed(0, "15a00"), ([1500, 1000], "1500".into(), false));
        assert_eq!(typed(1, "1000z"), ([1500, 1000], "1000".into(), false), "an ignored character changes nothing");
        assert_eq!(typed(0, "0"), ([1500, 1000], "0".into(), true));
        assert_eq!(typed(1, ""), ([1500, 1000], "".into(), true));
        assert_eq!(typed(PERCENT, "."), ([1500, 1000], ".".into(), true));
        assert_eq!(typed(0, "999999"), ([M, 21838], M.to_string(), false));
    }

    #[test]
    fn oversized_or_empty_originals_start_in_range() {
        assert_eq!(ResizeDialog::new([65536, 100]).size(), [M, 50]);
        assert_eq!(ResizeDialog::new([0, 0]).size(), [1, 1]);
    }

    #[test]
    fn result_and_warning_lines() {
        assert_eq!(summary([3000, 2000], [1920, 1280]), "1920 x 1280 px, 2.5 MP (41% of original)");
        assert_eq!(summary([3000, 2000], [1, 1]), "1 x 1 px, <0.01 MP (<1% of original)");
        assert_eq!(warning([3000, 2000], [1500, 1000]), "");
        assert!(warning([3000, 2000], [3000, 2001]).starts_with("Enlarging"));
        assert!(warning([20000, 10000], [19000, 9500]).starts_with("Over 100 MP"));
        assert_eq!(warning([20000, 10000], [20000, 10000]), "");
        let both = warning([3000, 2000], [30000, 20000]);
        assert!(both.contains("detail") && both.contains("100 MP"));
    }

    #[test]
    fn enter_applies_only_a_changed_size() {
        let ctx = Context::default();
        let mut d = ResizeDialog::new([3000, 2000]);
        assert_eq!(frame(&ctx, 0.0, vec![key(Key::Enter)], |ctx| d.show(ctx)), ResizeResult::Pending, "opening press");
        frame(&ctx, 0.1, vec![release(Key::Enter)], |ctx| d.show(ctx));
        assert_eq!(frame(&ctx, 0.2, vec![key(Key::Enter)], |ctx| d.show(ctx)), ResizeResult::Pending, "unchanged");
        frame(&ctx, 0.3, vec![release(Key::Enter)], |ctx| d.show(ctx));
        assert_eq!(ctx.memory(|m| m.focused()), Some(field_id(0)));
        d.set_side(0, 1500);
        assert_eq!(frame(&ctx, 0.4, vec![key(Key::Enter)], |ctx| d.show(ctx)), ResizeResult::Apply([1500, 1000]));
    }

    #[test]
    fn escape_cancels_but_not_when_it_opened_the_dialog() {
        let ctx = Context::default();
        let mut d = ResizeDialog::new([3000, 2000]);
        assert_eq!(frame(&ctx, 0.0, vec![key(Key::Escape)], |ctx| d.show(ctx)), ResizeResult::Pending);
        frame(&ctx, 0.1, vec![release(Key::Escape)], |ctx| d.show(ctx));
        assert_eq!(frame(&ctx, 0.2, vec![key(Key::Escape)], |ctx| d.show(ctx)), ResizeResult::Cancelled);
    }

    #[test]
    fn typing_and_tab() {
        let ctx = Context::default();
        let mut d = ResizeDialog::new([3000, 2000]);
        let mut show = |t, events| {
            let r = frame(&ctx, t, events, |ctx| d.show(ctx));
            (r, d.size(), d.text.clone(), ctx.memory(|m| m.focused()))
        };
        let tab = || vec![key(Key::Tab), release(Key::Tab)];
        show(0.0, vec![]);
        let (_, size, text, _) = show(0.1, vec![Event::Text("600".into())]);
        assert_eq!((size, text), ([600, 400], ["600", "400", "20"].map(String::from)));
        assert_eq!(show(0.2, tab()).3, Some(field_id(1)));
        assert_eq!(show(0.3, vec![Event::Text("1000".into())]).1, [1500, 1000], "Tab selected the old text");
        assert_eq!(show(0.4, vec![key(Key::Backspace), release(Key::Backspace)]).1, [150, 100]);
        for n in 0..3 {
            show(0.5 + n as f64 * 0.1, vec![key(Key::Backspace), release(Key::Backspace)]);
        }
        assert_eq!(show(0.9, vec![key(Key::Enter)]).0, ResizeResult::Pending, "empty field");
        let (_, size, text, _) = show(1.0, vec![release(Key::Enter), key(Key::Tab), release(Key::Tab)]);
        assert_eq!((size, text[1].as_str()), ([600, 400], "400"), "an empty field gets its old value back");
        assert_eq!(show(1.1, vec![key(Key::Space), release(Key::Space)]).3, Some(Id::new("glint_resize_lock")));
        assert!(!d.locked);
    }

    fn click(d: &mut ResizeDialog, label: &str, size: Vec2) -> ResizeResult {
        let ctx = Context::default();
        let mut result = ResizeResult::Pending;
        let mut show = |t, events| sized_frame(&ctx, size, t, events, |ctx| result = d.show(ctx));
        show(0.0, vec![]);
        let pos = text_rect(&show(0.1, vec![]), label).expect(label).center();
        for (n, event) in click_events(pos).into_iter().enumerate() {
            show(0.2 + n as f64 * 0.1, vec![event]);
        }
        result
    }

    #[test]
    fn buttons_and_presets() {
        let size = vec2(420.0, 420.0);
        let mut d = ResizeDialog::new([3000, 2000]);
        assert_eq!(click(&mut d, "Resize", size), ResizeResult::Pending, "disabled while unchanged");
        assert_eq!(click(&mut d, "1920", size), ResizeResult::Pending);
        assert_eq!(d.size(), [1920, 1280]);
        assert_eq!(click(&mut d, "Resize", size), ResizeResult::Apply([1920, 1280]));
        click(&mut d, "50%", size);
        assert_eq!(d.size(), [1500, 1000]);
        assert_eq!(click(&mut d, "Cancel", size), ResizeResult::Cancelled);
    }

    #[test]
    fn fits_a_narrow_window_and_hides_useless_presets() {
        for size in [vec2(420.0, 320.0), vec2(300.0, 420.0)] {
            let ctx = Context::default();
            let mut d = ResizeDialog::new([1920, 1080]);
            d.set_side(0, 30000);
            let mut out = None;
            for n in 0..4 {
                out = Some(sized_frame(&ctx, size, n as f64 * 0.1, vec![], |ctx| {
                    d.show(ctx);
                }));
            }
            let out = out.expect("shown");
            let area = ctx.memory(|m| m.area_rect(Id::new("glint_resize"))).expect("shown");
            assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(area), "{area:?} in {size:?}");
            for label in ["Width (px)", "Height (px)", "Percent", "200%", "3840", "Resize", "Cancel"] {
                assert!(area.contains_rect(text_rect(&out, label).expect(label)), "{label} at {size:?}");
            }
            assert!(text_rect(&out, "1920").is_none(), "equals the current size");
        }
    }
}
