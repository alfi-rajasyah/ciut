//! Ciut's terminal UI. All OpenTUI code stays in this crate, so the library can be replaced.

mod browser;
mod layout;
mod line_edit;
mod model;
mod paths;
mod text;
mod view;

use std::{error::Error, path::PathBuf};

use opentui::prelude::*;

use crate::{
    model::Model,
    view::{Screen, Styles},
};

/// Runs the terminal UI until the user quits.
pub fn run() -> Result<(), Box<dyn Error>> {
    // The convention of https://no-color.org.
    let color = std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let mut options = AppOptions::default().with_title("Ciut");
    if !color {
        options = options.with_theme(Theme::terminal());
    }
    let folder = std::env::current_dir()?;
    let app = App::new(options)?;
    build(&app, folder, color)?;
    Ok(app.run()?)
}

fn build(app: &App, folder: PathBuf, color: bool) -> std::io::Result<Custom<Screen>> {
    let styles = if color {
        Styles::new(&app.theme())
    } else {
        Styles::without_color()
    };
    let model = Model::new(folder, &text::ENGLISH)?;
    let screen = Custom::new(app, Screen::new(model, styles))
        .grow(1.0)
        .focusable(true);
    app.root().add(&screen);
    screen.focus();
    if color {
        let screen = screen.clone();
        app.on_theme_mode(move |cx, mode| {
            let theme = Theme::for_mode(mode);
            cx.set_theme(theme);
            screen.update(|screen| screen.styles = Styles::new(&theme));
        });
    }
    Ok(screen)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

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
        build(&app, folder.to_owned(), true).unwrap();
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

        app.press("down");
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
