//! What the screen shows and how it reacts to the user. It draws nothing.

use std::{io, path::PathBuf};

use ciut_core::{Config, Event, FileKind, Preset, Queue};
use opentui::input::{KeyCode, KeyEvent};

use crate::{
    actions::{Action, Options},
    browser::{self, Browser, Entry, File},
    jobs::Jobs,
    line_edit::{LineEdit, is_plain},
    paths,
    text::Text,
};

const PAGE: isize = 10;

/// A short message that replaces the key hints until the next key.
pub struct Notice {
    pub text: String,
    pub is_error: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Files,
    Actions,
    Options,
    Queue,
}

#[derive(Clone, Copy)]
pub enum Question {
    ReplaceOriginals,
    Quit,
}

pub enum Overlay {
    Help,
    /// The current job of the queue.
    Details,
    Confirm(Question),
    OpenPath(LineEdit),
}

pub struct Model {
    pub text: &'static Text,
    pub browser: Browser,
    /// In the order the user selected them.
    pub selection: Vec<File>,
    /// The file list shows the selection instead of the folder.
    pub shows_selection: bool,
    pub selection_cursor: usize,
    pub action_cursor: usize,
    /// The presets, then the choice to replace the originals.
    pub option_cursor: usize,
    pub options: Options,
    pub jobs: Jobs,
    pub focus: Focus,
    pub overlay: Option<Overlay>,
    pub notice: Option<Notice>,
    pub quit: bool,
}

impl Model {
    pub fn new(
        folder: PathBuf,
        text: &'static Text,
        config: &Config,
        queue: Queue,
    ) -> io::Result<Self> {
        Ok(Self {
            text,
            browser: Browser::new(folder)?,
            selection: Vec::new(),
            shows_selection: false,
            selection_cursor: 0,
            action_cursor: 0,
            option_cursor: preset_index(config.preset),
            options: Options {
                preset: config.preset,
                in_place: false,
                output_dir: config.output_dir.clone(),
            },
            jobs: Jobs::new(queue),
            focus: Focus::Files,
            overlay: None,
            notice: None,
            quit: false,
        })
    }

    pub fn is_selected(&self, file: &File) -> bool {
        self.selection.iter().any(|other| other.path == file.path)
    }

    pub fn selected_bytes(&self) -> u64 {
        self.selection.iter().map(|file| file.bytes).sum()
    }

    /// The files that an action would use: the selection, or else the file under the cursor.
    pub fn targets(&self) -> Vec<File> {
        match self.browser.current() {
            _ if !self.selection.is_empty() => self.selection.clone(),
            Some(Entry::File(file)) => vec![file.clone()],
            _ => Vec::new(),
        }
    }

    pub fn event(&mut self, event: Event) {
        if self.jobs.apply(event, self.browser.folder()) {
            // The new file appears in the list. If the folder is gone, the old list stays.
            let _ = self.browser.reload();
        }
    }

    pub fn list_cursor(&self) -> usize {
        if self.shows_selection {
            self.selection_cursor
        } else {
            self.browser.cursor()
        }
    }

    pub fn list_len(&self) -> usize {
        if self.shows_selection {
            self.selection.len()
        } else {
            self.browser.len()
        }
    }

    pub fn key(&mut self, key: &KeyEvent) {
        self.notice = None;
        match &mut self.overlay {
            Some(Overlay::Help | Overlay::Details) => self.overlay = None,
            Some(Overlay::Confirm(question)) => {
                let question = *question;
                match key.code {
                    KeyCode::Char('y' | 'Y') => {
                        self.overlay = None;
                        self.confirmed(question);
                    }
                    KeyCode::Char('n' | 'N') | KeyCode::Escape => self.overlay = None,
                    _ => {}
                }
            }
            Some(Overlay::OpenPath(line)) => match key.code {
                KeyCode::Escape => self.overlay = None,
                KeyCode::Enter => {
                    let text = line.text().to_owned();
                    self.overlay = None;
                    self.open_paths(&text);
                }
                _ => line.key(key),
            },
            None => self.main_key(key),
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.notice = None;
        match &mut self.overlay {
            Some(Overlay::OpenPath(line)) => line.insert(text),
            // Dropped text must not answer a question.
            Some(Overlay::Confirm(_)) => {}
            _ => {
                self.overlay = None;
                self.open_paths(text);
            }
        }
    }

    fn main_key(&mut self, key: &KeyEvent) {
        if !is_plain(key) {
            return;
        }
        match key.code {
            KeyCode::Tab => self.move_focus(1),
            KeyCode::BackTab => self.move_focus(3),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-PAGE),
            KeyCode::PageDown => self.move_cursor(PAGE),
            KeyCode::Home => self.move_cursor(isize::MIN),
            KeyCode::End => self.move_cursor(isize::MAX),
            KeyCode::Char('o') => self.overlay = Some(Overlay::OpenPath(LineEdit::default())),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('q') if self.jobs.active() > 0 => {
                self.overlay = Some(Overlay::Confirm(Question::Quit));
            }
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('X') => self.jobs.cancel_all(),
            KeyCode::Char('c') => self.jobs.clear_finished(),
            KeyCode::Escape if self.focus != Focus::Files => self.focus = Focus::Files,
            _ => match self.focus {
                Focus::Files => self.files_key(key.code),
                Focus::Actions if key.code == KeyCode::Enter => self.request_run(),
                Focus::Options => match key.code {
                    KeyCode::Char(' ') => self.choose_option(),
                    KeyCode::Enter => self.request_run(),
                    _ => {}
                },
                Focus::Queue => match key.code {
                    KeyCode::Char('x') | KeyCode::Delete => self.jobs.cancel_current(),
                    KeyCode::Enter if self.jobs.current().is_some() => {
                        self.overlay = Some(Overlay::Details);
                    }
                    _ => {}
                },
                Focus::Actions => {}
            },
        }
    }

