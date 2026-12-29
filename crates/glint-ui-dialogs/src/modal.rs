use crate::take_key;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{
    vec2, Align, Button, Color32, Context, Frame, Id, Key, Label, Layout, Modal, ModalResponse, RichText, ScrollArea,
    Sense, TextEdit, Ui,
};

const DANGER_FILL: Color32 = Color32::from_rgb(196, 43, 28);

/// Answer from [`confirm_delete`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirm {
    Pending,
    Yes,
    No,
}

/// What [`confirm`] shows.
#[derive(Clone, Copy, Debug)]
pub struct ConfirmSpec<'a> {
    pub title: &'a str,
    /// May contain line breaks; wraps, and scrolls when it is too tall for the window.
    pub body: &'a str,
    pub confirm_label: &'a str,
    pub cancel_label: &'a str,
    /// Optional third action, shown between the confirm and cancel buttons.
    pub alt_label: Option<&'a str>,
    /// Styles the confirm button as destructive.
    pub danger: bool,
    /// Shows a checkbox bound to `dont_ask_again`.
    pub dont_ask_label: Option<&'a str>,
}

/// Answer from [`confirm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Pending,
    Confirm,
    Alt,
    Cancel,
}

/// Outcome of [`RenameDialog::show`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameResult {
    Pending,
    Renamed(String),
    Cancelled,
}

pub(crate) fn show_modal<R>(
    ctx: &Context,
    id: Id,
    title: &str,
    content: impl FnOnce(&mut Ui) -> R,
) -> ModalResponse<R> {
    show_modal_up_to(ctx, id, title, 360.0, content)
}

/// [`show_modal`] for contents that need more than the usual width.
pub(crate) fn show_modal_up_to<R>(
    ctx: &Context,
    id: Id,
    title: &str,
    max_width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> ModalResponse<R> {
    let width = (ctx.screen_rect().width() - 48.0).clamp(120.0, max_width);
    Modal::new(id)
        .backdrop_color(Color32::from_black_alpha(140))
        .frame(Frame::window(&ctx.style()).inner_margin(16))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.label(RichText::new(title).heading());
            ui.add_space(8.0);
            content(ui)
        })
}

/// Right-aligned action and Cancel buttons; returns (action clicked, cancel clicked).
pub(crate) fn buttons(ui: &mut Ui, action: Button<'_>, enabled: bool) -> (bool, bool) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let size = [84.0, 26.0];
            let cancel = ui.add_sized(size, Button::new("Cancel")).clicked();
            let action = ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, action).clicked()).inner;
            (action, cancel)
        })
        .inner
    })
    .inner
}

/// True on the frame a stateless dialog appears, i.e. it was not shown on the previous one.
fn just_opened(ctx: &Context, id: Id) -> bool {
    let now = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let (opened, last) = d.get_temp::<(u64, u64)>(id).unwrap_or((now, now));
        let opened = if last + 1 < now { now } else { opened };
        d.insert_temp(id, (opened, now));
        opened == now
    })
}

/// Asks before moving a file to the Recycle Bin. Enter = Yes, Escape = No; Enter still held down from whatever
/// opened the dialog does not count, and Enter on a control reached with Tab activates that control instead.
pub fn confirm_delete(ctx: &Context, file_name: &str, dont_ask_again: &mut bool) -> Confirm {
    let spec = ConfirmSpec {
        title: "Delete this file?",
        body: "It will be moved to the Recycle Bin.",
        confirm_label: "Delete",
        cancel_label: "Cancel",
        alt_label: None,
        danger: true,
        dont_ask_label: Some("Don't ask again"),
    };
    let choice = ask(ctx, "glint_confirm_delete", &spec, dont_ask_again, true, |ui| {
        ui.add(Label::new(RichText::new(file_name).strong()).truncate());
        ui.label(spec.body);
    });
    match choice {
        Choice::Confirm => Confirm::Yes,
        Choice::Cancel => Confirm::No,
        Choice::Pending | Choice::Alt => Confirm::Pending,
    }
}

/// Modal question; call it every frame while open. Enter = `Confirm`, Escape = `Cancel`; the key press that opened
/// the dialog does not count, and the buttons cannot take keyboard focus.
///
/// `id` must be stable while the dialog is open and differ between different dialogs.
pub fn confirm(ctx: &Context, id: &str, spec: &ConfirmSpec<'_>, dont_ask_again: &mut bool) -> Choice {
    ask(ctx, id, spec, dont_ask_again, false, |ui| {
        let height = (ui.ctx().screen_rect().height() - 190.0).max(48.0);
        ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| ui.add(Label::new(spec.body).wrap()));
    })
}

