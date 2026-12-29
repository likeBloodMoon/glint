//! The image information side panel.

mod format;
mod histogram;

pub use format::{aspect_ratio, format_megapixels, format_size, format_time};
pub use histogram::paint_histogram;

use egui::{pos2, vec2, Align, Color32, Label, Layout, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui};
use glint_core::Command;
use std::path::Path;
use std::time::SystemTime;

const LABEL_WIDTH: f32 = 84.0;
const HISTOGRAM_HEIGHT: f32 = 96.0;
const SWATCH_SIZE: f32 = 44.0;
const CLOSE_ID: &str = "glint_info_close";
const FOLDER_ID: &str = "glint_info_folder";

/// Everything the panel can display. `None` and empty fields are left out.
pub struct InfoData<'a> {
    pub file_name: &'a str,
    pub path: &'a Path,
    pub file_size: u64,
    pub modified: Option<SystemTime>,
    pub dimensions: Option<(u32, u32)>,
    pub format_name: &'a str,
    pub decode_ms: Option<f32>,
    /// EXIF summary rows (label, value).
    pub rows: &'a [(String, String)],
    /// Latitude and longitude in degrees.
    pub gps: Option<(f64, f64)>,
    /// Red, green, blue and luma bins.
    pub histogram: Option<&'a [[u32; 256]; 4]>,
    /// Pixel under the cursor and its RGBA.
    pub hovered_pixel: Option<((u32, u32), [u8; 4])>,
}

/// Draws the panel into `ui` and returns the commands the user triggered.
pub fn show(ui: &mut Ui, data: &InfoData<'_>) -> Vec<Command> {
    let mut commands = Vec::new();
    ScrollArea::vertical().id_salt("glint_info_scroll").auto_shrink([false, true]).show(ui, |ui| {
        header(ui, &mut commands);
        if !data.file_name.is_empty() {
            ui.add(Label::new(RichText::new(data.file_name).strong()).wrap());
        }
        ui.add_space(6.0);
        file_rows(ui, data, &mut commands);
        detail_rows(ui, data);

        if let Some(hist) = data.histogram {
            section(ui, "Histogram");
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HISTOGRAM_HEIGHT), Sense::hover());
            if ui.is_rect_visible(rect) {
                paint_histogram(ui.painter(), rect, hist, ui.visuals().dark_mode);
            }
        }
        // The space stays reserved while an image is shown, so the buttons do not jump as the cursor moves.
        if data.dimensions.is_some() || data.hovered_pixel.is_some() {
            ui.add_space(8.0);
            pixel_readout(ui, data.hovered_pixel);
        }
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            let has_path = !data.path.as_os_str().is_empty();
            for command in [Command::CopyPath, Command::ShowInExplorer] {
                if ui.add_enabled(has_path, egui::Button::new(command.label())).clicked() {
                    commands.push(command);
                }
            }
        });
    });
    commands
}

fn header(ui: &mut Ui, commands: &mut Vec<Command>) {
    ui.horizontal(|ui| {
        ui.heading("Info");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            let response = ui.interact(rect, egui::Id::new(CLOSE_ID), Sense::click()).on_hover_text("Close");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Close"));
            let visuals = ui.style().interact(&response);
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 4.0, visuals.weak_bg_fill);
            }
            let cross = rect.shrink(6.5);
            let stroke = Stroke::new(1.5_f32, visuals.fg_stroke.color);
            ui.painter().line_segment([cross.left_top(), cross.right_bottom()], stroke);
            ui.painter().line_segment([cross.right_top(), cross.left_bottom()], stroke);
            if response.clicked() {
                commands.push(Command::ToggleInfo);
            }
        });
    });
    ui.separator();
}

