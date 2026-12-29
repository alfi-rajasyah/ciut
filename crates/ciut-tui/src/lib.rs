//! Ciut's terminal UI. All OpenTUI code stays in this crate, so the library can be replaced.

mod actions;
mod browser;
mod commands;
mod jobs;
mod layout;
mod line_edit;
mod model;
mod paths;
mod text;
mod view;

use std::{cell::Cell, env, error::Error, sync::Arc};

use ciut_core::{Config, Event, Log, Queue, Theme};
use opentui::prelude::{App, AppOptions, Container, Custom, Widget};

use crate::{
    model::{Model, Setup},
    view::{Screen, ToolsChecked, app_theme},
};

/// Runs the terminal UI until the user quits.
pub fn run(mut config: Config, log: Arc<Log>) -> Result<(), Box<dyn Error>> {
    // The convention of https://no-color.org.
    if env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        config.theme = Theme::NoColor;
    }
    let folder = env::current_dir()?;
    let options = AppOptions::default()
        .with_title("Ciut")
        .with_theme(app_theme(config.theme));
    let app = App::new(options)?;
    let queue = queue(&app, &config);
    let setup = Setup {
        folder,
        config,
        queue,
        log,
        save_settings: |change| Config::update(|config| change(config)),
    };
    let screen = build(&app, setup)?;
    app.run()?;
    // Closing the queue waits for jobs that cannot stop at once. The terminal is normal again, so
    // tell the user why Ciut is not gone yet.
    if screen.with(|screen| screen.model.jobs.active()) > 0 {
        eprintln!("ciut: cancelling the running jobs");
    }
    Ok(())
}

/// Carries an event to the UI thread. A message arrives by reference, so the cell gives it away.
struct Message(Cell<Option<Event>>);

/// A queue that sends its events to the screen.
fn queue(app: &App, config: &Config) -> Queue {
    let proxy = app.proxy();
    Queue::new(config.workers(), move |event| {
        // The send fails once the app has quit.
        let _ = proxy.send(Message(Cell::new(Some(event))));
    })
}