/// Shared by the confirmations. `focusable` is how [`confirm_delete`] works: Tab reaches the buttons, Enter goes to
/// the focused control if there is one, and Escape cancels even on the opening frame.
fn ask(
    ctx: &Context,
    id: &str,
    spec: &ConfirmSpec<'_>,
    dont_ask_again: &mut bool,
    focusable: bool,
    body: impl FnOnce(&mut Ui),
) -> Choice {
    let opening = just_opened(ctx, Id::new(("glint_confirm_opened", id)));
    if opening {
        ctx.memory_mut(|m| m.stop_text_input());
    }
    let escape = take_key(ctx, Key::Escape) && (focusable || !opening);
    let enter = (!focusable || ctx.memory(|m| m.focused().is_none())) && take_key(ctx, Key::Enter) && !opening;

    let clicked = show_modal(ctx, Id::new(("glint_confirm", id)), spec.title, |ui| {
        body(ui);
        if let Some(label) = spec.dont_ask_label {
            ui.add_space(8.0);
            ui.checkbox(dont_ask_again, label);
        }
        choice_buttons(ui, spec, focusable)
    })
    .inner;

    if escape {
        Choice::Cancel
    } else if clicked == Choice::Pending && enter {
        Choice::Confirm
    } else {
        clicked
    }
}

/// Right-aligned confirm, alt and cancel buttons; `Pending` when none was clicked.
fn choice_buttons(ui: &mut Ui, spec: &ConfirmSpec<'_>, focusable: bool) -> Choice {
    let sense = if focusable { Sense::click() } else { Sense::CLICK };
    let count = if spec.alt_label.is_some() { 3.0 } else { 2.0 };
    let width = ((ui.available_width() - (count - 1.0) * ui.spacing().item_spacing.x) / count).min(84.0);
    let button = |text: RichText| Button::new(text).min_size(vec2(width, 26.0)).sense(sense).truncate();
    let mut choice = Choice::Pending;
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(button(spec.cancel_label.into())).clicked() {
                choice = Choice::Cancel;
            }
            if let Some(alt) = spec.alt_label {
                if ui.add(button(alt.into())).clicked() {
                    choice = Choice::Alt;
                }
            }
            let text = RichText::new(spec.confirm_label);
            let confirm = if spec.danger { button(text.color(Color32::WHITE)).fill(DANGER_FILL) } else { button(text) };
            if ui.add(confirm).clicked() {
                choice = Choice::Confirm;
            }
        });
    });
    choice
}

/// Modal rename prompt; keep it alive until `show` returns something other than `Pending`.
pub struct RenameDialog {
    original: String,
    text: String,
    error: Option<String>,
    opened: bool,
}

impl RenameDialog {
    /// Prompt pre-filled with `current_name`.
    pub fn new(current_name: &str) -> Self {
        Self { original: current_name.to_owned(), text: current_name.to_owned(), error: None, opened: false }
    }

    /// Draws the prompt. Enter = OK, Escape = Cancel. Confirming the unchanged name counts as `Cancelled`.
    pub fn show(
        &mut self,
        ctx: &Context,
        validate: &dyn Fn(&str) -> std::result::Result<(), String>,
    ) -> RenameResult {
        let field = Id::new("glint_rename_field");
        let opening = !self.opened;
        if opening {
            self.opened = true;
            let mut state = TextEditState::default();
            let end = CCursor::new(stem_len(&self.text));
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), end)));
            state.store(ctx, field);
        }
        let escape = take_key(ctx, Key::Escape);
        // Taken before the text field sees it, so a rejected Enter does not cost the field its focus.
        let enter =
            ctx.memory(|m| m.focused().is_none_or(|f| f == field)) && take_key(ctx, Key::Enter) && !opening;

        let (ok, cancel) = show_modal(ctx, Id::new("glint_rename"), "Rename", |ui| {
            let edit = ui.add(TextEdit::singleline(&mut self.text).id(field).desired_width(f32::INFINITY));
            if opening {
                edit.request_focus();
            }
            if edit.changed() {
                self.revalidate(validate);
            }
            let error = self.error.as_deref().unwrap_or_default();
            ui.label(RichText::new(error).small().color(ui.visuals().error_fg_color));
            buttons(ui, Button::new("OK"), self.error.is_none())
        })
        .inner;

        if escape || cancel {
            return RenameResult::Cancelled;
        }
        if ok || enter {
            self.revalidate(validate);
            if self.text == self.original {
                return RenameResult::Cancelled;
            }
            if self.error.is_none() {
                return RenameResult::Renamed(self.text.clone());
            }
        }
        RenameResult::Pending
    }

    fn revalidate(&mut self, validate: &dyn Fn(&str) -> std::result::Result<(), String>) {
        self.error = if self.text == self.original { None } else { validate(&self.text).err() };
    }
}

