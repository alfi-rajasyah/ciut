//! What the screen shows and how it reacts to the user. It draws nothing.

use std::{io, path::PathBuf};

use ciut_core::FileKind;
use opentui::input::{KeyCode, KeyEvent};

use crate::{
    browser::{self, Browser, Entry, File},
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

pub enum Overlay {
    Help,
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
    pub overlay: Option<Overlay>,
    pub notice: Option<Notice>,
    pub quit: bool,
}

impl Model {
    pub fn new(folder: PathBuf, text: &'static Text) -> io::Result<Self> {
        Ok(Self {
            text,
            browser: Browser::new(folder)?,
            selection: Vec::new(),
            shows_selection: false,
            selection_cursor: 0,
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
            Some(Overlay::Help) => self.overlay = None,
            Some(Overlay::OpenPath(line)) => match key.code {
                KeyCode::Escape => self.overlay = None,
                KeyCode::Enter => {
                    let text = line.text().to_owned();
                    self.overlay = None;
                    self.open_paths(&text);
                }
                _ => line.key(key),
            },
            None => self.list_key(key),
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.notice = None;
        match &mut self.overlay {
            Some(Overlay::OpenPath(line)) => line.insert(text),
            _ => {
                self.overlay = None;
                self.open_paths(text);
            }
        }
    }

    fn list_key(&mut self, key: &KeyEvent) {
        if !is_plain(key) {
            return;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-PAGE),
            KeyCode::PageDown => self.move_cursor(PAGE),
            KeyCode::Home => self.move_cursor(isize::MIN),
            KeyCode::End => self.move_cursor(isize::MAX),
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Enter => self.enter(),
            KeyCode::Char('u') => self.selection.clear(),
            KeyCode::Char('s') => self.shows_selection = !self.shows_selection,
            KeyCode::Char('o') => self.overlay = Some(Overlay::OpenPath(LineEdit::default())),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('q') => self.quit = true,
            _ if self.shows_selection => match key.code {
                KeyCode::Char('[') => self.reorder(-1),
                KeyCode::Char(']') => self.reorder(1),
                KeyCode::Escape | KeyCode::Backspace => self.shows_selection = false,
                _ => {}
            },
            KeyCode::Backspace | KeyCode::Left => self.open_parent(),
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

    pub fn move_cursor(&mut self, by: isize) {
        self.move_cursor_to(self.list_cursor().saturating_add_signed(by));
    }

    fn move_cursor_to(&mut self, index: usize) {
        if self.shows_selection {
            self.selection_cursor = index.min(self.selection.len().saturating_sub(1));
        } else {
            self.browser.move_to(index);
        }
    }

    /// A click on a row of the file list. Opens a folder and selects a file.
    pub fn click(&mut self, index: usize) {
        self.notice = None;
        if index >= self.list_len() {
            return;
        }
        self.move_cursor_to(index);
        match self.browser.current() {
            Some(Entry::Parent | Entry::Folder(_)) if !self.shows_selection => self.enter(),
            _ => self.toggle(),
        }
    }

    fn enter(&mut self) {
        if self.shows_selection {
            return;
        }
        match self.browser.current() {
            Some(Entry::Parent) => self.open_parent(),
            Some(Entry::Folder(path)) => {
                let result = self.browser.open(path.clone());
                self.report(result);
            }
            _ => {}
        }
    }

    fn open_parent(&mut self) {
        let result = self.browser.open_parent();
        self.report(result);
    }

    fn toggle(&mut self) {
        if self.shows_selection {
            if self.selection_cursor < self.selection.len() {
                self.selection.remove(self.selection_cursor);
                self.move_cursor(0);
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
