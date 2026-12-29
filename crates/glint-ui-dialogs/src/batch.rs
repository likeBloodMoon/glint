use crate::modal::{buttons, show_modal_up_to};
use crate::resize::select_all;
use crate::take_key;
use egui::{
    vec2, Align, Button, Context, Id, Key, Label, Layout, RichText, ScrollArea, Slider, SliderClamping, TextEdit,
    TextStyle, Ui,
};
use glint_batch::{Conflict, Destination, Format, Job, Size};
use std::path::PathBuf;

const MAX_WIDTH: f32 = 460.0;
const LABEL_WIDTH: f32 = 88.0;
/// Height of everything around the scrolling part: margins, title, preview, message and buttons.
const CHROME_HEIGHT: f32 = 190.0;
const LONG_SIDE_PRESETS: [u32; 4] = [1280, 1920, 2560, 3840];
const FIELDS: [&str; 4] = [LONG_SIDE, PERCENT, NAME, SUBFOLDER];
const LONG_SIDE: &str = "long_side";
const PERCENT: &str = "percent";
const NAME: &str = "name";
const SUBFOLDER: &str = "subfolder";

/// Outcome of [`BatchDialog::show`].
#[derive(Clone, Debug, PartialEq)]
pub enum BatchResult {
    Pending,
    /// Let the user pick a folder and pass it to [`BatchDialog::set_folder`]; the dialog stays open.
    PickFolder,
    Start(Job),
    Cancelled,
}

/// Modal prompt for converting, resizing and renaming many pictures; keep it alive until `show` returns `Start`
/// or `Cancelled`.
pub struct BatchDialog {
    sources: Vec<PathBuf>,
    job: Job,
    /// What the fields hold, also while another choice is active.
    long_side: String,
    percent: String,
    subfolder: String,
    /// The job that `preview` and `error` describe.
    checked: Option<Job>,
    preview: String,
    error: Option<String>,
    opened: bool,
}

impl BatchDialog {
    /// Prompt for `sources`, starting from the job used `last` time. A `Size::Within` in it, which the dialog has
    /// no fields for, becomes the matching long side.
    pub fn new(sources: Vec<PathBuf>, last: Option<Job>) -> Self {
        let mut job = last.unwrap_or_default();
        if let Size::Within(w, h) = job.size {
            job.size = Size::LongSide(w.max(h));
        }
        let or_default = |v: Option<u32>, default: u32| v.unwrap_or(default).to_string();
        let subfolder = match &job.destination {
            Destination::Subfolder(name) => name.clone(),
            _ => "Converted".to_owned(),
        };
        Self {
            sources,
            long_side: or_default(if let Size::LongSide(v) = job.size { Some(v) } else { None }, 1920),
            percent: or_default(if let Size::Percent(v) = job.size { Some(v) } else { None }, 50),
            subfolder,
            job,
            checked: None,
            preview: String::new(),
            error: None,
            opened: false,
        }
    }

    /// The job as it is set up right now, valid or not.
    pub fn job(&self) -> &Job {
        &self.job
    }

    /// Makes `folder` the destination.
    pub fn set_folder(&mut self, folder: PathBuf) {
        self.job.destination = Destination::Folder(folder);
    }

    /// Draws the prompt. Enter = Convert (ignored while the job is invalid), Escape = Cancel; the key press that
    /// opened the dialog does not count.
    pub fn show(&mut self, ctx: &Context) -> BatchResult {
        let opening = !std::mem::replace(&mut self.opened, true);
        if opening {
            ctx.memory_mut(|m| m.stop_text_input());
        }
        let escape = take_key(ctx, Key::Escape) && !opening;
        // Taken before a text field sees it, so an ignored Enter does not cost the field its focus.
        let in_field = ctx.memory(|m| m.focused().is_none_or(|f| FIELDS.iter().any(|name| f == field_id(name))));
        let enter = in_field && take_key(ctx, Key::Enter) && !opening;

        let title = match self.sources.len() {
            1 => "Convert 1 picture".to_owned(),
            n => format!("Convert {n} pictures"),
        };
        let (pick, ok, cancel) = show_modal_up_to(ctx, Id::new("glint_batch"), &title, MAX_WIDTH, |ui| {
            let height = (ui.ctx().screen_rect().height() - CHROME_HEIGHT).max(48.0);
            let pick = ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| self.settings(ui))
                .inner;
            self.check();
            ui.add_space(8.0);
            ui.add(Label::new(RichText::new(&self.preview).weak()).truncate());
            let error = RichText::new(self.error.as_deref().unwrap_or_default()).small();
            ui.add(Label::new(error.color(ui.visuals().warn_fg_color)).truncate());
            let selection = ui.visuals().selection;
            let convert =
                Button::new(RichText::new("Convert").color(selection.stroke.color)).fill(selection.bg_fill);
            let (ok, cancel) = buttons(ui, convert, self.error.is_none());
            (pick, ok, cancel)
        })
        .inner;

