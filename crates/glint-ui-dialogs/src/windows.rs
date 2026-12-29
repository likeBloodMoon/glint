use crate::{centered, take_window_escape};
use egui::{Context, Frame, Grid, Id, Margin, RichText, ScrollArea, TextEdit, Ui};

/// Keyboard shortcut list; `rows` are (group, label, chords) with chords like "Ctrl+O, O".
pub fn shortcuts_window(ctx: &Context, open: &mut bool, rows: &[(String, String, String)]) {
    if !*open {
        return;
    }
    let escape = take_window_escape(ctx);
    let filter_id = Id::new("glint_shortcuts_filter");
    let mut filter = ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<String>(filter_id)));
    let height = (ctx.screen_rect().height() - 160.0).clamp(80.0, 480.0);

    centered("Keyboard shortcuts").open(open).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.add(TextEdit::singleline(&mut filter).hint_text("Filter").desired_width(f32::INFINITY));
        ui.add_space(4.0);
        ScrollArea::vertical().max_height(height).auto_shrink(false).show(ui, |ui| shortcut_rows(ui, rows, &filter));
    });

    if escape {
        *open = false;
    }
    if *open {
        ctx.data_mut(|d| d.insert_temp(filter_id, filter));
    }
}

fn shortcut_rows(ui: &mut Ui, rows: &[(String, String, String)], filter: &str) {
    let needle = filter.trim().to_lowercase();
    let shown: Vec<_> = rows.iter().filter(|r| matches(r, &needle)).collect();
    if shown.is_empty() {
        ui.weak("No matching shortcuts");
        return;
    }
    let mut groups: Vec<&str> = Vec::new();
    for (group, ..) in shown.iter().copied() {
        if !groups.contains(&group.as_str()) {
            groups.push(group);
        }
    }
    for group in groups {
        ui.add_space(6.0);
        ui.label(RichText::new(group).small().strong());
        Grid::new(("glint_shortcuts", group)).num_columns(2).min_col_width(200.0).spacing([12.0, 6.0]).show(ui, |ui| {
            for (_, label, chords) in shown.iter().copied().filter(|r| r.0 == group) {
                ui.label(label);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    for (i, chord) in chords.split(", ").filter(|c| !c.is_empty()).enumerate() {
                        if i > 0 {
                            ui.weak("or");
                        }
                        chord_keys(chord).for_each(|key| keycap(ui, key));
                    }
                });
                ui.end_row();
            }
        });
    }
}

fn matches((group, label, chords): &(String, String, String), needle: &str) -> bool {
    needle.is_empty() || [group, label, chords].iter().any(|s| s.to_lowercase().contains(needle))
}

/// "Ctrl+Shift+S" -> Ctrl, Shift, S. A trailing plus is the plus key itself.
fn chord_keys(chord: &str) -> impl Iterator<Item = &str> {
    let (modifiers, key) = match chord.strip_suffix('+') {
        Some(rest) => (rest.strip_suffix('+').unwrap_or(rest), "+"),
        None => chord.rsplit_once('+').unwrap_or(("", chord)),
    };
    modifiers.split('+').filter(|m| !m.is_empty()).chain(std::iter::once(key))
}

fn keycap(ui: &mut Ui, key: &str) {
    let visuals = ui.visuals();
    Frame::new()
        .fill(visuals.faint_bg_color)
        .stroke(visuals.widgets.noninteractive.bg_stroke)
        .corner_radius(4)
        .inner_margin(Margin::symmetric(6, 1))
        .show(ui, |ui| ui.label(RichText::new(key).small()));
}

/// Name, version and licence. There are no links yet, so this always returns `None`.
pub fn about_window(ctx: &Context, open: &mut bool, version: &str) -> Option<String> {
    if !*open {
        return None;
    }
    let escape = take_window_escape(ctx);
    centered("About Glint").open(open).show(ctx, |ui| {
        ui.set_width(300.0);
        ui.vertical_centered(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(glint_core::APP_NAME).size(28.0).strong());
            ui.weak(format!("Version {version}"));
            ui.add_space(8.0);
            ui.label("A fast native photo viewer for Windows.");
            ui.add_space(8.0);
            ui.weak("Released under the MIT licence.");
            ui.add_space(8.0);
        });
    });
    if escape {
        *open = false;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{frame, key};
    use egui::Key;

    fn row(g: &str, l: &str, c: &str) -> (String, String, String) {
        (g.into(), l.into(), c.into())
    }

    #[test]
    fn splits_chords_into_keys() {
        let keys = |c| chord_keys(c).collect::<Vec<_>>();
        assert_eq!(keys("Ctrl+Shift+S"), ["Ctrl", "Shift", "S"]);
        assert_eq!(keys("F11"), ["F11"]);
        assert_eq!(keys("+"), ["+"]);
        assert_eq!(keys("Ctrl++"), ["Ctrl", "+"]);
    }

    #[test]
    fn filter_checks_every_column() {
        let r = row("File", "Open…", "Ctrl+O");
        for needle in ["", "file", "open", "ctrl+o"] {
            assert!(matches(&r, needle), "{needle}");
        }
        assert!(!matches(&r, "zoom"));
    }

    #[test]
    fn windows_open_and_escape_closes_one_at_a_time() {
        let ctx = Context::default();
        let rows = [row("File", "Open…", "Ctrl+O, O"), row("View", "Zoom in", "+, Ctrl++"), row("File", "Quit", "")];
        let (mut shortcuts, mut about) = (true, true);
        let mut ui = |ctx: &Context| {
            shortcuts_window(ctx, &mut shortcuts, &rows);
            assert_eq!(about_window(ctx, &mut about, "0.1.0"), None);
            (shortcuts, about)
        };
        assert_eq!(frame(&ctx, 0.0, vec![], &mut ui), (true, true));
        assert_eq!(frame(&ctx, 0.1, vec![], &mut ui), (true, true));
        assert_eq!(frame(&ctx, 0.2, vec![key(Key::Escape)], &mut ui), (false, true));
        assert_eq!(frame(&ctx, 0.3, vec![crate::testing::release(Key::Escape)], &mut ui), (false, true));
        assert_eq!(frame(&ctx, 0.4, vec![key(Key::Escape)], &mut ui), (false, false));
    }
}
