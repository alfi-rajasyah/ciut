//! Ciut's terminal UI. All OpenTUI code stays in this crate, so the library can be replaced.

mod actions;
mod browser;
mod commands;
mod document;
mod download;
mod jobs;
mod layout;
mod line_edit;
mod model;
mod params;
mod paths;
mod text;
mod view;
mod viewer;

use std::{
    cell::{Cell, RefCell},
    env,
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    thread,
};

use ciut_core::{
    CancelToken, Config, Event, Log, Queue, TextFile, Theme,
    download::{DownloadUrl, Found, inspect},
};
use opentui::prelude::{App, AppOptions, Container, Custom, Cx, KeyEvent, Widget};

use crate::{
    document::{Leave, Page, Problem, Step},
    download::{LookUp, Lookup},
    model::{Model, ReadDocument, Setup, View},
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
        look_up: look_up(&app, inspect),
        view: view(&app, viewer::open),
        read_document: read_document(&app),
    };
    let screen = build(&app, setup)?;
    app.run()?;
    // Closing the queue waits for jobs that cannot stop at once. The terminal is normal again, so
    // tell the user why Ciut is not gone yet.
    if screen.with(|screen| screen.model.jobs.active()) > 0 {
        // Not `eprintln`, which panics if the user closed the terminal.
        let _ = writeln!(io::stderr(), "ciut: cancelling the running jobs");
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

/// The answer of a site, with the number of the question.
struct LookedUp(u64, Cell<Option<ciut_core::Result<Found>>>);

/// Asks a site on another thread and sends the answer to the screen.
fn look_up(
    app: &App,
    inspect: fn(&DownloadUrl, &CancelToken) -> ciut_core::Result<Found>,
) -> LookUp {
    let proxy = app.proxy();
    Box::new(move |url, number| {
        let (proxy, cancel) = (proxy.clone(), CancelToken::default());
        let thread = thread::spawn({
            let cancel = cancel.clone();
            move || {
                let result = inspect(&url, &cancel);
                // The send fails once the app has quit.
                let _ = proxy.send(LookedUp(number, Cell::new(Some(result))));
            }
        });
        Lookup {
            number,
            cancel,
            thread: Some(thread),
        }
    })
}

/// The system has no program for the file or folder.
struct CannotView;

/// Opens a file or folder in another program, on another thread.
fn view(app: &App, open: fn(&Path) -> io::Result<()>) -> View {
    let proxy = app.proxy();
    Box::new(move |path| {
        let proxy = proxy.clone();
        // Nothing waits for this thread, because the program may stay open for hours.
        thread::spawn(move || {
            if open(&path).is_err() {
                // The send fails once the app has quit.
                let _ = proxy.send(CannotView);
            }
        });
    })
}

/// What is in a Markdown file, or why Ciut cannot show it.
struct DocumentRead(PathBuf, Cell<Option<Result<TextFile, Problem>>>);

/// Reads a Markdown file on another thread, because the file can be on a slow drive.
fn read_document(app: &App) -> ReadDocument {
    let proxy = app.proxy();
    Box::new(move |path| {
        let proxy = proxy.clone();
        thread::spawn(move || {
            let result = document::read(&path);
            // The send fails once the app has quit.
            let _ = proxy.send(DocumentRead(path, Cell::new(Some(result))));
        });
    })
}

/// The Markdown file with its new content, or why it is still the old one.
struct DocumentSaved(Cell<Option<ciut_core::Result<TextFile>>>);

/// The page over the screen, if there is one.
#[derive(Clone)]
struct Pages {
    screen: Custom<Screen>,
    open: Rc<RefCell<Option<Page>>>,
}

impl Pages {
    fn read(&self, cx: &mut Cx<'_>, path: &Path, result: Result<TextFile, Problem>) {
        let open = self.open.borrow();
        if let Err(problem) = &result {
            let screen = &self.screen;
            screen.update(|screen| screen.model.cannot_read(path, problem));
        }
        match (&*open, result) {
            (Some(page), result) => {
                // The user can press Enter again before the page opens.
                if page.is_busy() {
                    let step = page.reloaded(result.ok());
                    self.show_notice(page);
                    drop(open);
                    self.follow(cx, step);
                }
            }
            (None, Ok(file)) => {
                drop(open);
                self.open(cx.app(), file);
            }
            (None, Err(_)) => {}
        }
    }

    fn open(&self, app: &App, file: TextFile) {
        let page = self.screen.with(|screen| {
            let model = &screen.model;
            Page::new(app, file, model.text, model.theme)
        });
        let on_key = {
            let pages = self.clone();
            move |cx: &mut Cx<'_>, key: &KeyEvent| pages.key(cx, key)
        };
        page.reader.on_key(on_key.clone());
        page.editor
            .on_key(on_key)
            .on_paste({
                let pages = self.clone();
                move |cx, _| {
                    if !pages.open.borrow().as_ref().is_some_and(Page::takes_paste) {
                        cx.prevent_default();
                    }
                }
            })
            .on_change({
                let pages = self.clone();
                move |_, _| {
                    if let Some(page) = &*pages.open.borrow() {
                        page.refresh();
                    }
                }
            });
        self.screen.visible(false);
        page.open(app);
        *self.open.borrow_mut() = Some(page);
    }

    fn key(&self, cx: &mut Cx<'_>, key: &KeyEvent) {
        let step = match &*self.open.borrow() {
            Some(page) => page.key(key),
            None => return,
        };
        self.screen.update(|screen| screen.model.notice = None);
        if !matches!(step, Step::Pass) {
            cx.prevent_default();
            cx.stop_propagation();
            self.follow(cx, step);
        }
    }

    fn follow(&self, cx: &mut Cx<'_>, step: Step) {
        match step {
            Step::Pass | Step::Stay | Step::CannotEdit => {}
            Step::Leave(Leave::Quit) => cx.quit(),
            Step::Leave(Leave::Close) => {
                let page = self.open.borrow_mut().take();
                if let Some(page) = page {
                    page.close();
                }
                self.screen.update(|screen| {
                    screen.model.notice = None;
                    // The size of the file can be new.
                    screen.model.reload();
                });
                self.screen.visible(true).focus();
            }
            Step::View => {
                if let Some(page) = &*self.open.borrow() {
                    self.screen.update(|screen| screen.model.view(page.path()));
                    self.show_notice(page);
                }
            }
            Step::Save {
                mut file,
                text,
                overwrite,
            } => {
                let proxy = cx.app().proxy();
                thread::spawn(move || {
                    let result = file.save(&text, overwrite).map(|()| file);
                    // The send fails once the app has quit.
                    let _ = proxy.send(DocumentSaved(Cell::new(Some(result))));
                });
            }
            Step::Reload => {
                if let Some(page) = &*self.open.borrow() {
                    self.screen.with(|screen| screen.model.read(page.path()));
                }
            }
        }
    }

    fn saved(&self, cx: &mut Cx<'_>, result: ciut_core::Result<TextFile>) {
        let step = match &*self.open.borrow() {
            Some(page) => page.saved(result),
            None => return,
        };
        self.follow(cx, step);
    }

    /// Shows the notice of the model, which the page covers.
    fn show_notice(&self, page: &Page) {
        self.screen.with(|screen| {
            if let Some(notice) = &screen.model.notice {
                page.show_notice(notice);
            }
        });
    }
}

fn build(app: &App, setup: Setup) -> std::io::Result<Custom<Screen>> {
    let screen = Custom::new(app, Screen::new(Model::new(setup)?))
        .grow(1.0)
        .focusable(true);
    app.root().add(&screen);
    screen.focus();
    let pages = Pages {
        screen: screen.clone(),
        open: Rc::default(),
    };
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
    app.on_message::<CannotView>({
        let pages = pages.clone();
        move |_, CannotView| {
            pages.screen.update(|screen| screen.model.cannot_view());
            if let Some(page) = &*pages.open.borrow() {
                pages.show_notice(page);
            }
        }
    });
    app.on_message::<DocumentRead>({
        let pages = pages.clone();
        move |cx, DocumentRead(path, result)| {
            if let Some(result) = result.take() {
                pages.read(cx, path, result);
            }
        }
    });
    app.on_message::<DocumentSaved>(move |cx, DocumentSaved(result)| {
        if let Some(result) = result.take() {
            pages.saved(cx, result);
        }
    });
    app.on_message::<LookedUp>({
        let screen = screen.clone();
        move |_, LookedUp(number, result)| {
            if let Some(result) = result.take() {
                screen.update(|screen| screen.model.looked_up(*number, result));
            }
        }
    });
    Ok(screen)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, time::Duration};

    use ciut_core::download::{
        self, DownloadError, Entry, Playlist, Quality, Source, Subtitle, Video,
    };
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

    /// The part of a long path that stays visible. The temporary folder of macOS has one.
    fn end_of_name(folder: &Path) -> String {
        let name = folder.file_name().unwrap().to_string_lossy();
        format!("{name} ")
    }

    /// Records what it opens beside the file, and has no program for JPG images.
    fn fake_viewer(path: &Path) -> io::Result<()> {
        if path.extension().is_some_and(|extension| extension == "jpg") {
            return Err(io::ErrorKind::NotFound.into());
        }
        fs::write(path.with_extension("opened"), "")
    }

    fn start(folder: &Path) -> TestApp {
        let app = TestApp::new(80, 24);
        let setup = Setup {
            folder: folder.to_owned(),
            config: Config::default(),
            queue: queue(&app, &Config::default()),
            log: Arc::new(Log::disabled()),
            save_settings: |_| Ok(Config::default()),
            look_up: look_up(&app, fake_inspect),
            view: view(&app, fake_viewer),
            read_document: read_document(&app),
        };
        build(&app, setup).unwrap();
        app
    }

    /// A site whose addresses end with what they have.
    fn fake_inspect(url: &DownloadUrl, cancel: &CancelToken) -> ciut_core::Result<Found> {
        let source = Source::from(url.clone());
        let duration = Some(Duration::from_secs(245));
        match url.as_str().rsplit('/').next().unwrap() {
            "video" => Ok(Found::Video(Video {
                source,
                title: "A walk".into(),
                duration,
                qualities: [1080, 720]
                    .map(|resolution| Quality {
                        container: download::Container::Mp4,
                        resolution,
                        bytes: Some(50_000_000),
                    })
                    .into(),
                audio_bytes: None,
                subtitles: vec![Subtitle {
                    language: "id".into(),
                    automatic: true,
                }],
                has_thumbnail: true,
            })),
            "list" => Ok(Found::Playlist(Playlist {
                title: "My clips".into(),
                entries: ["First", "Second", "Third"]
                    .map(|title| Entry {
                        source: source.clone(),
                        title: title.into(),
                        duration,
                    })
                    .into(),
            })),
            "slow" => {
                while !cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(DownloadError::Network.into())
            }
            _ => Err(DownloadError::NoVideo.into()),
        }
    }

    #[test]
    fn chooses_how_to_download_a_video() {
        let folder = folder();
        let app = start(folder.path());
        app.paste("https://example.invalid/video\n");
        shows(&app, &["Download only content that you are allowed"]);
        app.press("enter");
        wait_for(&app, "A walk");
        shows(&app, &["4:05", "< 1080p, about 50.0 MB >", "Saves to "]);
        shows(&app, &[&end_of_name(folder.path())]);
        app.press("down");
        app.press("down");
        app.press("right");
        app.press("down");
        app.press("right");
        app.press("down");
        app.press("right");
        shows(
            &app,
            &["< 720p", "< id (automatic) >", "< Inside the file >"],
        );

        // The address does not exist, and this computer may have no yt-dlp.
        app.press("enter");
        wait_for(&app, "1/1 finished, 1 failed");
        shows(&app, &["A walk", "r try again"]);
        app.press("r");
        wait_for(&app, "1/1 finished, 1 failed");
    }

    #[test]
    fn chooses_videos_of_a_playlist() {
        let folder = folder();
        let app = start(folder.path());
        app.press("d");
        app.type_text("example");
        app.press("enter");
        shows(&app, &["http://"]);
        app.press("ctrl+u");
        app.type_text("https://example.invalid/list");
        app.press("enter");
        wait_for(&app, "My clips");
        shows(&app, &["3/3 selected", "[x] Third"]);
        app.press("space");
        app.press("enter");
        shows(&app, &["2 videos", "< Best >"]);
        app.press("escape");
        shows(&app, &["2/3 selected", "[ ] First"]);
        app.press("enter");
        app.press("enter");
        wait_for(&app, "2/2 finished, 2 failed");
    }

    #[test]
    fn stops_asking_a_site() {
        let folder = folder();
        let app = start(folder.path());
        app.paste("https://example.invalid/slow");
        app.press("enter");
        shows(&app, &["Asking the site..."]);
        app.press("escape");
        shows(&app, &["Enter continue", "https://example.invalid/slow"]);
        app.press("ctrl+u");
        // The user has seen the reminder, so a paste asks at once.
        app.press("escape");
        app.paste("https://example.invalid/none");
        wait_for(&app, "no video");
        app.press("ctrl+u");
        app.type_text("https://example.invalid/slow");
        app.press("enter");
        drop(app);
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
        // It is the same file as in the list.
        assert!(!app.text().contains(".. ─"), "{}", app.text());
        app.press("space");
        shows(&app, &["1 selected"]);
    }

    #[test]
    fn reads_the_folder_again() {
        let folder = folder();
        let app = start(folder.path());
        fs::write(folder.path().join("new.pdf"), "x").unwrap();
        app.press("R");
        assert!(!app.text().contains("new.pdf"));
        app.press("f5");
        shows(&app, &["new.pdf"]);
        fs::write(folder.path().join("newer.pdf"), "x").unwrap();
        app.press("/");
        app.type_text("read the folder");
        app.press("enter");
        shows(&app, &["newer.pdf"]);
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
        app.press("r");
        wait_for(&app, "2/2 finished, 1 failed");
        shows(&app, &["% saved", "failed", "big-compressed.png"]);
        assert_eq!(fs::read(&png).unwrap(), data, "the original is unchanged");

        app.press("home");
        app.press("enter");
        shows(&app, &["Saved as: "]);
        app.press("escape");
        app.press("c");
        shows(&app, &["Select files, then press r"]);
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
        app.press("r");
        app.press("r");
        app.paste("y");
        shows(&app, &["You cannot undo this.", "Select files, then"]);
        app.press("N");
        shows(&app, &["Select files, then"]);
        // Caps Lock changes nothing.
        app.press("R");
        app.press("Y");
        wait_for(&app, "1/1 finished");
        shows(&app, &["photo.jpg", "[ ] Replace the original files"]);
    }

    #[test]
    fn asks_for_the_values_of_an_action() {
        let folder = folder();
        fs::write(folder.path().join("clip.mp4"), [0; 10]).unwrap();
        let app = start(folder.path());
        app.press("/");
        app.type_text("trim");
        app.press("enter");
        shows(&app, &["Select files to see actions."]);
        app.press("down");
        app.press("down");
        shows(&app, &["Convert video", "Make a GIF"]);
        app.press("/");
        app.type_text("trim");
        app.press("enter");
        shows(&app, &["such as 1:30", "< Exact >"]);
        app.press("enter");
        shows(&app, &["Type a start or an end."]);
        app.type_text("1:30");
        app.press("down");
        app.type_text("90");
        app.press("down");
        app.press("left");
        app.press("enter");
        shows(&app, &["The end must be after", "< Fast"]);
        app.press("up");
        app.press("backspace");
        app.type_text("1");
        app.press("enter");
        // It is not a real video, and this computer may have no FFmpeg.
        wait_for(&app, "1/1 finished, 1 failed");
    }

    #[test]
    fn saves_runs_and_deletes_a_preset() {
        let folder = folder();
        let app = start(folder.path());
        app.press("end");
        app.press("/");
        app.type_text("resize");
        app.press("enter");
        app.press("ctrl+s");
        shows(&app, &["Type 50%"]);
        app.type_text("50%");
        app.press("ctrl+s");
        app.type_text("Half");
        shows(&app, &["Preset name", "Half", "Enter save"]);
        app.press("enter");
        shows(&app, &["Preset saved: Half"]);
        // The same name again, and back to the files.
        app.press("ctrl+s");
        app.type_text("Half");
        app.press("enter");
        shows(&app, &["A preset with this name already exists."]);
        app.press("escape");
        app.press("escape");

        app.press("tab");
        app.press("end");
        shows(&app, &["Half", "x delete preset"]);
        app.press("enter");
        // The photo is not real, so the job fails.
        wait_for(&app, "1 failed");

        app.press("escape");
        app.press("tab");
        app.press("end");
        app.press("x");
        shows(&app, &["Delete this preset?", "Half"]);
        app.press("y");
        assert!(!app.text().contains("Half"), "{}", app.text());
    }

    #[test]
    fn changes_the_password_and_the_metadata_of_a_pdf() {
        let folder = tempfile::tempdir().unwrap();
        let locked = include_bytes!("../tests/data/locked.pdf");
        fs::write(folder.path().join("a.pdf"), locked).unwrap();
        let app = start(folder.path());
        let open = |name: &str, action: &str| {
            app.press("escape");
            app.press("o");
            app.type_text(name);
            app.press("enter");
            app.press("/");
            app.type_text(action);
            app.press("enter");
        };
        open("a.pdf", "remove the password");
        app.type_text("rahasia");
        assert!(!app.text().contains("rahasia"));
        app.press("enter");
        wait_for(&app, "done  a-unlocked.pdf");

        open("a-unlocked.pdf", "view or edit");
        app.press("enter");
        shows(&app, &["Nothing has changed."]);
        app.type_text("Rapat");
        app.press("enter");
        wait_for(&app, "done  a-unlocked-edited.pdf");
        open("a-unlocked-edited.pdf", "view or edit");
        shows(&app, &["Rapat", "Changed"]);
        app.press("escape");
        app.press("u");

        open("a-unlocked.pdf", "add a password");
        app.type_text("one ");
        app.press("down");
        app.type_text("one");
        app.press("enter");
        shows(&app, &["The two passwords are different."]);
        app.type_text(" ");
        // A password must not go into the settings.
        app.press("ctrl+s");
        assert!(!app.text().contains("Preset name"));
        app.press("enter");
        wait_for(&app, "done  a-unlocked-protected.pdf");
        assert!(
            ciut_core::pdf::needs_password(&folder.path().join("a-unlocked-protected.pdf"))
                .unwrap()
        );
    }

    #[test]
    fn opens_files_and_results_in_another_program() {
        let folder = tempfile::tempdir().unwrap();
        let locked = include_bytes!("../tests/data/locked.pdf");
        fs::write(folder.path().join("a.pdf"), locked).unwrap();
        fs::write(folder.path().join("b.jpg"), "x").unwrap();
        let app = start(folder.path());
        let opened = |name: &str| {
            let path = folder.path().join(name).with_extension("opened");
            assert!(app.wait_until(Duration::from_secs(10), || path.exists()));
        };
        app.press("end");
        app.press("enter");
        wait_for(&app, "No program can open this");
        app.press("up");
        app.press("enter");
        shows(&app, &["Opening a.pdf", "Select files, then"]);
        opened("a.pdf");

        app.press("/");
        app.type_text("remove the password");
        app.press("enter");
        app.type_text("rahasia");
        app.press("enter");
        wait_for(&app, "done  a-unlocked.pdf");
        shows(&app, &["v open"]);
        app.press("v");
        opened("a-unlocked.pdf");

        fs::remove_file(folder.path().join("a-unlocked.pdf")).unwrap();
        app.press("v");
        shows(&app, &["Not found: a-unlocked.pdf"]);
    }

    #[test]
    fn shows_markdown_files() {
        let folder = tempfile::tempdir().unwrap();
        let text = format!(
            "# Notes\n\nSome **bold** text.\n\n{}The end",
            "- item\n".repeat(40)
        );
        fs::write(folder.path().join("a.md"), &text).unwrap();
        image::RgbImage::new(40, 30)
            .save(folder.path().join("b.png"))
            .unwrap();
        let app = start(folder.path());
        for key in ["r", " "] {
            app.press("down");
            app.press("up");
            shows(&app, &["a.md", "Select files, then"]);
            if key == " " {
                app.type_text(key);
            } else {
                app.press(key);
            }
            shows(&app, &["No action for Markdown files", "No files selected"]);
        }
        app.press("enter");
        wait_for(&app, "Some bold text.");
        shows(&app, &["─ a.md ─", "- item", "Esc back"]);
        assert!(!app.text().contains("The end"));
        app.press("end");
        shows(&app, &["The end"]);
        app.press("home");
        shows(&app, &["Some bold text."]);
        app.press("v");
        shows(&app, &["Opening a.md"]);
        let copy = folder.path().join("a.opened");
        assert!(app.wait_until(Duration::from_secs(10), || copy.exists()));
        app.press("escape");
        shows(&app, &["Select files, then", "Space select"]);
        // The keyboard works again, and so does the page.
        app.press("enter");
        wait_for(&app, "Some bold text.");
        app.press("q");
        app.press("a");
        shows(&app, &["1 selected"]);
        // With a selection, the action uses it, wherever the cursor is.
        app.press("r");
        wait_for(&app, "1/1 finished");
        assert_eq!(
            fs::read(folder.path().join("a.md")).unwrap(),
            text.as_bytes()
        );
    }

    #[test]
    fn edits_and_saves_a_markdown_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, "# Notes\r\n- one\r\n").unwrap();
        let app = start(folder.path());
        app.press("enter");
        wait_for(&app, "e edit");
        app.press("e");
        shows(&app, &["# Notes", "Ctrl+S save"]);
        assert!(!app.text().contains("not saved"));
        app.press("end");
        app.type_text(" vq");
        app.press("enter");
        app.press("tab");
        app.paste("y\nn");
        shows(&app, &["a.md (not saved)", "# Notes vq", "    y"]);
        app.press("ctrl+z");
        assert!(!app.text().contains("    y"));
        app.press("ctrl+y");
        shows(&app, &["    y"]);

        // The page shows the text before it is saved.
        app.press("escape");
        shows(&app, &["a.md (not saved)", "Notes vq", "e edit"]);
        assert!(!app.text().contains("# Notes"));
        // A click must not take the keyboard away.
        app.click(3, 0);
        app.click(3, 23);
        app.press("escape");
        shows(&app, &["Save your changes?", "n drop them"]);
        app.press("x");
        app.paste("n");
        shows(&app, &["Save your changes?"]);
        app.press("escape");
        shows(&app, &["e edit"]);
        app.press("ctrl+c");
        shows(&app, &["Save your changes?"]);
        app.press("escape");
        assert_eq!(fs::read(&path).unwrap(), b"# Notes\r\n- one\r\n");

        app.press("ctrl+s");
        wait_for(&app, "Saved.");
        assert!(!app.text().contains("not saved"));
        let saved = b"# Notes vq\r\n    y\r\nn\r\n- one\r\n";
        assert_eq!(fs::read(&path).unwrap(), saved);
        app.press("escape");
        shows(&app, &["Select files, then", "29 B"]);

        // Dropped changes never reach the file.
        app.press("enter");
        wait_for(&app, "e edit");
        app.press("E");
        app.type_text("lost");
        app.press("escape");
        app.press("q");
        app.press("n");
        shows(&app, &["Select files, then"]);
        assert_eq!(fs::read(&path).unwrap(), saved);
    }

    #[test]
    fn notices_changes_outside_ciut() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let app = start(folder.path());
        app.press("enter");
        wait_for(&app, "e edit");
        app.press("e");
        app.type_text("mine ");
        fs::write(&path, "theirs").unwrap();
        app.press("ctrl+s");
        wait_for(&app, "Changed outside Ciut.");
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        app.press("escape");
        shows(&app, &["mine one", "Ctrl+S save"]);
        app.press("ctrl+s");
        wait_for(&app, "Changed outside Ciut.");
        app.press("d");
        wait_for(&app, "theirs");
        shows(&app, &["e edit"]);
        assert!(!app.text().contains("not saved"));

        app.press("e");
        app.type_text("mine and ");
        fs::remove_file(&path).unwrap();
        app.press("escape");
        app.press("escape");
        app.press("y");
        wait_for(&app, "Changed outside Ciut.");
        app.press("o");
        // It closes, because the user wanted to leave.
        wait_for(&app, "Select files, then");
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine and theirs");
    }

    #[test]
    fn only_shows_a_file_that_is_not_utf8() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.md"), b"caf\xe9").unwrap();
        let app = start(folder.path());
        app.press("enter");
        wait_for(&app, "e edit");
        app.press("e");
        shows(&app, &["This file is not UTF-8 text", "caf"]);
        app.type_text("x");
        shows(&app, &["e edit"]);
    }

    #[test]
    fn joins_pdfs_and_asks_for_a_password() {
        let folder = tempfile::tempdir().unwrap();
        // Four empty pages with the password "rahasia".
        let locked = include_bytes!("../tests/data/locked.pdf");
        fs::write(folder.path().join("a.pdf"), locked).unwrap();
        fs::write(folder.path().join("b.pdf"), locked).unwrap();
        let app = start(folder.path());
        app.press("down");
        shows(&app, &["Extract or reorder pages"]);
        assert!(!app.text().contains("Merge"), "one file is not enough");
        app.press("a");
        app.press("/");
        app.type_text("merge");
        app.press("enter");
        wait_for(&app, "the file needs a password");
        app.press("r");
        app.type_text("wrong");
        shows(&app, &["a.pdf + 1", "Password of this PDF", "*****"]);
        assert!(!app.text().contains("wrong"));
        app.press("enter");
        wait_for(&app, "the password is wrong");
        app.press("r");
        app.paste("rahasia");
        app.press("enter");
        wait_for(&app, "done  a-merged.pdf");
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
        shows(&app, &["Hasil ke ", &end_of_name(folder.path())]);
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
        fs::write(folder.path().join("scan.bmp"), "x").unwrap();
        fs::write(folder.path().join("song.mp3"), "x").unwrap();
        let app = start(folder.path());
        shows(&app, &["Select files to see actions."]);
        // No action fits both a song and a BMP image.
        app.press("end");
        app.press("space");
        app.press("up");
        app.press("space");
        shows(&app, &["2 selected", "No action for these files yet."]);
        app.press("r");
        shows(&app, &["Select files, then press r"]);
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