/// Number of characters before the extension; the whole name when there is none.
fn stem_len(name: &str) -> usize {
    let end = name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len());
    name[..end].chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{click_events, frame, key, release, sized_frame, text_rect};
    use egui::{Event, Pos2, Rect, Vec2};

    fn not_empty(name: &str) -> std::result::Result<(), String> {
        if name.is_empty() || name.contains('?') {
            Err("bad name".into())
        } else {
            Ok(())
        }
    }

    #[test]
    fn stem_selection() {
        for (name, len) in [("a.b.jpg", 3), (".hidden", 7), ("noext", 5), ("", 0), ("žluťý.png", 5), ("x.", 1)] {
            assert_eq!(stem_len(name), len, "{name}");
        }
    }

    #[test]
    fn typing_replaces_only_the_stem() {
        let ctx = Context::default();
        let mut dialog = RenameDialog::new("a.b.jpg");
        let mut show = |t, events| frame(&ctx, t, events, |ctx| dialog.show(ctx, &not_empty));
        assert_eq!(show(0.0, vec![key(Key::Enter)]), RenameResult::Pending);
        assert_eq!(show(0.1, vec![release(Key::Enter)]), RenameResult::Pending);
        assert_eq!(show(0.2, vec![Event::Text("new".into())]), RenameResult::Pending);
        assert_eq!(show(0.3, vec![key(Key::Enter)]), RenameResult::Renamed("new.jpg".into()));
    }

    #[test]
    fn invalid_name_blocks_enter_and_keeps_focus() {
        let ctx = Context::default();
        let mut dialog = RenameDialog::new("a.jpg");
        let mut show = |t, events| frame(&ctx, t, events, |ctx| dialog.show(ctx, &not_empty));
        show(0.0, vec![]);
        show(0.1, vec![Event::Text("?".into())]);
        assert_eq!(show(0.2, vec![key(Key::Enter)]), RenameResult::Pending);
        show(0.3, vec![release(Key::Enter), key(Key::Backspace), release(Key::Backspace)]);
        show(0.4, vec![Event::Text("b".into())]);
        assert_eq!(show(0.5, vec![key(Key::Enter)]), RenameResult::Renamed("b.jpg".into()));
    }

    #[test]
    fn unchanged_name_and_escape_cancel() {
        for k in [Key::Enter, Key::Escape] {
            let ctx = Context::default();
            let mut dialog = RenameDialog::new("a.jpg");
            let taken = |_: &str| Err("already exists".to_owned());
            assert_eq!(frame(&ctx, 0.0, vec![], |ctx| dialog.show(ctx, &taken)), RenameResult::Pending);
            assert_eq!(frame(&ctx, 0.1, vec![key(k)], |ctx| dialog.show(ctx, &taken)), RenameResult::Cancelled);
        }
    }

    #[test]
    fn confirm_keys() {
        let ctx = Context::default();
        let mut dont_ask = false;
        let mut show = |t, events| frame(&ctx, t, events, |ctx| confirm_delete(ctx, "a.jpg", &mut dont_ask));
        assert_eq!(show(0.0, vec![key(Key::Enter)]), Confirm::Pending, "the Enter that opened it");
        assert_eq!(show(0.1, vec![key(Key::Enter)]), Confirm::Pending, "key repeat");
        assert_eq!(show(0.2, vec![release(Key::Enter)]), Confirm::Pending);
        assert_eq!(show(0.3, vec![key(Key::Enter)]), Confirm::Yes);
        assert_eq!(show(0.4, vec![release(Key::Enter), key(Key::Escape)]), Confirm::No);

        frame(&ctx, 0.5, vec![release(Key::Escape)], |_| ());
        assert_eq!(show(0.6, vec![key(Key::Enter)]), Confirm::Pending, "reopened");
        assert!(!dont_ask);
    }

    const SPEC: ConfirmSpec<'_> = ConfirmSpec {
        title: "Replace the original?",
        body: "Your edits\nwill be saved.",
        confirm_label: "Replace",
        cancel_label: "Cancel",
        alt_label: Some("Save as…"),
        danger: true,
        dont_ask_label: Some("Don't ask again"),
    };

    /// Opens `spec`, clicks the text `label` and returns the answer to the click and the final checkbox state.
    fn click(spec: &ConfirmSpec<'_>, label: &str, size: Vec2) -> (Choice, bool) {
        let ctx = Context::default();
        let mut dont_ask = false;
        let mut choice = Choice::Pending;
        let mut show = |t, events| sized_frame(&ctx, size, t, events, |ctx| choice = confirm(ctx, "x", spec, &mut dont_ask));
        show(0.0, vec![]);
        let out = show(0.1, vec![]);
        let pos = text_rect(&out, label).expect(label).center();
        for (n, event) in click_events(pos).into_iter().enumerate() {
            show(0.2 + n as f64 * 0.1, vec![event]);
        }
        (choice, dont_ask)
    }

    #[test]
    fn confirm_buttons_and_checkbox() {
        let size = vec2(1000.0, 700.0);
        for (label, choice) in [
            ("Replace", Choice::Confirm),
            ("Save as…", Choice::Alt),
            ("Cancel", Choice::Cancel),
            ("Replace the original?", Choice::Pending),
        ] {
            assert_eq!(click(&SPEC, label, size), (choice, false), "{label}");
        }
        assert_eq!(click(&SPEC, "Don't ask again", size), (Choice::Pending, true));
    }

    #[test]
    fn optional_parts_are_hidden_without_a_label() {
        let ctx = Context::default();
        let spec = ConfirmSpec { alt_label: None, dont_ask_label: None, ..SPEC };
        let mut dont_ask = false;
        let mut show = |t, events| {
            sized_frame(&ctx, vec2(1000.0, 700.0), t, events, |ctx| {
                confirm(ctx, "x", &spec, &mut dont_ask);
            })
        };
        show(0.0, vec![]);
        let out = show(0.1, vec![]);
        assert!(text_rect(&out, "Cancel").is_some());
        assert!(text_rect(&out, "Save as…").is_none() && text_rect(&out, "Don't ask again").is_none());
        show(0.2, vec![key(Key::Tab), release(Key::Tab)]);
        show(0.3, vec![key(Key::Space), release(Key::Space)]);
        assert!(!dont_ask);
    }

    #[test]
    fn confirm_keys_ignore_the_opening_press() {
        for (k, choice) in [(Key::Enter, Choice::Confirm), (Key::Escape, Choice::Cancel)] {
            let ctx = Context::default();
            let mut dont_ask = false;
            let mut show = |t, events| frame(&ctx, t, events, |ctx| confirm(ctx, "x", &SPEC, &mut dont_ask));
            assert_eq!(show(0.0, vec![key(k)]), Choice::Pending, "opening press");
            assert_eq!(show(0.1, vec![key(k)]), Choice::Pending, "key repeat");
            assert_eq!(show(0.2, vec![release(k)]), Choice::Pending);
            assert_eq!(show(0.3, vec![key(k)]), choice);
            assert!(!dont_ask);
        }
    }

    #[test]
    fn tab_never_focuses_a_button() {
        let ctx = Context::default();
        let mut dont_ask = false;
        let mut show = |t, events| frame(&ctx, t, events, |ctx| confirm(ctx, "x", &SPEC, &mut dont_ask));
        show(0.0, vec![]);
        for n in 0..5 {
            let t = 1.0 + n as f64;
            assert_eq!(show(t, vec![key(Key::Tab), release(Key::Tab)]), Choice::Pending);
            assert_eq!(show(t + 0.5, vec![key(Key::Space), release(Key::Space)]), Choice::Pending);
        }
        assert_eq!(show(9.0, vec![key(Key::Enter)]), Choice::Confirm);
    }

    #[test]
    fn dialogs_do_not_share_the_opening_frame() {
        let ctx = Context::default();
        let mut dont_ask = false;
        let mut show = |id: &str, t, events| frame(&ctx, t, events, |ctx| confirm(ctx, id, &SPEC, &mut dont_ask));
        show("a", 0.0, vec![]);
        assert_eq!(show("a", 0.1, vec![]), Choice::Pending);
        assert_eq!(show("b", 0.2, vec![key(Key::Enter)]), Choice::Pending, "b has only just opened");
        show("b", 0.3, vec![release(Key::Enter)]);
        assert_eq!(show("b", 0.4, vec![key(Key::Enter)]), Choice::Confirm);
    }

    #[test]
    fn long_body_stays_on_a_small_screen() {
        let body = "A fairly long line of text that has to wrap at this width.\n".repeat(40);
        let spec = ConfirmSpec { body: &body, ..SPEC };
        for size in [vec2(420.0, 320.0), vec2(420.0, 700.0), vec2(300.0, 320.0)] {
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let ctx = Context::default();
            let mut dont_ask = false;
            for n in 0..4 {
                let out = sized_frame(&ctx, size, n as f64 * 0.1, vec![], |ctx| {
                    confirm(ctx, "x", &spec, &mut dont_ask);
                });
                if n == 0 {
                    assert!(text_rect(&out, "Replace").is_none(), "the first pass only measures");
                    continue;
                }
                let area = ctx.memory(|m| m.area_rect(Id::new(("glint_confirm", "x")))).expect("shown");
                assert!(screen.contains_rect(area), "{area:?} in {screen:?}");
                for label in ["Cancel", "Save as…", "Replace", "Don't ask again"] {
                    assert!(area.contains_rect(text_rect(&out, label).expect(label)), "{label} at {size:?}");
                }
            }
            assert_eq!(click(&spec, "Replace", size).0, Choice::Confirm);
        }
    }
}
