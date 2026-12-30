//! Keyboard shortcuts: default bindings, user overrides, and matching against egui input.

use egui::{Event, Key};
use glint_core::Command;
use std::collections::BTreeMap;
use std::fmt;

/// A key plus the exact modifiers that must be held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Chord {
    /// Parse text like `Ctrl+Shift+S`, `F11`, `+` or `Ctrl++`, ignoring case.
    pub fn parse(text: &str) -> Option<Chord> {
        let text = text.trim();
        let (modifiers, key) = match text.strip_suffix('+') {
            Some("") => (None, "+"),
            Some(rest) => (Some(rest.strip_suffix('+')?), "+"),
            None => match text.rsplit_once('+') {
                Some((modifiers, key)) => (Some(modifiers), key),
                None => (None, text),
            },
        };
        let mut chord = Chord { ctrl: false, shift: false, alt: false, key: parse_key(key.trim())? };
        for name in modifiers.into_iter().flat_map(|m| m.split('+')) {
            match name.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" | "command" => chord.ctrl = true,
                "shift" => chord.shift = true,
                "alt" => chord.alt = true,
                _ => return None,
            }
        }
        Some(chord)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.name())
    }
}

fn parse_key(name: &str) -> Option<Key> {
    Key::from_name(name).or_else(|| Key::ALL.iter().copied().find(|k| k.name().eq_ignore_ascii_case(name))).or_else(
        || {
            Some(match name.to_ascii_lowercase().as_str() {
                "del" => Key::Delete,
                "ins" => Key::Insert,
                "esc" => Key::Escape,
                "return" => Key::Enter,
                "pgup" => Key::PageUp,
                "pgdn" | "pgdown" => Key::PageDown,
                "equal" => Key::Equals,
                "arrowleft" => Key::ArrowLeft,
                "arrowright" => Key::ArrowRight,
                "arrowup" => Key::ArrowUp,
                "arrowdown" => Key::ArrowDown,
                _ => return None,
            })
        },
    )
}

fn default_chords(command: &Command) -> &'static [&'static str] {
    use Command::*;
    match command {
        OpenFileDialog => &["Ctrl+O"],
        OpenFolder => &["Ctrl+Shift+O"],
        Reload => &["F5"],
        Save => &["Ctrl+S"],
        SaveAs => &["Ctrl+Shift+S"],
        Undo => &["Ctrl+Z"],
        Redo => &["Ctrl+Y", "Ctrl+Shift+Z"],
        ToggleCrop => &["C"],
        Next => &["Right", "Space", "PageDown"],
        Prev => &["Left", "Backspace", "PageUp"],
        First => &["Home"],
        Last => &["End"],
        ZoomIn => &["Plus", "Equals", "Ctrl+Plus"],
        ZoomOut => &["Minus", "Ctrl+Minus"],
        ZoomFit => &["0", "Ctrl+0"],
        ZoomFill => &["Shift+0"],
        ZoomActual => &["1", "Ctrl+1"],
        RotateCw => &["R"],
        RotateCcw => &["Shift+R"],
        FlipH => &["H"],
        FlipV => &["V"],
        ToggleFullscreen => &["F11", "F", "Enter"],
        ToggleFilmstrip => &["T"],
        ToggleInfo => &["I"],
        ToggleAdjust => &["A"],
        TogglePixelGrid => &["Shift+G"],
        ToggleGallery => &["G"],
        ToggleZoomLock => &["L"],
        Resize => &["Ctrl+R"],
        CopyTo => &["F8"],
        MoveTo => &["F7"],
        BatchConvert => &["Ctrl+Shift+E", "Ctrl+B"],
        Print => &["Ctrl+P"],
        SetAsDefault | CheckUpdates => &[],
        Reject => &["X"],
        ToggleCompare => &["K"],
        SetRating(0) => &["Alt+0"],
        SetRating(1) => &["Alt+1"],
        SetRating(2) => &["Alt+2"],
        SetRating(3) => &["Alt+3"],
        SetRating(4) => &["Alt+4"],
        SetRating(5) => &["Alt+5"],
        ToggleSlideshow => &["S"],
        ToggleAnimation => &["P"],
        NextFrame => &["Period"],
        PrevFrame => &["Comma"],
        Delete => &["Delete"],
        Rename => &["F2"],
        CopyImage => &["Ctrl+C"],
        CopyPath => &["Ctrl+Shift+C"],
        Paste => &["Ctrl+V"],
        ShowInExplorer => &["Ctrl+E"],
        OpenSettings => &["Ctrl+Comma"],
        ShowShortcuts => &["F1"],
        CommandPalette => &["Ctrl+K", "Ctrl+Shift+P"],
        Quit => &["Ctrl+Q", "Ctrl+W"],
        _ => &[],
    }
}

