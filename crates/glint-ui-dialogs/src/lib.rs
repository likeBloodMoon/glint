//! Glint's dialogs: toasts, shortcuts, about, settings, confirmations, rename, resize and batch conversion.

mod batch;
mod modal;
mod resize;
mod settings;
mod toasts;
mod windows;

pub use batch::{BatchDialog, BatchResult};
pub use modal::{confirm, confirm_delete, Choice, Confirm, ConfirmSpec, RenameDialog, RenameResult};
pub use resize::{ResizeDialog, ResizeResult, MAX_RESIZE_SIDE};
pub use settings::{settings_window, SettingsResponse};
pub use toasts::{ToastKind, Toasts};
pub use windows::{about_window, shortcuts_window};

use egui::{Align2, Context, Event, Key, Vec2, Window};

/// Removes presses of the unmodified `key` from this frame's input; true if one was a fresh (non-repeat) press.
fn take_key(ctx: &Context, key: Key) -> bool {
    ctx.input_mut(|i| {
        let mut fresh = false;
        i.events.retain(|e| match e {
            Event::Key { key: k, pressed: true, repeat, modifiers, .. } if *k == key && modifiers.is_none() => {
                fresh |= !repeat;
                false
            }
            _ => true,
        });
        fresh
    })
}

/// True when Escape should close a plain window: no modal or popup is waiting for it. Consumes the key.
fn take_window_escape(ctx: &Context) -> bool {
    let free = ctx.memory(|m| m.top_modal_layer().is_none() && !m.any_popup_open());
    free && take_key(ctx, Key::Escape)
}

fn centered(title: &str) -> Window<'_> {
    Window::new(title).anchor(Align2::CENTER_CENTER, Vec2::ZERO).resizable(false).collapsible(false)
}

#[cfg(test)]
mod testing {
    use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};

    pub fn key(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    pub fn release(key: Key) -> Event {
        Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }
    }

    pub fn frame<T>(ctx: &Context, time: f64, events: Vec<Event>, mut ui: impl FnMut(&Context) -> T) -> T {
        let mut out = None;
        sized_frame(ctx, egui::vec2(1000.0, 700.0), time, events, |ctx| out = Some(ui(ctx)));
        out.expect("ui ran")
    }

    pub fn sized_frame(
        ctx: &Context,
        size: Vec2,
        time: f64,
        events: Vec<Event>,
        ui: impl FnMut(&Context),
    ) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(time),
            events,
            ..Default::default()
        };
        ctx.run(input, ui)
    }

    /// Where the exact text `label` was painted, if it is visible.
    pub fn text_rect(out: &FullOutput, label: &str) -> Option<Rect> {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect()).filter(|r| s.clip_rect.contains(r.center()))
            }
            _ => None,
        })
    }

    /// Move, press and release at `pos`; feed them one per frame.
    pub fn click_events(pos: Pos2) -> [Event; 3] {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        [Event::PointerMoved(pos), button(true), button(false)]
    }
}
