use crate::{centered, take_window_escape};
use egui::{ComboBox, Context, Grid, RichText, ScrollArea, Slider, SliderClamping, Ui};
use glint_core::{Background, Settings, SortKey, ThemeMode, ZoomMode};

/// What the user did in the settings window this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingsResponse {
    pub changed: bool,
    pub register_clicked: bool,
    pub unregister_clicked: bool,
    pub clear_thumbs_clicked: bool,
    pub reset_clicked: bool,
}

/// Edits `settings` in place. "Reset to defaults" is applied here too, keeping what this window does not show:
/// recent files, copy and move folders, key bindings, window position, and the filmstrip and info panel state.
pub fn settings_window(ctx: &Context, open: &mut bool, settings: &mut Settings, registered: bool) -> SettingsResponse {
    let mut out = SettingsResponse::default();
    if !*open {
        return out;
    }
    let escape = take_window_escape(ctx);

    // With the heap-backed fields set aside, the before/after snapshot costs no allocation.
    let recent = std::mem::take(&mut settings.recent);
    let keybindings = std::mem::take(&mut settings.keybindings);
    let copy_dir = settings.copy_dir.take();
    let move_dir = settings.move_dir.take();
    let before = settings.clone();

    let height = (ctx.screen_rect().height() - 140.0).max(80.0);
    centered("Settings").open(open).show(ctx, |ui| {
        ui.set_width(460.0);
        ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            sections(ui, settings, registered, &mut out);
        });
        ui.separator();
        out.reset_clicked = ui.button("Reset to defaults").clicked();
    });

    if out.reset_clicked {
        reset(settings);
    }
    out.changed = *settings != before;
    settings.recent = recent;
    settings.keybindings = keybindings;
    settings.copy_dir = copy_dir;
    settings.move_dir = move_dir;
    if escape {
        *open = false;
    }
    out
}

fn reset(s: &mut Settings) {
    *s = Settings {
        window: s.window,
        show_filmstrip: s.show_filmstrip,
        show_info: s.show_info,
        recent: std::mem::take(&mut s.recent),
        copy_dir: s.copy_dir.take(),
        move_dir: s.move_dir.take(),
        keybindings: std::mem::take(&mut s.keybindings),
        ..Settings::default()
    };
}