        if escape || cancel {
            return BatchResult::Cancelled;
        }
        if pick {
            return BatchResult::PickFolder;
        }
        if ok || enter {
            // Folders may have come or gone since the last change.
            self.checked = None;
            self.check();
            if self.error.is_none() {
                return BatchResult::Start(self.job.clone());
            }
        }
        BatchResult::Pending
    }

    /// Brings preview and message up to date; looks at the disk, so only after a change.
    fn check(&mut self) {
        if self.checked.as_ref() != Some(&self.job) {
            self.preview = glint_batch::preview(&self.sources, &self.job);
            self.error = glint_batch::validate(&self.sources, &self.job).err();
            self.checked = Some(self.job.clone());
        }
    }

    /// Everything the user can set; true when a folder is to be picked.
    fn settings(&mut self, ui: &mut Ui) -> bool {
        ui.spacing_mut().item_spacing.y = 6.0;
        row(ui, "Format", |ui| {
            segments(ui, &mut self.job.format, &Format::ALL.map(|f| (f, f.label())));
        });
        if glint_batch::writes_jpeg(&self.sources, &self.job) {
            row(ui, "JPEG quality", |ui| {
                ui.add(Slider::new(&mut self.job.jpeg_quality, 1..=100).clamping(SliderClamping::Edits));
            });
        }
        row(ui, "Size", |ui| self.size(ui));
        row(ui, "Name", |ui| {
            text_field(ui, NAME, &mut self.job.name, f32::INFINITY);
            ui.add(Label::new(RichText::new("{name} original, {n} or {n:3} counter, {w} {h} size").small().weak()).wrap());
        });
        let pick = row(ui, "Save in", |ui| self.destination(ui));
        row(ui, "If a file exists", |ui| {
            let choices =
                [(Conflict::Number, "Number"), (Conflict::Overwrite, "Overwrite"), (Conflict::Skip, "Skip")];
            segments(ui, &mut self.job.conflict, &choices);
        });
        ui.checkbox(&mut self.job.keep_metadata, "Keep EXIF and other metadata");
        pick
    }

    fn size(&mut self, ui: &mut Ui) {
        let mut kind = match self.job.size {
            Size::Keep => 0,
            Size::LongSide(_) | Size::Within(..) => 1,
            Size::Percent(_) => 2,
        };
        if segments(ui, &mut kind, &[(0, "Keep"), (1, "Long side"), (2, "Percent")]) {
            let field = [None, Some((LONG_SIDE, &self.long_side)), Some((PERCENT, &self.percent))][kind];
            if let Some((name, text)) = field {
                ui.memory_mut(|m| m.request_focus(field_id(name)));
                select_all(ui.ctx(), field_id(name), text);
            }
        }
        match kind {
            0 => self.job.size = Size::Keep,
            1 => {
                ui.horizontal_wrapped(|ui| {
                    number_field(ui, LONG_SIDE, &mut self.long_side, "px");
                    for preset in LONG_SIDE_PRESETS {
                        if ui.small_button(preset.to_string()).clicked() {
                            self.long_side = preset.to_string();
                        }
                    }
                });
                self.job.size = Size::LongSide(self.long_side.parse().unwrap_or(0));
            }
            _ => {
                ui.horizontal(|ui| number_field(ui, PERCENT, &mut self.percent, "%"));
                self.job.size = Size::Percent(self.percent.parse().unwrap_or(0));
            }
        }
    }

    fn destination(&mut self, ui: &mut Ui) -> bool {
        ui.horizontal(|ui| {
            let active = matches!(self.job.destination, Destination::Subfolder(_));
            let chosen = ui.radio(active, "Subfolder").clicked();
            let edited = text_field(ui, SUBFOLDER, &mut self.subfolder, f32::INFINITY);
            if chosen || edited {
                self.job.destination = Destination::Subfolder(self.subfolder.clone());
            }
        });
        ui.radio_value(&mut self.job.destination, Destination::SameFolder, "Same folder");
        ui.horizontal(|ui| {
            let folder = match &self.job.destination {
                Destination::Folder(folder) => Some(folder.to_string_lossy()),
                _ => None,
            };
            let pick = ui.radio(folder.is_some(), "Choose…").clicked();
            if let Some(folder) = folder {
                let shown = elide_middle(ui, &folder, ui.available_width());
                ui.label(shown).on_hover_text(folder);
            }
            pick
        })
        .inner
    }
}