    fn files_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Enter => self.enter(),
            KeyCode::Char('u') => self.selection.clear(),
            KeyCode::Char('s') => self.shows_selection = !self.shows_selection,
            _ if self.shows_selection => match code {
                KeyCode::Char('[') => self.reorder(-1),
                KeyCode::Char(']') => self.reorder(1),
                KeyCode::Escape | KeyCode::Backspace => self.shows_selection = false,
                _ => {}
            },
            KeyCode::Backspace | KeyCode::Left => self.open_parent(),
            KeyCode::Right if self.enter_opens_folder() => self.enter(),
            KeyCode::Char('a') => self.toggle_all(),
            KeyCode::Char('f') => self.browser.next_filter(),
            KeyCode::Char('.') => self.browser.toggle_hidden(),
            KeyCode::Char('r') => {
                let result = self.browser.reload();
                self.report(result);
            }
            _ => {}
        }
    }

    fn move_focus(&mut self, by: usize) {
        const ORDER: [Focus; 4] = [Focus::Files, Focus::Actions, Focus::Options, Focus::Queue];
        self.focus = ORDER[(self.focus as usize + by) % ORDER.len()];
    }

    /// Moves the cursor of the panel that has the focus.
    pub fn move_cursor(&mut self, by: isize) {
        let from = match self.focus {
            Focus::Files => self.list_cursor(),
            Focus::Actions => self.action_cursor,
            Focus::Options => self.option_cursor,
            Focus::Queue => self.jobs.cursor,
        };
        self.move_cursor_to(from.saturating_add_signed(by));
    }

    fn move_cursor_to(&mut self, index: usize) {
        match self.focus {
            Focus::Files if self.shows_selection => {
                self.selection_cursor = index.min(self.selection.len().saturating_sub(1));
            }
            Focus::Files => self.browser.move_to(index),
            Focus::Actions => {
                let count = Action::for_files(&self.targets()).len();
                self.action_cursor = index.min(count.saturating_sub(1));
            }
            Focus::Options => self.option_cursor = index.min(Preset::ALL.len()),
            Focus::Queue => self.jobs.move_to(index),
        }
    }

    /// A click on a row of a panel. The row may be below the last one.
    pub fn click(&mut self, panel: Focus, row: usize) {
        self.notice = None;
        self.focus = panel;
        let len = match panel {
            Focus::Files => self.list_len(),
            Focus::Actions => Action::for_files(&self.targets()).len(),
            Focus::Options => Preset::ALL.len() + 1,
            Focus::Queue => self.jobs.items.len(),
        };
        if row >= len {
            return;
        }
        self.move_cursor_to(row);
        match panel {
            Focus::Files if self.enter_opens_folder() => self.enter(),
            Focus::Files => self.toggle(),
            Focus::Options => self.choose_option(),
            Focus::Actions | Focus::Queue => {}
        }
    }

    fn choose_option(&mut self) {
        match Preset::ALL.get(self.option_cursor) {
            Some(&preset) => self.options.preset = preset,
            None => self.options.in_place = !self.options.in_place,
        }
    }

    pub fn enter_opens_folder(&self) -> bool {
        let entry = self.browser.current();
        !self.shows_selection && matches!(entry, Some(Entry::Parent | Entry::Folder(_)))
    }

    /// Opens the folder under the cursor, or runs the action on files.
    fn enter(&mut self) {
        match self.browser.current() {
            _ if self.shows_selection => self.request_run(),
            Some(Entry::Parent) => self.open_parent(),
            Some(Entry::Folder(path)) => {
                let result = self.browser.open(path.clone());
                self.report(result);
            }
            _ => self.request_run(),
        }
    }

    fn request_run(&mut self) {
        if self.options.in_place && !self.targets().is_empty() {
            self.overlay = Some(Overlay::Confirm(Question::ReplaceOriginals));
        } else {
            self.run();
        }
    }

    fn confirmed(&mut self, question: Question) {
        match question {
            Question::ReplaceOriginals => self.run(),
            Question::Quit => self.quit = true,
        }
    }

    fn run(&mut self) {
        let files = self.targets();
        let actions = Action::for_files(&files);
        let Some(action) = actions.get(self.action_cursor).or(actions.first()) else {
            let text = if files.is_empty() {
                self.text.select_first
            } else {
                self.text.no_actions
            };
            self.notice = Some(Notice {
                text: text.into(),
                is_error: true,
            });
            return;
        };
        for file in &files {
            self.jobs
                .submit(file.name(), action.job(file, &self.options));
        }
        self.selection.clear();
        self.shows_selection = false;
        // The next run must not replace files because of an old choice.
        self.options.in_place = false;
        self.focus = Focus::Queue;
    }

    fn open_parent(&mut self) {
        let result = self.browser.open_parent();
        self.report(result);
    }

    fn toggle(&mut self) {
        if self.shows_selection {
            if self.selection_cursor < self.selection.len() {
                self.selection.remove(self.selection_cursor);
                self.move_cursor_to(self.selection_cursor);
            }
            return;
        }
        if let Some(Entry::File(file)) = self.browser.current() {
            let file = file.clone();
            if self.is_selected(&file) {
                self.selection.retain(|other| other.path != file.path);
            } else {
                self.selection.push(file);
            }
        }
    }

    fn toggle_all(&mut self) {
        let files: Vec<File> = self.browser.files().cloned().collect();
        if files.iter().all(|file| self.is_selected(file)) {
            self.selection
                .retain(|file| !files.iter().any(|other| other.path == file.path));
        } else {
            self.select(files);
            // So that Enter runs the action instead of opening a folder.
            if !matches!(self.browser.current(), Some(Entry::File(_))) {
                self.browser.point_at_first_file();
            }
        }
    }

    fn select(&mut self, files: Vec<File>) {
        for file in files {
            if !self.is_selected(&file) {
                self.selection.push(file);
            }
        }
    }

    fn reorder(&mut self, by: isize) {
        let from = self.selection_cursor;
        if let Some(to) = from.checked_add_signed(by)
            && to < self.selection.len()
        {
            self.selection.swap(from, to);
            self.selection_cursor = to;
        }
    }

    /// Selects the files and opens the folder in pasted or typed text.
    fn open_paths(&mut self, text: &str) {
        let mut files = Vec::new();
        let mut problem = None;
        for path in paths::parse(text) {
            // Relative to the folder on the screen, not to where Ciut started.
            let path = self.browser.folder().join(path);
            if path.is_dir() {
                self.shows_selection = false;
                let result = self.browser.open(path);
                self.report(result);
            } else if let Some(file) = File::open(path.clone()) {
                files.push(file);
            } else {
                let reason = if path.exists() {
                    self.text.not_supported
                } else {
                    self.text.not_found
                };
                problem = Some(format!("{reason}: {}", browser::name(&path)));
            }
        }
        if let Some(first) = files.first() {
            self.notice = Some(Notice {
                text: format!("{} {}", files.len(), self.text.added),
                is_error: false,
            });
            // Show the user where the files are.
            if let Some(folder) = first.path.parent()
                && (folder == self.browser.folder() || self.browser.open(folder.into()).is_ok())
            {
                self.browser.point_at(&first.path);
            }
            self.select(files);
        }
        if let Some(text) = problem {
            self.notice = Some(Notice {
                text,
                is_error: true,
            });
        }
    }

    fn report(&mut self, result: io::Result<()>) {
        if let Err(error) = result {
            self.notice = Some(Notice {
                text: format!("{}: {error}", self.text.cannot_open),
                is_error: true,
            });
        }
    }

    pub fn filter_name(&self) -> &'static str {
        match self.browser.filter() {
            None => self.text.all_files,
            Some(FileKind::Pdf) => "PDF",
            Some(FileKind::Image) => self.text.images,
            Some(FileKind::Video) => self.text.videos,
            Some(FileKind::Audio) => self.text.audio,
        }
    }
}

pub fn preset_index(preset: Preset) -> usize {
    Preset::ALL
        .iter()
        .position(|other| *other == preset)
        .unwrap_or_default()
}
