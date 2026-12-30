#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod first;
mod icon;
mod native;

use eframe::egui;
use glint_cli::Action;

use native::message;

fn main() -> eframe::Result<()> {
    native::mark_main_started();
    native::mark(native::Stage::Main);
    // File names that are not valid Unicode cannot go through the string parser: keep them as raw paths.
    let (text, raw): (Vec<_>, Vec<_>) = std::env::args_os().skip(1).partition(|a| a.to_str().is_some());
    let argv = text.into_iter().map(|a| a.to_string_lossy().into_owned());
    let args = match glint_cli::parse(argv) {
        Ok(mut args) => {
            args.paths.extend(raw.into_iter().map(std::path::PathBuf::from));
            args
        }
        Err(e) => {
            message(&format!("{e}\n\n{}", glint_cli::help_text()));
            std::process::exit(2);
        }
    };
    match args.action {
        Action::Run => {}
        Action::Help => return Ok(message(&glint_cli::help_text())),
        Action::Version => return Ok(message(&glint_cli::version_text())),
        Action::Register => {
            let result = std::env::current_exe()
                .map_err(glint_core::GlintError::from)
                .and_then(|exe| glint_shellreg::register(&exe));
            return Ok(message(&match result {
                Ok(()) => "Glint was added to the \"Open with\" list.".to_owned(),
                Err(e) => format!("Could not register Glint: {e}"),
            }));
        }
        Action::Unregister => {
            return Ok(message(&match glint_shellreg::unregister() {
                Ok(()) => "Glint was removed from the \"Open with\" list.".to_owned(),
                Err(e) => format!("Could not unregister Glint: {e}"),
            }));
        }
    }

    // Start decoding the picture we were launched with now: creating the window takes longer than that.
    let early = app::Early::start(&args);
    let settings = glint_settings::load();
    // The picture goes up in a plain window of its own while the real one is being made.
    match &early {
        Some(early) => drop(first::open(&settings, args.fullscreen, early.path(), &early.title())),
        None => first::skip(),
    }
    // For looking at the first-frame window on its own: hold the real window back for that many milliseconds.
    if let Some(ms) = std::env::var("GLINT_TEST_HOLD_FIRST").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Glint")
        .with_app_id("glint")
        .with_icon(icon::window_icon())
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([420.0, 300.0])
        .with_drag_and_drop(true);
    if let (true, Some(w)) = (settings.remember_window, settings.window) {
        viewport = viewport.with_inner_size([w.width, w.height]).with_maximized(w.maximized);
        if native::on_screen(w.x, w.y, w.width) {
            viewport = viewport.with_position([w.x, w.y]);
        }
    }
    if args.fullscreen {
        viewport = viewport.with_fullscreen(true);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Glint", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, args, settings, early)))))
}