fn repeats(command: &Command) -> bool {
    use Command::*;
    matches!(command, Next | Prev | ZoomIn | ZoomOut | NextFrame | PrevFrame)
}

/// Which chords run which command. Each chord belongs to at most one command.
#[derive(Clone, Debug)]
pub struct Keymap {
    /// Every command of `Command::all()`, in that order.
    bindings: Vec<(Command, Vec<Chord>)>,
}

impl Default for Keymap {
    fn default() -> Self {
        let bindings = Command::all()
            .into_iter()
            .map(|command| {
                let chords = default_chords(&command).iter().filter_map(|text| Chord::parse(text)).collect();
                (command, chords)
            })
            .collect();
        Self { bindings }
    }
}

impl Keymap {
    /// Defaults with `overrides` (command id -> chords) applied, plus a warning for each problem found.
    ///
    /// An entry whose chords are all unparsable is ignored, so a typo does not unbind a command.
    pub fn with_overrides(overrides: &BTreeMap<String, Vec<String>>) -> (Keymap, Vec<String>) {
        let mut keymap = Self::default();
        let mut warnings = Vec::new();
        let mut taken: Vec<(Chord, &str)> = Vec::new();
        let mut overridden: Vec<&str> = Vec::new();

        for (id, texts) in overrides {
            let Some((_, chords)) = keymap.bindings.iter_mut().find(|(c, _)| c.id() == id) else {
                warnings.push(format!("Unknown command \"{id}\" in key bindings"));
                continue;
            };
            let mut parsed = Vec::with_capacity(texts.len());
            for text in texts {
                match Chord::parse(text) {
                    Some(chord) => parsed.push(chord),
                    None => warnings.push(format!("Cannot understand shortcut \"{text}\" for \"{id}\"")),
                }
            }
            if parsed.is_empty() && !texts.is_empty() {
                continue;
            }
            chords.clear();
            for chord in parsed {
                match taken.iter().find(|(c, _)| *c == chord) {
                    Some((_, owner)) if owner == id => {}
                    Some((_, owner)) => {
                        warnings.push(format!("{chord} is bound to both \"{owner}\" and \"{id}\"; keeping \"{owner}\""));
                    }
                    None => {
                        taken.push((chord, id));
                        chords.push(chord);
                    }
                }
            }
            overridden.push(id);
        }

        for (command, chords) in &mut keymap.bindings {
            if !overridden.contains(&command.id()) {
                chords.retain(|chord| !taken.iter().any(|(c, _)| c == chord));
            }
        }
        (keymap, warnings)
    }

    /// Chords bound to `command`, main one first.
    pub fn chords(&self, command: &Command) -> &[Chord] {
        self.bindings.iter().find(|(c, _)| c == command).map_or(&[], |(_, chords)| chords)
    }

    /// The command bound to exactly this chord.
    pub fn command(&self, chord: &Chord) -> Option<&Command> {
        self.bindings.iter().find(|(_, chords)| chords.contains(chord)).map(|(c, _)| c)
    }

    /// Text of the first chord, for tooltips and menus.
    pub fn shortcut_text(&self, command: &Command) -> Option<String> {
        self.chords(command).first().map(Chord::to_string)
    }

    /// Commands whose chord was pressed this frame, in order. Empty while a widget has keyboard focus.
    pub fn triggered(&self, ctx: &egui::Context) -> Vec<Command> {
        if ctx.wants_keyboard_input() {
            return Vec::new();
        }
        ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(|event| {
                    let (command, repeat) = match event {
                        Event::Key { key, physical_key, pressed: true, repeat, modifiers } => {
                            (self.pressed(chord(*modifiers, *key), *physical_key)?, *repeat)
                        }
                        // egui-winit sends these instead of the key press.
                        Event::Copy => (self.clipboard(input.modifiers, Key::C, Key::C)?, false),
                        Event::Cut => (self.clipboard(input.modifiers, Key::X, Key::Delete)?, false),
                        Event::Paste(_) => (self.clipboard(input.modifiers, Key::V, Key::Insert)?, false),
                        _ => return None,
                    };
                    (!repeat || repeats(command)).then(|| command.clone())
                })
                .collect()
        })
    }

    /// `(group, label, "Ctrl+O, O")` for every bound command, in `Command::all()` order.
    pub fn rows(&self) -> Vec<(String, String, String)> {
        self.bindings
            .iter()
            .filter(|(_, chords)| !chords.is_empty())
            .map(|(command, chords)| {
                let keys: Vec<String> = chords.iter().map(Chord::to_string).collect();
                (command.group().to_owned(), command.label().to_owned(), keys.join(", "))
            })
            .collect()
    }

    /// Exact match first. Shift can also turn a key into another symbol (US `Shift+=` is `+`, German `Shift+0`
    /// is `=`), so then try the digit under the finger, and last the symbol itself without Shift.
    fn pressed(&self, chord: Chord, physical: Option<Key>) -> Option<&Command> {
        self.command(&chord).or_else(|| {
            if !chord.shift || !is_symbol(chord.key) || physical == Some(chord.key) {
                return None;
            }
            physical
                .filter(|key| is_digit(*key))
                .and_then(|key| self.command(&Chord { key, ..chord }))
                .or_else(|| self.command(&Chord { shift: false, ..chord }))
        })
    }

    /// Clipboard events carry no key: with Shift alone held it was the old-style `Shift+Delete` / `Shift+Insert`.
    fn clipboard(&self, modifiers: egui::Modifiers, key: Key, shift_key: Key) -> Option<&Command> {
        let held = chord(modifiers, key);
        if held.shift && !held.ctrl {
            self.command(&Chord { key: shift_key, ..held })
        } else {
            self.command(&Chord { ctrl: true, ..held })
        }
    }
}