fn build(app: &App, setup: Setup) -> std::io::Result<Custom<Screen>> {
    let screen = Custom::new(app, Screen::new(Model::new(setup)?))
        .grow(1.0)
        .focusable(true);
    app.root().add(&screen);
    screen.focus();
    app.on_message::<Message>({
        let screen = screen.clone();
        move |_, Message(event)| {
            if let Some(event) = event.take() {
                screen.update(|screen| screen.model.event(event));
            }
        }
    });
    app.on_message::<ToolsChecked>({
        let screen = screen.clone();
        move |_, ToolsChecked(checks)| {
            screen.update(|screen| screen.model.tools_checked(checks.clone()));
        }
    });
    Ok(screen)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, time::Duration};

    use opentui::testing::TestApp;

    use super::*;

    fn folder() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("Invoices")).unwrap();
        fs::write(folder.path().join("Invoices/may.pdf"), [0; 10]).unwrap();
        fs::write(folder.path().join("appendix.pdf"), [0; 4_200]).unwrap();
        fs::write(folder.path().join("photo.jpg"), [0; 900]).unwrap();
        fs::write(folder.path().join("notes.txt"), "x").unwrap();
        folder
    }

    fn start(folder: &Path) -> TestApp {
        let app = TestApp::new(80, 24);
        let setup = Setup {
            folder: folder.to_owned(),
            config: Config::default(),
            queue: queue(&app, &Config::default()),
            log: Arc::new(Log::disabled()),
            save_settings: |_| Ok(Config::default()),
        };
        build(&app, setup).unwrap();
        app
    }

    #[track_caller]
    fn shows(app: &TestApp, parts: &[&str]) {
        let text = app.text();
        for part in parts {
            assert!(text.contains(part), "missing {part:?} in\n{text}");
        }
    }

    #[test]
    fn selects_files_across_folders() {
        let folder = folder();
        let app = start(folder.path());
        shows(&app, &["Invoices/", "appendix.pdf", "900 B", "Actions"]);
        assert!(!app.text().contains("notes.txt"));

        app.press("enter");
        app.press("a");
        app.press("backspace");
        app.press("down");
        app.press("space");
        shows(&app, &["x appendix.pdf", "2 selected, 4.2 KB"]);

        app.press("s");
        app.press("]");
        app.press("up");
        app.press("space");
        shows(&app, &["Selected files", "x may.pdf", "1 selected, 10 B"]);
    }

    #[test]
    fn selects_dropped_files_and_reports_the_others() {
        let folder = folder();
        let app = start(folder.path());
        let path = |name| folder.path().join(name).display().to_string();
        app.paste(&format!("{}\n", path("Invoices/may.pdf")));
        shows(&app, &["x may.pdf", "1 added to the selection"]);
        app.paste(&path("notes.txt"));
        shows(&app, &["Not a supported file type: notes.txt"]);
        app.press("o");
        app.type_text("../photo.jpg");
        shows(&app, &["Open a file or folder", "../photo.jpg"]);
        app.press("enter");
        shows(&app, &["x photo.jpg", "2 selected"]);
    }

    #[test]
    fn works_with_the_mouse() {
        let folder = folder();
        let app = start(folder.path());
        app.render();
        app.click(5, 3);
        shows(&app, &["x appendix.pdf"]);
        app.click(5, 2);
        shows(&app, &["may.pdf"]);
        app.click(5, 1);
        shows(&app, &["x appendix.pdf"]);
        app.click(5, 15);
        shows(&app, &["1 selected"]);
    }

    fn wait_for(app: &TestApp, part: &str) {
        let found = app.wait_until(Duration::from_secs(10), || app.text().contains(part));
        assert!(found, "no {part:?} in\n{}", app.text());
    }

    #[test]
    fn compresses_files_and_shows_the_result() {
        let folder = folder();
        let png = folder.path().join("big.png");
        // Without compression, so there is something to save.
        let mut data = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut data,
            image::codecs::png::CompressionType::Uncompressed,
            image::codecs::png::FilterType::NoFilter,
        );
        let picture = image::RgbImage::from_fn(64, 64, |x, _| image::Rgb([x as u8; 3]));
        picture.write_with_encoder(encoder).unwrap();
        fs::write(&png, &data).unwrap();

        let app = start(folder.path());
        app.press("f");
        app.press("f");
        app.press("a");
        shows(&app, &["2 selected", "Compress", "(o) Balanced"]);
        app.press("enter");
        wait_for(&app, "2/2 finished, 1 failed");
        shows(&app, &["% saved", "failed", "big-compressed.png"]);
        assert_eq!(fs::read(&png).unwrap(), data, "the original is unchanged");

        app.press("home");
        app.press("enter");
        shows(&app, &["Saved as: "]);
        app.press("escape");
        app.press("c");
        shows(&app, &["Select files, then press Enter"]);
    }

    #[test]
    fn replaces_originals_only_after_a_yes() {
        let folder = folder();
        let app = start(folder.path());
        app.press("end");
        app.press("shift+tab");
        app.press("shift+tab");
        app.press("end");
        app.press("space");
        shows(&app, &["[x] Replace the original files"]);
        app.press("enter");
        app.press("enter");
        app.paste("y");
        shows(&app, &["You cannot undo this.", "Select files, then"]);
        app.press("n");
        shows(&app, &["Select files, then"]);
        app.press("enter");
        app.press("y");
        wait_for(&app, "1/1 finished");
        shows(&app, &["photo.jpg", "[ ] Replace the original files"]);
    }

    #[test]
    fn finds_and_runs_commands() {
        let folder = folder();
        let app = start(folder.path());
        app.press("/");
        app.type_text("bahasa indo");
        shows(&app, &["Find an action", "Language / Bahasa: Indonesia"]);
        app.press("enter");
        shows(&app, &["Aksi", "Antrean", "Hasil di samping file asli"]);
        app.press("?");
        shows(&app, &["Bantuan", "path-nya untuk memilih file."]);
        app.press("escape");

        app.press("/");
        app.type_text("simpan folder ini");
        app.press("enter");
        shows(&app, &["Hasil ke /"]);
        app.press("/");
        app.type_text("kompres");
        app.press("enter");
        shows(&app, &["Pilih file untuk melihat aksi."]);
        app.press("/");
        app.type_text("tanpa warna");
        app.press("enter");
        shows(&app, &["─ Aksi ─"]);
        app.press("/");
        app.type_text("zzz");
        app.press("enter");
        shows(&app, &["Tidak ada aksi dengan nama ini."]);
        app.press("escape");
        app.press("q");
        assert!(app.is_quitting());
    }

    #[test]
    fn checks_the_optional_programs() {
        let folder = folder();
        let app = start(folder.path());
        app.press("/");
        app.type_text("doctor");
        app.press("enter");
        shows(&app, &["Optional programs"]);
        wait_for(&app, "yt-dlp  for downloads");
        shows(&app, &["FFmpeg", "Deno"]);
    }

    #[test]
    fn offers_no_action_without_an_engine() {
        let folder = folder();
        let app = start(folder.path());
        shows(&app, &["Select files to see actions."]);
        app.press("down");
        shows(&app, &["Enter run", "No action for these files yet."]);
        app.press("enter");
        shows(&app, &["Select files, then press Enter"]);
    }

    #[test]
    fn stays_readable_in_any_size_and_with_hostile_names() {
        let folder = folder();
        let long = format!("{}\u{202e}字.pdf", "字é".repeat(40));
        fs::write(folder.path().join(long), "x").unwrap();
        let app = start(folder.path());
        shows(&app, &["?字.pdf"]);
        app.press("?");
        for (width, height) in [(60, 16), (200, 60), (20, 3), (1, 1)] {
            app.resize(width, height);
            app.render();
        }
        app.resize(80, 24);
        shows(
            &app,
            &["Go to the parent folder", "their paths to select them."],
        );
        app.press("escape");
        app.press("q");
        assert!(app.is_quitting());
    }
}