fn file_rows(ui: &mut Ui, data: &InfoData<'_>, commands: &mut Vec<Command>) {
    if let Some(folder) = data.path.parent().filter(|p| !p.as_os_str().is_empty()) {
        row(ui, "Folder", |ui| {
            let folder = folder.to_string_lossy();
            let label = ui.add(Label::new(folder.as_ref()).truncate().selectable(false));
            let response = ui
                .interact(label.rect, egui::Id::new(FOLDER_ID), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_ui(|ui| {
                    ui.label(folder.as_ref());
                    ui.weak("Click to copy the file path");
                });
            if response.clicked() {
                commands.push(Command::CopyPath);
            }
        });
    }
    text_row(ui, "Size", &format_size(data.file_size));
    if let Some((w, h)) = data.dimensions {
        text_row(ui, "Dimensions", &dimensions_text(w, h));
    }
    if !data.format_name.is_empty() {
        text_row(ui, "Format", data.format_name);
    }
    if let Some(modified) = data.modified {
        text_row(ui, "Modified", &format!("{} UTC", format_time(modified)));
    }
    if let Some(ms) = data.decode_ms.filter(|ms| ms.is_finite()) {
        ui.weak(opened_text(ms));
    }
}

fn detail_rows(ui: &mut Ui, data: &InfoData<'_>) {
    let gps = data.gps.filter(|(lat, lon)| lat.is_finite() && lon.is_finite());
    if data.rows.is_empty() && gps.is_none() {
        return;
    }
    section(ui, "Details");
    for (label, value) in data.rows {
        text_row(ui, label, value);
    }
    if let Some(gps) = gps {
        text_row(ui, "Location", &format::format_gps(gps));
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    ui.separator();
    ui.strong(title);
    ui.add_space(2.0);
}

fn text_row(ui: &mut Ui, label: &str, value: &str) {
    row(ui, label, |ui| {
        ui.add(Label::new(value).wrap());
    });
}

fn row(ui: &mut Ui, label: &str, value: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        let height = ui.text_style_height(&egui::TextStyle::Body);
        ui.allocate_ui_with_layout(vec2(LABEL_WIDTH, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(LABEL_WIDTH);
            ui.add(Label::new(RichText::new(label).weak()).truncate().selectable(false));
        });
        ui.vertical(value);
    });
}

fn pixel_readout(ui: &mut Ui, hovered: Option<((u32, u32), [u8; 4])>) {
    let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
    let height = SWATCH_SIZE.max(line_height * 3.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let Some(((x, y), rgba)) = hovered else { return };
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect.expand(1.0).intersect(ui.clip_rect()));
    let swatch = Rect::from_min_size(rect.min, vec2(SWATCH_SIZE, SWATCH_SIZE));
    let [r, g, b, a] = rgba;
    if a < 255 {
        painter.rect_filled(swatch, 0.0, Color32::from_gray(200));
        let half = swatch.size() * 0.5;
        for min in [swatch.min, swatch.center()] {
            painter.rect_filled(Rect::from_min_size(min, half), 0.0, Color32::from_gray(130));
        }
    }
    painter.rect_filled(swatch, 0.0, Color32::from_rgba_unmultiplied(r, g, b, a));
    painter.rect_stroke(swatch, 0.0, ui.visuals().widgets.noninteractive.bg_stroke, StrokeKind::Inside);

    let font = egui::TextStyle::Monospace.resolve(ui.style());
    for (i, line) in pixel_lines(x, y, rgba).into_iter().enumerate() {
        let pos = pos2(swatch.right() + 10.0, rect.top() + i as f32 * line_height);
        painter.text(pos, egui::Align2::LEFT_TOP, line, font.clone(), ui.visuals().text_color());
    }
}

fn pixel_lines(x: u32, y: u32, [r, g, b, a]: [u8; 4]) -> [String; 3] {
    let alpha = if a < 255 { format!("  alpha {a}") } else { String::new() };
    [format!("{x}, {y}"), format!("#{r:02X}{g:02X}{b:02X}{alpha}"), format!("rgb({r}, {g}, {b})")]
}

fn dimensions_text(w: u32, h: u32) -> String {
    let mut text = format!("{w} x {h}");
    for part in [format_megapixels(w, h), aspect_ratio(w, h)] {
        if !part.is_empty() {
            text.push_str("  ");
            text.push_str(&part);
        }
    }
    text
}