fn chord(modifiers: egui::Modifiers, key: Key) -> Chord {
    Chord { ctrl: modifiers.ctrl || modifiers.command, shift: modifiers.shift, alt: modifiers.alt, key }
}

fn is_digit(key: Key) -> bool {
    use Key::*;
    matches!(key, Num0 | Num1 | Num2 | Num3 | Num4 | Num5 | Num6 | Num7 | Num8 | Num9)
}

fn is_symbol(key: Key) -> bool {
    use Key::*;
    matches!(
        key,
        Colon
            | Comma
            | Minus
            | Period
            | Plus
            | Equals
            | Semicolon
            | Backslash
            | Slash
            | Pipe
            | Questionmark
            | Exclamationmark
            | OpenBracket
            | CloseBracket
            | OpenCurlyBracket
            | CloseCurlyBracket
            | Backtick
            | Quote
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Modifiers;

    const SHIFT: Modifiers = Modifiers::SHIFT;
    const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

    fn overrides(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries.iter().map(|(id, c)| (id.to_string(), c.iter().map(|s| s.to_string()).collect())).collect()
    }

    fn c(text: &str) -> Chord {
        Chord::parse(text).unwrap_or_else(|| panic!("{text}"))
    }

    fn key(key: Key, physical: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: Some(physical), pressed: true, repeat: false, modifiers }
    }

    fn frame(ctx: &egui::Context, modifiers: Modifiers, events: Vec<Event>) -> Vec<Command> {
        let mut out = Vec::new();
        let _ = ctx.run(egui::RawInput { modifiers, events, ..Default::default() }, |ctx| {
            out = Keymap::default().triggered(ctx);
        });
        out
    }

    fn press(k: Key, physical: Key, modifiers: Modifiers) -> Vec<Command> {
        frame(&egui::Context::default(), modifiers, vec![key(k, physical, modifiers)])
    }

    #[test]
    fn every_default_parses_round_trips_and_is_unique() {
        let map = Keymap::default();
        let mut seen = std::collections::HashSet::new();
        for command in Command::all() {
            assert_eq!(map.chords(&command).len(), default_chords(&command).len(), "{command:?}");
            for chord in map.chords(&command) {
                assert_eq!(Chord::parse(&chord.to_string()), Some(*chord));
                assert!(seen.insert(*chord), "{chord} bound twice");
                assert_ne!(chord.key, Key::Escape);
                assert_eq!(map.command(chord), Some(&command));
            }
        }
    }

    #[test]
    fn every_key_round_trips_with_all_modifiers() {
        for &key in Key::ALL {
            let chord = Chord { ctrl: true, shift: true, alt: true, key };
            assert_eq!(Chord::parse(&chord.to_string()), Some(chord));
            assert_eq!(Chord::parse(&chord.to_string().to_lowercase()), Some(chord));
        }
    }

    #[test]
    fn parse_forms() {
        assert_eq!(c("shift + CTRL + s").to_string(), "Ctrl+Shift+S");
        assert_eq!(c("+"), c("Plus"));
        assert_eq!(c("Ctrl++"), c("Ctrl+Plus"));
        assert_eq!(c("ctrl+-"), c("Ctrl+Minus"));
        assert_eq!(c("Ctrl+,"), c("Ctrl+Comma"));
        assert_eq!(c("del"), c("Delete"));
        for bad in ["", " ", "Ctrl", "Ctrl+", "++", "+S", "Foo+S", "Ctrl+Nope", "A+B", "Ctrl+é"] {
            assert_eq!(Chord::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn override_replaces_unbinds_and_steals() {
        let (map, warnings) =
            Keymap::with_overrides(&overrides(&[("next", &["N", "n", "S"]), ("prev", &[]), ("open_with", &["F"])]));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(map.chords(&Command::Next), [c("N"), c("S")]);
        assert_eq!(map.command(&c("Right")), None);
        assert!(map.chords(&Command::Prev).is_empty());
        assert!(map.chords(&Command::ToggleSlideshow).is_empty());
        assert_eq!(map.chords(&Command::ToggleFullscreen), [c("F11"), c("Enter")]);
        assert_eq!(map.shortcut_text(&Command::OpenWith).as_deref(), Some("F"));
        assert_eq!(map.shortcut_text(&Command::Prev), None);
    }

    #[test]
    fn swapping_two_defaults_works() {
        let (map, warnings) = Keymap::with_overrides(&overrides(&[("flip_h", &["V"]), ("flip_v", &["H"])]));
        assert!(warnings.is_empty());
        assert_eq!(map.command(&c("V")), Some(&Command::FlipH));
        assert_eq!(map.command(&c("H")), Some(&Command::FlipV));
    }

    #[test]
    fn warnings_for_bad_entries() {
        let (map, warnings) = Keymap::with_overrides(&overrides(&[
            ("bogus", &["B"]),
            ("first", &["X"]),
            ("last", &["X", "Y"]),
            ("info", &["Ctrl+Whatever"]),
            ("reload", &["???", "F6"]),
        ]));
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert_eq!(map.command(&c("X")), Some(&Command::First));
        assert_eq!(map.chords(&Command::Last), [c("Y")]);
        assert_eq!(map.chords(&Command::ToggleInfo), [c("I")]);
        assert_eq!(map.chords(&Command::Reload), [c("F6")]);
    }

    #[test]
    fn rows_list_bound_commands() {
        let rows = Keymap::default().rows();
        assert_eq!(rows[0], ("File".into(), "Open…".into(), "Ctrl+O".into()));
        assert!(rows.iter().any(|r| r.1 == "Next image" && r.2 == "Right, Space, PageDown"));
        assert!(rows.iter().all(|r| !r.2.is_empty() && r.1 != "About Glint"));
    }

    #[test]
    fn triggered_matches_exact_modifiers() {
        assert_eq!(press(Key::R, Key::R, Modifiers::NONE), [Command::RotateCw]);
        assert_eq!(press(Key::R, Key::R, SHIFT), [Command::RotateCcw]);
        assert_eq!(press(Key::O, Key::O, CTRL), [Command::OpenFileDialog]);
        assert_eq!(press(Key::O, Key::O, Modifiers::COMMAND), [Command::OpenFileDialog]);
        assert!(press(Key::O, Key::O, Modifiers::NONE).is_empty());
        assert!(press(Key::R, Key::R, Modifiers::ALT).is_empty());
        assert!(press(Key::ArrowRight, Key::ArrowRight, SHIFT).is_empty());
    }

    #[test]
    fn shifted_symbols_work_across_layouts() {
        assert_eq!(press(Key::Plus, Key::Equals, SHIFT), [Command::ZoomIn]);
        assert_eq!(press(Key::Plus, Key::Equals, CTRL | SHIFT), [Command::ZoomIn]);
        assert_eq!(press(Key::Equals, Key::Num0, SHIFT), [Command::ZoomFill]);
        assert_eq!(press(Key::Num0, Key::Num0, SHIFT), [Command::ZoomFill]);
        assert!(press(Key::Period, Key::Period, SHIFT).is_empty());
    }

    #[test]
    fn only_some_commands_repeat() {
        let ctx = egui::Context::default();
        let events = || vec![key(Key::ArrowRight, Key::ArrowRight, Modifiers::NONE), key(Key::R, Key::R, Modifiers::NONE)];
        assert_eq!(frame(&ctx, Modifiers::NONE, events()), [Command::Next, Command::RotateCw]);
        assert_eq!(frame(&ctx, Modifiers::NONE, events()), [Command::Next]);
    }

    #[test]
    fn releases_are_ignored() {
        let release =
            Event::Key { key: Key::R, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE };
        assert!(frame(&egui::Context::default(), Modifiers::NONE, vec![release]).is_empty());
    }

    #[test]
    fn clipboard_events_map_to_their_chords() {
        let ctx = egui::Context::default();
        assert_eq!(frame(&ctx, CTRL, vec![Event::Copy]), [Command::CopyImage]);
        assert_eq!(frame(&ctx, CTRL | SHIFT, vec![Event::Copy]), [Command::CopyPath]);
        assert_eq!(frame(&ctx, CTRL, vec![Event::Paste("x".into())]), [Command::Paste]);
        assert!(frame(&ctx, SHIFT, vec![Event::Cut]).is_empty());
    }

    #[test]
    fn suppressed_while_text_field_has_focus() {
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut out = vec![Command::Quit];
        for events in [vec![], vec![key(Key::R, Key::R, Modifiers::NONE)]] {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| ui.text_edit_singleline(&mut text).request_focus());
                out = Keymap::default().triggered(ctx);
            });
        }
        assert!(out.is_empty());
    }
}