fn sections(ui: &mut Ui, s: &mut Settings, registered: bool, out: &mut SettingsResponse) {
    section(ui, "Appearance", |ui| {
        row(ui, "Theme", |ui| {
            ui.radio_value(&mut s.theme, ThemeMode::Dark, "Dark");
            ui.radio_value(&mut s.theme, ThemeMode::Light, "Light");
            ui.radio_value(&mut s.theme, ThemeMode::System, "Follow Windows");
        });
        row(ui, "Background", |ui| {
            ui.radio_value(&mut s.background, Background::Theme, "Theme");
            ui.radio_value(&mut s.background, Background::Black, "Black");
            ui.radio_value(&mut s.background, Background::White, "White");
            ui.radio_value(&mut s.background, Background::Checker, "Checker");
        });
        row(ui, "Filmstrip thumbnails", |ui| {
            ui.add(Slider::new(&mut s.thumb_size, 48..=160).suffix(" px").clamping(SliderClamping::Edits));
        });
        row(ui, "Zoomed in", |ui| ui.checkbox(&mut s.pixel_grid, "Show pixel grid"));
        row(ui, "Animation", |ui| ui.checkbox(&mut s.smooth_zoom, "Smooth zoom"));
    });
    section(ui, "Browsing", |ui| {
        row(ui, "At the last image", |ui| ui.checkbox(&mut s.wrap_navigation, "Wrap around to the first"));
        row(ui, "Open images at", |ui| {
            let fit = matches!(s.default_zoom, ZoomMode::Fit | ZoomMode::Free);
            if ui.radio(fit, "Fit").clicked() {
                s.default_zoom = ZoomMode::Fit;
            }
            ui.radio_value(&mut s.default_zoom, ZoomMode::Fill, "Fill");
            ui.radio_value(&mut s.default_zoom, ZoomMode::Actual, "Actual size");
        });
        row(ui, "Next image", |ui| ui.checkbox(&mut s.zoom_lock, "Keep zoom and position between pictures"));
        row(ui, "Sort by", |ui| {
            ComboBox::from_id_salt("glint_sort").selected_text(sort_label(s.sort)).show_ui(ui, |ui| {
                for key in [SortKey::Name, SortKey::Modified, SortKey::Size, SortKey::Type] {
                    ui.selectable_value(&mut s.sort, key, sort_label(key));
                }
            });
            ui.checkbox(&mut s.sort_ascending, "Ascending");
        });
    });
    section(ui, "Slideshow", |ui| {
        row(ui, "Time per image", |ui| {
            ui.add(
                Slider::new(&mut s.slideshow_interval_s, 0.5..=60.0)
                    .logarithmic(true)
                    .step_by(0.5)
                    .suffix(" s")
                    .clamping(SliderClamping::Edits),
            );
        });
        row(ui, "Order", |ui| {
            ui.checkbox(&mut s.slideshow_shuffle, "Shuffle");
            ui.checkbox(&mut s.slideshow_loop, "Loop");
        });
    });
    section(ui, "Files", |ui| {
        row(ui, "Deleting", |ui| ui.checkbox(&mut s.confirm_delete, "Ask before deleting"));
        row(ui, "Saving", |ui| ui.checkbox(&mut s.confirm_overwrite, "Ask before Save replaces the original"));
        row(ui, "JPEG quality", |ui| {
            ui.add(Slider::new(&mut s.jpeg_quality, 1..=100).clamping(SliderClamping::Edits));
        });
        row(ui, "Window", |ui| ui.checkbox(&mut s.remember_window, "Remember window size"));
    });
    section(ui, "Performance", |ui| {
        row(ui, "Start-up", |ui| {
            ui.checkbox(&mut s.fast_first_frame, "Show the picture before the rest is ready")
                .on_hover_text("The picture you open appears in a plain window at once; the toolbar and the rest follow a moment later.")
        });
        row(ui, "Image cache", |ui| {
            ui.checkbox(&mut s.cache_auto, "Automatic");
            ui.add_enabled(
                !s.cache_auto,
                Slider::new(&mut s.cache_mb, 128..=8192)
                    .logarithmic(true)
                    .step_by(64.0)
                    .suffix(" MB")
                    .clamping(SliderClamping::Edits),
            );
        });
        row(ui, "", |ui| ui.weak("Automatic sizes the cache from this PC's memory"));
        row(ui, "Thumbnails", |ui| out.clear_thumbs_clicked = ui.button("Clear thumbnail cache").clicked());
    });
    section(ui, "Windows integration", |ui| {
        row(ui, "Open with menu", |ui| {
            if registered {
                out.unregister_clicked = ui.button("Remove").clicked();
            } else {
                out.register_clicked = ui.button("Add Glint to Open with").clicked();
            }
        });
    });
}

fn section(ui: &mut Ui, title: &str, rows: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong());
    Grid::new(title).num_columns(2).min_col_width(130.0).spacing([12.0, 6.0]).show(ui, rows);
    ui.add_space(4.0);
}

fn row<R>(ui: &mut Ui, label: &str, controls: impl FnOnce(&mut Ui) -> R) {
    ui.label(label);
    ui.horizontal(controls);
    ui.end_row();
}