fn opened_text(ms: f32) -> String {
    if ms < 1.0 {
        "Opened in under 1 ms".to_owned()
    } else {
        format!("Opened in {ms:.0} ms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};
    use std::time::{Duration, UNIX_EPOCH};

    fn empty() -> InfoData<'static> {
        InfoData {
            file_name: "",
            path: Path::new(""),
            file_size: 0,
            modified: None,
            dimensions: None,
            format_name: "",
            decode_ms: None,
            rows: &[],
            gps: None,
            histogram: None,
            hovered_pixel: None,
        }
    }

    fn frame(ctx: &Context, data: &InfoData<'_>, size: egui::Vec2, events: Vec<Event>) -> Vec<Command> {
        let mut commands = Vec::new();
        let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, size));
        let output = ctx.run(RawInput { screen_rect, events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| commands = show(ui, data));
        });
        ctx.tessellate(output.shapes, output.pixels_per_point);
        commands
    }

    fn click(ctx: &Context, data: &InfoData<'_>, id: &str) -> Vec<Command> {
        let size = vec2(280.0, 700.0);
        frame(ctx, data, size, vec![]);
        let pos = ctx.read_response(egui::Id::new(id)).expect("widget was shown").rect.center();
        let button =
            |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut commands = frame(ctx, data, size, vec![Event::PointerMoved(pos)]);
        commands.extend(frame(ctx, data, size, vec![button(true)]));
        commands.extend(frame(ctx, data, size, vec![button(false)]));
        commands
    }

    #[test]
    fn smoke_full() {
        let mut hist = [[0u32; 256]; 4];
        for (c, bins) in hist.iter_mut().enumerate() {
            for (i, bin) in bins.iter_mut().enumerate() {
                *bin = (i * (c + 1)) as u32;
            }
        }
        let rows = [
            ("Camera".to_owned(), "Some Camera Mk II".to_owned()),
            ("A very long label that cannot fit".to_owned(), "x".repeat(400)),
            (String::new(), String::new()),
        ];
        let name = "long_name_without_spaces".repeat(10);
        let mut data = InfoData {
            file_name: &name,
            path: Path::new("/photos/2026/a rather deep folder/that keeps going/img.jpg"),
            file_size: 3_565_158,
            modified: Some(UNIX_EPOCH + Duration::from_secs(1_773_669_720)),
            dimensions: Some((6000, 4000)),
            format_name: "JPEG",
            decode_ms: Some(12.3),
            rows: &rows,
            gps: Some((47.61, 13.78)),
            histogram: Some(&hist),
            hovered_pixel: Some(((10, 20), [255, 128, 0, 90])),
        };
        for visuals in [egui::Visuals::dark(), egui::Visuals::light()] {
            let ctx = Context::default();
            ctx.set_visuals(visuals);
            for size in [vec2(280.0, 900.0), vec2(280.0, 120.0), vec2(40.0, 40.0)] {
                for _ in 0..2 {
                    assert!(frame(&ctx, &data, size, vec![]).is_empty());
                }
            }
        }
        data.gps = Some((f64::NAN, f64::INFINITY));
        data.decode_ms = Some(f32::NAN);
        frame(&Context::default(), &data, vec2(280.0, 900.0), vec![]);
    }

    #[test]
    fn smoke_empty() {
        let ctx = Context::default();
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::SidePanel::right("info").show(ctx, |ui| assert!(show(ui, &empty()).is_empty()));
        });
    }

    #[test]
    fn close_button_toggles_the_panel() {
        assert_eq!(click(&Context::default(), &empty(), CLOSE_ID), [Command::ToggleInfo]);
    }

    #[test]
    fn clicking_the_folder_copies_the_path() {
        let data = InfoData { path: Path::new("/photos/img.jpg"), ..empty() };
        assert_eq!(click(&Context::default(), &data, FOLDER_ID), [Command::CopyPath]);
    }

    #[test]
    fn texts() {
        assert_eq!(dimensions_text(6000, 4000), "6000 x 4000  24.0 MP  3:2");
        assert_eq!(dimensions_text(1, 1), "1 x 1  1:1");
        assert_eq!(dimensions_text(0, 0), "0 x 0");
        assert_eq!(opened_text(12.3), "Opened in 12 ms");
        assert_eq!(opened_text(0.2), "Opened in under 1 ms");
        assert_eq!(pixel_lines(3, 4, [255, 128, 0, 255]), ["3, 4", "#FF8000", "rgb(255, 128, 0)"]);
        assert_eq!(pixel_lines(3, 4, [0, 0, 0, 7])[1], "#000000  alpha 7");
    }
}
