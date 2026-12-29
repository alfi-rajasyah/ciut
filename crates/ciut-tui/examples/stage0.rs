//! Stage 0 prototype: one screen with a file list, an input, and progress.
//!
//! It shows that OpenTUI draws and takes keys on Linux, macOS, and Windows from
//! one executable. It never opens or changes the files it lists. The progress is
//! simulated on another thread, as real jobs will be.
//!
//! Run with `cargo run --release -p ciut-tui --example stage0 -- [folder]`.

use std::{cell::RefCell, collections::BTreeSet, path::Path, rc::Rc, thread, time::Duration};

use opentui::prelude::*;

const BAR_WIDTH: usize = 20;
const HELP: &str = " Tab switch   Up/Down move   Space select   Enter run   Esc or Ctrl+C quit";

struct State {
    files: Vec<(String, u64)>,
    /// Indexes into `files` that match the filter.
    shown: Vec<usize>,
    selected: BTreeSet<usize>,
    running: bool,
}

impl State {
    fn rows(&self) -> Vec<String> {
        self.shown
            .iter()
            .map(|&index| {
                let (name, bytes) = &self.files[index];
                let mark = if self.selected.contains(&index) {
                    "x"
                } else {
                    " "
                };
                format!("[{mark}] {name}  {}", size(*bytes))
            })
            .collect()
    }

    fn summary(&self) -> String {
        let total = self.selected.iter().map(|&index| self.files[index].1).sum();
        format!(" Ciut   {} selected, {}", self.selected.len(), size(total))
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

fn bar(percent: usize) -> String {
    let filled = percent * BAR_WIDTH / 100;
    format!(
        "[{}{}] {percent:>3}%",
        "#".repeat(filled),
        ".".repeat(BAR_WIDTH - filled)
    )
}

fn files_in(folder: &Path) -> std::io::Result<Vec<(String, u64)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            // A file name may hold control characters, which must not reach the terminal.
            let name = entry
                .file_name()
                .to_string_lossy()
                .replace(char::is_control, "?");
            files.push((name, metadata.len()));
        }
    }
    files.sort();
    Ok(files)
}

/// Percent of the simulated job, sent from its thread.
struct Progress(usize);

fn build(app: &App, files: Vec<(String, u64)>, step: Duration) {
    let state = Rc::new(RefCell::new(State {
        shown: (0..files.len()).collect(),
        files,
        selected: BTreeSet::new(),
        running: false,
    }));

    let summary = Text::new(app, state.borrow().summary()).bold();
    let filter = Input::new(app);
    let list = Select::new(app)
        .options(state.borrow().rows())
        .show_description(false)
        .grow(1.0);
    let progress = Text::new(app, format!("{}  ready", bar(0)));
    let panel = |title| {
        View::new(app)
            .border(BorderStyle::Single)
            .highlight_focus()
            .title(title)
    };
    app.root()
        .add(&summary)
        .add(&panel(" Filter ").height(3).child(&filter))
        .add(&panel(" Files ").grow(1.0).child(&list))
        .add(&panel(" Progress ").height(3).child(&progress))
        .add(&Text::new(app, HELP));

    filter.on_change({
        let (state, list) = (state.clone(), list.clone());
        move |_, text| {
            let mut state = state.borrow_mut();
            let text = text.to_lowercase();
            state.shown = (0..state.files.len())
                .filter(|&index| state.files[index].0.to_lowercase().contains(&text))
                .collect();
            list.options(state.rows()).select(0);
        }
    });

    list.on_key({
        let (state, list) = (state.clone(), list.clone());
        move |cx, key| {
            if !key.matches("space") {
                return;
            }
            let mut state = state.borrow_mut();
            if let Some(&index) = state.shown.get(list.selected()) {
                if !state.selected.remove(&index) {
                    state.selected.insert(index);
                }
                list.options(state.rows());
                summary.set_text(state.summary());
            }
            cx.stop_propagation();
        }
    });

    // Widgets stay on the UI thread, so the worker sends only the percentage.
    app.on_message::<Progress>({
        let (state, progress) = (state.clone(), progress.clone());
        move |_, &Progress(percent)| {
            let done = percent == 100;
            let label = if done { "done" } else { "running" };
            progress.set_text(format!("{}  {label}", bar(percent)));
            state.borrow_mut().running = !done;
        }
    });

    list.on_select(move |cx, _, _| {
        let mut state = state.borrow_mut();
        if state.running {
            return;
        }
        if state.selected.is_empty() {
            progress.set_text(format!("{}  select a file first", bar(0)));
            return;
        }
        state.running = true;
        let proxy = cx.app().proxy();
        thread::spawn(move || {
            for percent in 0..=100 {
                // The send fails once the app has quit.
                if proxy.send(Progress(percent)).is_err() {
                    return;
                }
                thread::sleep(step);
            }
        });
    });

    app.on_key(|cx, key| {
        if key.matches("escape") || key.matches("ctrl+c") {
            cx.quit();
        }
    });
    list.focus();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = std::env::args_os().nth(1).unwrap_or_else(|| ".".into());
    let files = files_in(Path::new(&folder))?;
    let app = App::new(AppOptions::default())?;
    build(&app, files, Duration::from_millis(50));
    Ok(app.run()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::testing::TestApp;

    fn screen() -> TestApp {
        let app = TestApp::new(80, 24);
        let files = vec![("a.pdf".into(), 4_200_000), ("photo.jpg".into(), 900)];
        build(&app, files, Duration::ZERO);
        app
    }

    #[test]
    fn shows_files_input_and_progress_at_minimum_size() {
        let app = screen();
        app.render();
        let text = app.text();
        for part in [
            "Filter",
            "[ ] a.pdf  4.2 MB",
            "photo.jpg  900 B",
            "Progress",
            "  0%",
            HELP,
        ] {
            assert!(text.contains(part), "missing {part:?} in\n{text}");
        }
    }

    #[test]
    fn keys_filter_select_run_and_quit() {
        let app = screen();
        app.press("enter");
        app.render();
        assert!(app.text().contains("select a file first"));

        app.press("tab");
        app.type_text("photo");
        app.render();
        assert!(!app.text().contains("a.pdf"));
        app.press("tab");
        app.press("space");
        app.render();
        assert!(app.text().contains("[x] photo.jpg"));
        assert!(app.text().contains("1 selected, 900 B"));

        app.press("enter");
        assert!(app.wait_until(Duration::from_secs(5), || {
            app.render();
            app.text().contains("100%  done")
        }));
        app.press("escape");
        assert!(app.is_quitting());
    }
}