fn sort_label(key: SortKey) -> &'static str {
    match key {
        SortKey::Name => "Name",
        SortKey::Modified => "Date modified",
        SortKey::Size => "Size",
        SortKey::Type => "Type",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{click_events, frame, key, sized_frame, text_rect};
    use egui::Key;

    #[test]
    fn showing_changes_nothing_even_for_out_of_range_values() {
        let ctx = Context::default();
        let mut s = Settings { cache_mb: 16384, thumb_size: 256, slideshow_interval_s: 3600.0, ..Default::default() };
        s.default_zoom = ZoomMode::Free;
        s.push_recent(std::path::Path::new("a.png"));
        s.keybindings.insert("next".into(), vec!["N".into()]);
        let before = s.clone();
        let mut open = true;
        for (n, registered) in [false, true, false].into_iter().enumerate() {
            let r = frame(&ctx, n as f64 * 0.1, vec![], |ctx| settings_window(ctx, &mut open, &mut s, registered));
            assert_eq!(r, SettingsResponse::default());
        }
        assert_eq!(s, before);
        frame(&ctx, 0.5, vec![key(Key::Escape)], |ctx| settings_window(ctx, &mut open, &mut s, true));
        assert!(!open);
    }

    #[test]
    fn keyboard_toggle_reports_a_change_once() {
        let ctx = Context::default();
        let mut s = Settings::default();
        let before = s.clone();
        let mut open = true;
        let mut show = |t: f64, events| frame(&ctx, t, events, |ctx| settings_window(ctx, &mut open, &mut s, true));
        show(0.0, vec![]);
        show(0.1, vec![]);
        let mut changes = 0;
        for n in 0..8 {
            let t = 1.0 + n as f64;
            show(t, vec![key(Key::Tab), crate::testing::release(Key::Tab)]);
            changes += show(t + 0.2, vec![key(Key::Space)]).changed as u32;
            changes += show(t + 0.4, vec![crate::testing::release(Key::Space)]).changed as u32;
            if changes > 0 {
                break;
            }
        }
        assert_eq!(changes, 1);
        assert_ne!(s, before);
    }

    /// Shows `s`, clicks at `offset` from the left edge of the text `label`; returns how many frames changed it.
    fn click(s: &mut Settings, label: &str, offset: f32) -> u32 {
        let ctx = Context::default();
        let mut open = true;
        let mut changes = 0;
        let mut show = |t, events| {
            sized_frame(&ctx, egui::vec2(1000.0, 1400.0), t, events, |ctx| {
                changes += settings_window(ctx, &mut open, s, true).changed as u32;
            })
        };
        // The window takes several frames to grow to its content.
        for n in 0..12 {
            show(n as f64 * 0.1, vec![]);
        }
        let rect = text_rect(&show(1.2, vec![]), label).expect(label);
        for (n, event) in click_events(rect.left_center() + egui::vec2(offset, 0.0)).into_iter().enumerate() {
            show(1.3 + n as f64 * 0.1, vec![event]);
        }
        changes
    }

    #[test]
    fn checkboxes_report_a_change() {
        for (label, expected) in [
            ("Ask before Save replaces the original", Settings { confirm_overwrite: false, ..Default::default() }),
            ("Keep zoom and position between pictures", Settings { zoom_lock: true, ..Default::default() }),
            ("Automatic", Settings { cache_auto: false, ..Default::default() }),
        ] {
            let mut s = Settings::default();
            assert_eq!(click(&mut s, label, 5.0), 1, "{label}");
            assert_eq!(s, expected, "{label}");
        }
    }

    #[test]
    fn cache_slider_is_disabled_under_automatic() {
        let mut s = Settings { cache_auto: true, ..Default::default() };
        assert_eq!(click(&mut s, "512 MB", -30.0), 0);
        assert_eq!(s.cache_mb, 512);
        s.cache_auto = false;
        assert!(click(&mut s, "512 MB", -30.0) > 0);
        assert_ne!(s.cache_mb, 512);
    }

    #[test]
    fn reset_button_keeps_remembered_folders() {
        let kept = Settings {
            copy_dir: Some("copies".into()),
            move_dir: Some("moved".into()),
            recent: vec!["a.png".into()],
            ..Default::default()
        };
        let mut s = Settings { zoom_lock: true, cache_auto: false, ..kept.clone() };
        assert_eq!(click(&mut s, "Reset to defaults", 5.0), 1);
        assert_eq!(s, kept);
        s.zoom_lock = true;
        reset(&mut s);
        assert_eq!(s, kept);
    }

    #[test]
    fn reset_keeps_what_the_window_does_not_show() {
        let mut s = Settings { jpeg_quality: 10, confirm_overwrite: false, show_info: true, ..Default::default() };
        s.push_recent(std::path::Path::new("a.png"));
        s.keybindings.insert("next".into(), vec!["N".into()]);
        reset(&mut s);
        assert_eq!(s.jpeg_quality, Settings::default().jpeg_quality);
        assert!(s.confirm_overwrite);
        assert!(s.show_info);
        assert_eq!((s.recent.len(), s.keybindings.len()), (1, 1));
    }
}