fn field_id(name: &str) -> Id {
    Id::new(("glint_batch_field", name))
}

/// A label with controls to its right, which may take several lines.
fn row<R>(ui: &mut Ui, label: &str, controls: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        let size = vec2(LABEL_WIDTH, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(size);
            ui.label(label);
        });
        ui.vertical(controls).inner
    })
    .inner
}

/// A row of buttons of which one is pressed in; true when another one was chosen.
fn segments<T: Copy + PartialEq>(ui: &mut Ui, value: &mut T, choices: &[(T, &str)]) -> bool {
    let before = *value;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        for &(choice, label) in choices {
            if ui.add(Button::new(label).selected(*value == choice)).clicked() {
                *value = choice;
            }
        }
    });
    *value != before
}

fn text_field(ui: &mut Ui, name: &str, text: &mut String, width: f32) -> bool {
    ui.add(TextEdit::singleline(text).id(field_id(name)).desired_width(width)).changed()
}

fn number_field(ui: &mut Ui, name: &str, text: &mut String, unit: &str) {
    if ui.add(TextEdit::singleline(text).id(field_id(name)).char_limit(5).desired_width(44.0)).changed() {
        text.retain(|c| c.is_ascii_digit());
    }
    ui.label(unit);
}

/// `text` with its middle replaced by "…" when it is wider than `width`.
fn elide_middle(ui: &Ui, text: &str, width: f32) -> String {
    let font = TextStyle::Body.resolve(ui.style());
    ui.fonts(|fonts| {
        let widths: Vec<(char, f32)> = text.chars().map(|c| (c, fonts.glyph_width(&font, c))).collect();
        let mut total: f32 = widths.iter().map(|(_, w)| w).sum();
        // Glyph widths leave out rounding and kerning.
        let room = width - 4.0;
        if total <= room {
            return text.to_owned();
        }
        total += fonts.glyph_width(&font, '…');
        let (mut head, mut tail) = (widths.len() / 2, widths.len() / 2);
        while total > room && (head > 0 || tail < widths.len()) {
            if head >= widths.len() - tail {
                head -= 1;
                total -= widths[head].1;
            } else {
                total -= widths[tail].1;
                tail += 1;
            }
        }
        let part = |range: &[(char, f32)]| range.iter().map(|(c, _)| c).collect::<String>();
        format!("{}…{}", part(&widths[..head]), part(&widths[tail..]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{click_events, key, release, sized_frame, text_rect};
    use egui::{Event, FullOutput, Pos2, Rect, Theme, Vec2};

    const SIZE: Vec2 = vec2(520.0, 700.0);

    struct Harness {
        ctx: Context,
        size: Vec2,
        time: f64,
        dialog: BatchDialog,
    }

    impl Harness {
        fn new(names: &[&str], last: Option<Job>) -> Self {
            let dir = std::env::temp_dir();
            let sources = names.iter().map(|n| dir.join(n)).collect();
            Self { ctx: Context::default(), size: SIZE, time: 0.0, dialog: BatchDialog::new(sources, last) }
        }

        fn frame(&mut self, events: Vec<Event>) -> (BatchResult, FullOutput) {
            self.time += 0.1;
            let mut result = BatchResult::Pending;
            let out =
                sized_frame(&self.ctx, self.size, self.time, events, |ctx| result = self.dialog.show(ctx));
            (result, out)
        }

        fn open(mut self) -> Self {
            self.frame(vec![]);
            self.frame(vec![]);
            self
        }

        fn press(&mut self, k: Key) -> BatchResult {
            let result = self.frame(vec![key(k)]).0;
            self.frame(vec![release(k)]);
            result
        }

        fn click(&mut self, label: &str) -> BatchResult {
            let pos = text_rect(&self.frame(vec![]).1, label).expect(label).center();
            let mut result = BatchResult::Pending;
            for event in click_events(pos) {
                result = self.frame(vec![event]).0;
            }
            self.frame(vec![]);
            result
        }

        fn shows(&mut self, label: &str) -> bool {
            text_rect(&self.frame(vec![]).1, label).is_some()
        }
    }

    #[test]
    fn enter_starts_the_job_but_not_on_the_opening_press() {
        let mut h = Harness::new(&["a.jpg", "b.jpg"], None);
        assert_eq!(h.frame(vec![key(Key::Enter)]).0, BatchResult::Pending, "opening press");
        assert_eq!(h.frame(vec![key(Key::Enter)]).0, BatchResult::Pending, "key repeat");
        h.frame(vec![release(Key::Enter)]);
        assert_eq!(h.press(Key::Enter), BatchResult::Start(Job::default()));
    }

    #[test]
    fn escape_cancels_but_not_on_the_opening_press() {
        let mut h = Harness::new(&["a.jpg"], None);
        assert_eq!(h.press(Key::Escape), BatchResult::Pending);
        assert_eq!(h.press(Key::Escape), BatchResult::Cancelled);
        assert_eq!(h.click("Cancel"), BatchResult::Cancelled);
    }

    #[test]
    fn widgets_change_the_job() {
        let mut h = Harness::new(&["a.jpg", "b.jpg"], None).open();
        h.click("PNG");
        h.click("Long side");
        assert_eq!(h.dialog.job().size, Size::LongSide(1920));
        h.frame(vec![Event::Text("8x00".into())]);
        assert_eq!(h.dialog.job().size, Size::LongSide(800), "the field has the focus and its text is selected");
        h.click("2560");
        h.click("Overwrite");
        h.click("Same folder");
        h.click("Keep EXIF and other metadata");
        h.click("{name}");
        h.frame(vec![Event::Text("-{n:3}".into())]);
        assert!(h.dialog.job().name.contains("-{n:3}"));
        h.dialog.job.name = "x{n}".into();
        let expected = Job {
            format: Format::Png,
            size: Size::LongSide(2560),
            destination: Destination::SameFolder,
            name: "x{n}".into(),
            keep_metadata: false,
            conflict: Conflict::Overwrite,
            ..Job::default()
        };
        assert!(h.shows("a.jpg -> x1.png"));
        assert_eq!(h.click("Convert"), BatchResult::Start(expected.clone()));

        let mut again = Harness::new(&["a.jpg"], Some(expected.clone())).open();
        assert_eq!(again.press(Key::Enter), BatchResult::Start(expected), "starts from the last job");
    }

    #[test]
    fn percent_and_subfolder_fields() {
        let mut h = Harness::new(&["a.jpg"], None).open();
        h.click("Percent");
        h.frame(vec![Event::Text("200".into())]);
        assert_eq!(h.dialog.job().size, Size::Percent(200));
        h.click("Same folder");
        h.click("Converted");
        assert_eq!(h.dialog.job().destination, Destination::SameFolder, "only an edit switches");
        h.frame(vec![key(Key::End), release(Key::End), Event::Text("2".into())]);
        assert_eq!(h.dialog.job().destination, Destination::Subfolder("Converted2".into()));
    }

    #[test]
    fn an_invalid_job_cannot_start() {
        let same = Job { destination: Destination::SameFolder, ..Job::default() };
        for job in [
            same.clone(),
            Job { name: "a?".into(), ..Job::default() },
            Job { size: Size::LongSide(0), ..Job::default() },
        ] {
            let mut h = Harness::new(&["a.jpg"], Some(job.clone())).open();
            let error = glint_batch::validate(&h.dialog.sources, &job).unwrap_err();
            assert!(h.shows(&error), "{error}");
            assert_eq!(h.press(Key::Enter), BatchResult::Pending);
            assert_eq!(h.click("Convert"), BatchResult::Pending);
        }
        let mut h = Harness::new(&["a.jpg"], Some(same)).open();
        h.click("WebP");
        assert!(matches!(h.press(Key::Enter), BatchResult::Start(_)), "valid again");
    }

    #[test]
    fn an_ignored_enter_keeps_the_field_focused() {
        let mut h = Harness::new(&["a.jpg"], None).open();
        h.click("Percent");
        h.frame(vec![key(Key::Backspace), release(Key::Backspace)]);
        assert_eq!(h.press(Key::Enter), BatchResult::Pending);
        h.frame(vec![Event::Text("25".into())]);
        assert!(matches!(h.press(Key::Enter), BatchResult::Start(Job { size: Size::Percent(25), .. })));
    }

    #[test]
    fn choosing_a_folder() {
        let mut h = Harness::new(&["a.jpg"], None).open();
        assert_eq!(h.click("Choose…"), BatchResult::PickFolder);
        assert_eq!(h.dialog.job(), &Job::default(), "nothing changes until there is a folder");
        assert_eq!(h.frame(vec![]).0, BatchResult::Pending);
        let folder = std::env::temp_dir();
        h.dialog.set_folder(folder.clone());
        assert!(h.shows(&folder.to_string_lossy()));
        assert_eq!(h.dialog.job().destination, Destination::Folder(folder.clone()));
        assert_eq!(h.click("Choose…"), BatchResult::PickFolder, "it can be changed again");
        assert!(matches!(h.press(Key::Enter), BatchResult::Start(j) if j.destination == Destination::Folder(folder)));
    }

    #[test]
    fn quality_is_shown_only_for_jpegs() {
        assert!(Harness::new(&["a.png", "b.jpg"], None).open().shows("JPEG quality"));
        let mut h = Harness::new(&["a.png"], None).open();
        assert!(!h.shows("JPEG quality") && h.shows("Convert 1 picture"));
        h.click("JPEG");
        assert!(h.shows("JPEG quality"));
    }

    #[test]
    fn fits_all_window_sizes_in_both_themes() {
        let long = PathBuf::from("/a very long folder name/".repeat(9));
        let job = Job {
            size: Size::LongSide(1920),
            name: "a long name pattern {name} {n:3} {w}x{h} ".repeat(4),
            destination: Destination::Folder(long),
            ..Job::default()
        };
        for theme in [Theme::Dark, Theme::Light] {
            for size in [vec2(1400.0, 900.0), vec2(520.0, 600.0), vec2(420.0, 600.0), vec2(420.0, 320.0)] {
                let mut h = Harness::new(&["a.jpg", "b.png"], Some(job.clone()));
                h.ctx.set_theme(theme);
                h.size = size;
                let mut h = h.open();
                h.frame(vec![]);
                let out = h.frame(vec![]).1;
                let area = h.ctx.memory(|m| m.area_rect(Id::new("glint_batch"))).expect("shown");
                assert!(Rect::from_min_size(Pos2::ZERO, size).contains_rect(area), "{area:?} in {size:?}");
                let mut labels = vec!["Convert 2 pictures", "Convert", "Cancel", "Keep", "TIFF"];
                if size.y > 500.0 {
                    labels.extend(["3840", "Choose…", "Skip", "Keep EXIF and other metadata"]);
                }
                for label in labels {
                    let rect = text_rect(&out, label).unwrap_or_else(|| panic!("{label} at {size:?}"));
                    assert!(area.contains_rect(rect), "{label} at {size:?}");
                }
            }
        }
    }

    #[test]
    fn long_paths_lose_their_middle() {
        let _ = Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert_eq!(elide_middle(ui, "C:\\a", 200.0), "C:\\a");
                let path = format!("C:\\Users\\{}\\Pictures", "ű".repeat(60));
                let short = elide_middle(ui, &path, 200.0);
                assert!(short.starts_with("C:\\Users") && short.contains('…') && short.ends_with("Pictures"));
                assert_eq!(elide_middle(ui, &path, 0.0), "…");
            });
        });
    }
}
