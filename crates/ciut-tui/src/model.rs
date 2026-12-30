//! What the screen shows and how it reacts to the user. It draws nothing.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use ciut_core::{
    Config, ConfigError, Event, FileKind, Log, Preset, Queue, SavedPreset, Theme, ToolCheck,
    download::{DownloadUrl, Found},
    pdf::Metadata,
};
use opentui::input::{KeyCode, KeyEvent};

use crate::{
    actions::{Action, Options, Run},
    browser::{self, Browser, Entry, File},
    commands::Command,
    document::Problem,
    download::{Dialog, LookUp, Request, Step},
    jobs::{Item, Jobs},
    line_edit::{LineEdit, command_key, is_plain},
    params::{self, Params, preset_action},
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

/// A row of the Actions panel.
#[derive(Clone, Copy)]
pub enum Choice {
    Action(Action),
    /// The position in [`Model::saved`].
    Saved(usize),
}

#[derive(Clone)]
pub enum Question {
    ReplaceOriginals(Action, Run),
    DeletePreset(SavedPreset),
    Quit,
}

pub enum Overlay {
    Help,
    /// The current job of the queue.
    Details,
    Confirm(Question),
    OpenPath(LineEdit),
    Find(Find),
    /// `None` while the check runs.
    Doctor(Option<Vec<ToolCheck>>),
    Download(Dialog),
    Params(Params),
    /// For the current job of the queue.
    Password(LineEdit),
}

#[derive(Default)]
pub struct Find {
    pub query: LineEdit,
    pub cursor: usize,
}

/// Changes settings in the configuration file. Tests use another function.
pub type SaveSettings = fn(&dyn Fn(&mut Config)) -> Result<Config, ConfigError>;

/// Opens a file or folder in another program, and calls [`Model::cannot_view`] if that fails.
pub type View = Box<dyn Fn(PathBuf)>;

/// Reads a Markdown file, and then opens it or calls [`Model::cannot_read`].
pub type ReadDocument = Box<dyn Fn(PathBuf)>;

pub struct Setup {
    pub folder: PathBuf,
    pub config: Config,
    pub queue: Queue,
    pub log: Arc<Log>,
    pub save_settings: SaveSettings,
    pub look_up: LookUp,
    pub view: View,
    pub read_document: ReadDocument,
}

pub struct Model {
    pub text: &'static Text,
    pub theme: Theme,
    save_settings: SaveSettings,
    look_up: LookUp,
    view: View,
    read_document: ReadDocument,
    /// Number of lookups so far, so that an old answer does not count as a new one.
    lookups: u64,
    /// Whether the user has seen that not every download is allowed.
    pub reminder_seen: bool,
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
    pub saved: Vec<SavedPreset>,
    pub jobs: Jobs,
    pub focus: Focus,
    pub overlay: Option<Overlay>,
    pub notice: Option<Notice>,
    /// The screen must check the optional programs and answer with [`Model::tools_checked`].
    pub wants_tool_check: bool,
    pub quit: bool,
}

impl Model {
    pub fn new(setup: Setup) -> io::Result<Self> {
        let config = setup.config;
        Ok(Self {
            text: Text::of(config.language),
            theme: config.theme,
            save_settings: setup.save_settings,
            look_up: setup.look_up,
            view: setup.view,
            read_document: setup.read_document,
            lookups: 0,
            reminder_seen: config.download_reminder_seen,
            browser: Browser::new(setup.folder)?,
            selection: Vec::new(),
            shows_selection: false,
            selection_cursor: 0,
            action_cursor: 0,
            option_cursor: config.preset as usize,
            options: Options {
                preset: config.preset,
                in_place: false,
                output_dir: config.output_dir,
            },
            saved: config.saved_presets,
            jobs: Jobs::new(setup.queue, setup.log),
            focus: Focus::Files,
            overlay: None,
            notice: None,
            wants_tool_check: false,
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

    /// The actions for the files, then the saved presets for them.
    pub fn choices(&self) -> Vec<Choice> {
        let files = self.targets();
        let actions = Action::for_files(&files).into_iter().map(Choice::Action);
        let saved = self.saved.iter().enumerate().filter_map(|(index, preset)| {
            preset_action(preset)?
                .supports_all(&files)
                .then_some(Choice::Saved(index))
        });
        actions.chain(saved).collect()
    }

    /// The saved preset at the cursor of the Actions panel.
    pub fn current_saved(&self) -> Option<&SavedPreset> {
        match self.choices().get(self.action_cursor) {
            Some(&Choice::Saved(index)) => self.saved.get(index),
            _ => None,
        }
    }

    pub fn event(&mut self, event: Event) {
        if self.jobs.apply(event, self.browser.folder()) {
            // The new file appears in the list. If the folder is gone, the old list stays.
            let _ = self.browser.reload();
        }
    }

    pub fn tools_checked(&mut self, checks: Vec<ToolCheck>) {
        if let Some(Overlay::Doctor(result)) = &mut self.overlay {
            *result = Some(checks);
        }
    }

    pub fn looked_up(&mut self, number: u64, result: ciut_core::Result<Found>) {
        if let Some(Overlay::Download(dialog)) = &mut self.overlay {
            dialog.found(number, result);
        }
    }

    /// Where downloads go.
    pub fn download_folder(&self) -> PathBuf {
        let folder = self.options.output_dir.as_deref();
        folder.unwrap_or(self.browser.folder()).to_owned()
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
            Some(Overlay::Details) => {
                self.overlay = None;
                if command_key(key) == KeyCode::Char('v') {
                    self.view_current();
                }
            }
            Some(Overlay::Help | Overlay::Doctor(_)) => self.overlay = None,
            Some(Overlay::Confirm(question)) => {
                let question = question.clone();
                match command_key(key) {
                    KeyCode::Char('y') => {
                        self.overlay = None;
                        self.confirmed(question);
                    }
                    KeyCode::Char('n') | KeyCode::Escape => self.overlay = None,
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
            Some(Overlay::Find(find)) => {
                let commands = Command::find(find.query.text(), self.text, &self.saved);
                match key.code {
                    KeyCode::Escape => self.overlay = None,
                    KeyCode::Up => find.cursor = find.cursor.saturating_sub(1),
                    KeyCode::Down => {
                        find.cursor = (find.cursor + 1).min(commands.len().saturating_sub(1));
                    }
                    KeyCode::Enter => {
                        if let Some(&command) = commands.get(find.cursor) {
                            self.overlay = None;
                            self.command(command);
                        }
                    }
                    _ => {
                        find.query.key(key);
                        find.cursor = 0;
                    }
                }
            }
            Some(Overlay::Download(dialog)) => match dialog.key(key) {
                Step::Stay => {}
                Step::Close => self.overlay = None,
                Step::LookUp(url) => self.start_lookup(url),
                Step::Submit(downloads) => self.start_downloads(downloads),
            },
            Some(Overlay::Password(line)) => match key.code {
                KeyCode::Escape => self.overlay = None,
                KeyCode::Enter if !line.text().is_empty() => {
                    self.jobs.use_password(line.text());
                    self.overlay = None;
                }
                _ => line.key(key),
            },
            Some(Overlay::Params(params)) => match params.key(key, self.text) {
                params::Step::Stay => {}
                params::Step::Close => self.overlay = None,
                params::Step::Run(action, run) => {
                    self.overlay = None;
                    self.confirm_run(action, run);
                }
                params::Step::Save(preset) => {
                    if self.saved.iter().any(|other| other.name == preset.name) {
                        params.problem = Some(self.text.preset_exists);
                    } else {
                        params.name = None;
                        self.notice = Some(Notice {
                            text: format!("{}: {}", self.text.preset_saved, preset.name),
                            is_error: false,
                        });
                        self.save(move |config| config.saved_presets.push(preset.clone()));
                    }
                }
            },
            None => self.main_key(key),
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.notice = None;
        match &mut self.overlay {
            Some(Overlay::OpenPath(line) | Overlay::Password(line)) => line.insert(text),
            Some(Overlay::Find(find)) => find.query.insert(text),
            Some(Overlay::Download(dialog)) => dialog.paste(text),
            Some(Overlay::Params(params)) => params.paste(text),
            // Dropped text must not answer a question.
            Some(Overlay::Confirm(_)) => {}
            _ => {
                self.overlay = None;
                match DownloadUrl::parse(text) {
                    Ok(url) => self.open_download(url),
                    Err(_) => self.open_paths(text),
                }
            }
        }
    }

    /// Asks the site at once, unless the user must read the reminder first.
    fn open_download(&mut self, url: DownloadUrl) {
        self.overlay = Some(Overlay::Download(Dialog::new(url.as_str())));
        if self.reminder_seen {
            self.start_lookup(url);
        }
    }

    fn start_lookup(&mut self, url: DownloadUrl) {
        if !self.reminder_seen {
            self.reminder_seen = true;
            self.save(|config| config.download_reminder_seen = true);
        }
        self.lookups += 1;
        let lookup = (self.look_up)(url, self.lookups);
        if let Some(Overlay::Download(dialog)) = &mut self.overlay {
            dialog.wait(lookup);
        }
    }

    fn start_downloads(&mut self, requests: Vec<Request>) {
        let folder = self.download_folder();
        for request in requests {
            self.jobs.download(request, folder.clone());
        }
        self.overlay = None;
        self.focus = Focus::Queue;
    }

    fn main_key(&mut self, key: &KeyEvent) {
        if !is_plain(key) {
            return;
        }
        let code = command_key(key);
        match code {
            KeyCode::Tab => self.move_focus(1),
            KeyCode::BackTab => self.move_focus(3),
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-PAGE),
            KeyCode::PageDown => self.move_cursor(PAGE),
            KeyCode::Home => self.move_cursor(isize::MIN),
            KeyCode::End => self.move_cursor(isize::MAX),
            KeyCode::Char('o') => self.overlay = Some(Overlay::OpenPath(LineEdit::default())),
            KeyCode::Char('d') => self.command(Command::Download),
            KeyCode::Char('v') => self.view_current(),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('/') => self.overlay = Some(Overlay::Find(Find::default())),
            KeyCode::Char('q') => self.request_quit(),
            KeyCode::F(5) => self.reload(),
            KeyCode::Char('c') => self.jobs.clear_finished(),
            KeyCode::Escape if self.focus != Focus::Files => self.focus = Focus::Files,
            _ => match self.focus {
                Focus::Files => self.files_key(code),
                Focus::Options => match code {
                    KeyCode::Char(' ') | KeyCode::Enter => self.choose_option(),
                    KeyCode::Char('r') => self.request_run(),
                    _ => {}
                },
                Focus::Queue => match code {
                    KeyCode::Char('r') => self.retry(),
                    KeyCode::Char('x') | KeyCode::Delete => self.jobs.cancel_current(),
                    KeyCode::Enter if self.jobs.current().is_some() => {
                        self.overlay = Some(Overlay::Details);
                    }
                    _ => {}
                },
                Focus::Actions => match code {
                    KeyCode::Enter | KeyCode::Char('r') => self.request_run(),
                    KeyCode::Char('x') | KeyCode::Delete => {
                        let question = self.current_saved().cloned().map(Question::DeletePreset);
                        self.overlay = question.map(Overlay::Confirm);
                    }
                    _ => {}
                },
            },
        }
    }

    fn files_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Enter => self.enter(),
            KeyCode::Char('r') => self.request_run(),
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
            _ => {}
        }
    }

    pub fn reload(&mut self) {
        let result = self.browser.reload();
        self.report(result);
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
                let count = self.choices().len();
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
            Focus::Actions => self.choices().len(),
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

    /// Opens the folder or Markdown file under the cursor, or another file in its program. Never runs an action, so
    /// that one key too many changes nothing.
    fn enter(&mut self) {
        match self.browser.current() {
            _ if self.shows_selection => self.view_current(),
            Some(Entry::Parent) => self.open_parent(),
            Some(Entry::Folder(path)) => {
                let result = self.browser.open(path.clone());
                self.report(result);
            }
            Some(Entry::Document { path, .. }) => self.read(path.clone()),
            _ => self.view_current(),
        }
    }

    /// Reads a Markdown file and opens it, or updates the open page.
    pub fn read(&self, path: PathBuf) {
        (self.read_document)(path);
    }

    pub fn cannot_read(&mut self, path: &Path, problem: &Problem) {
        let reason = match problem {
            Problem::TooLarge => self.text.document_too_large.to_owned(),
            Problem::System(error) => error.to_string(),
        };
        let (text, name) = (self.text.cannot_open, browser::name(path));
        self.notice = Some(Notice {
            text: format!("{text} {name}: {reason}"),
            is_error: true,
        });
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Run(action) => self.request_run_of(action),
            Command::RunSaved(index) => self.request_run_of_saved(index),
            Command::UsePreset(preset) => {
                self.options.preset = preset;
                self.option_cursor = preset as usize;
            }
            Command::Download => self.overlay = Some(Overlay::Download(Dialog::new(""))),
            Command::SelectAll => {
                self.shows_selection = false;
                self.toggle_all();
            }
            Command::Unselect => self.selection.clear(),
            Command::ShowSelected => {
                self.shows_selection = !self.shows_selection;
                self.focus = Focus::Files;
            }
            Command::Open => self.overlay = Some(Overlay::OpenPath(LineEdit::default())),
            Command::View => self.view_current(),
            Command::ToggleHidden => self.browser.toggle_hidden(),
            Command::Reload => self.reload(),
            Command::CancelAll => self.jobs.cancel_all(),
            Command::ClearFinished => self.jobs.clear_finished(),
            Command::SaveHere => {
                let folder = self.browser.folder().to_owned();
                self.save(move |config| config.output_dir = Some(folder.clone()));
            }
            Command::SaveBeside => self.save(|config| config.output_dir = None),
            Command::Doctor => {
                self.overlay = Some(Overlay::Doctor(None));
                self.wants_tool_check = true;
            }
            Command::UseTheme(theme) => self.save(move |config| config.theme = theme),
            Command::UseLanguage(language) => {
                self.save(move |config| config.language = language);
            }
            Command::Help => self.overlay = Some(Overlay::Help),
            Command::Quit => self.request_quit(),
        }
    }

    /// Changes a setting now, also if the file cannot be written.
    fn save(&mut self, change: impl Fn(&mut Config)) {
        let mut config = Config {
            output_dir: self.options.output_dir.take(),
            theme: self.theme,
            language: self.text.language,
            saved_presets: std::mem::take(&mut self.saved),
            ..Config::default()
        };
        change(&mut config);
        self.options.output_dir = config.output_dir;
        self.saved = config.saved_presets;
        self.theme = config.theme;
        self.text = Text::of(config.language);
        if let Err(error) = (self.save_settings)(&change) {
            let error = error.to_string();
            let reason = error.lines().next().unwrap_or_default();
            self.notice = Some(Notice {
                text: format!("{}: {reason}", self.text.cannot_save_settings),
                is_error: true,
            });
        }
    }

    /// What `v` opens: a result in the queue, or else what is under the cursor of the file list.
    pub fn viewable(&self) -> Option<&Path> {
        if self.focus == Focus::Queue {
            self.jobs.current()?.result()
        } else if self.shows_selection {
            let file = self.selection.get(self.selection_cursor)?;
            Some(&file.path)
        } else {
            match self.browser.current()? {
                Entry::Parent => self.browser.folder().parent(),
                Entry::Folder(path) | Entry::Document { path, .. } => Some(path),
                Entry::File(file) => Some(&file.path),
            }
        }
    }

    fn view_current(&mut self) {
        if let Some(path) = self.viewable().map(Path::to_owned) {
            self.view(path);
        }
    }

    /// Opens a file or folder in another program.
    pub fn view(&mut self, path: PathBuf) {
        let name = browser::name(&path);
        let exists = path.exists();
        self.notice = Some(Notice {
            text: if exists {
                format!("{} {name}", self.text.opening)
            } else {
                format!("{}: {name}", self.text.not_found)
            },
            is_error: !exists,
        });
        if exists {
            (self.view)(path);
        }
    }

    pub fn cannot_view(&mut self) {
        self.notice = Some(Notice {
            text: self.text.cannot_view.into(),
            is_error: true,
        });
    }

    fn request_quit(&mut self) {
        if self.jobs.active() > 0 {
            self.overlay = Some(Overlay::Confirm(Question::Quit));
        } else {
            self.quit = true;
        }
    }

    /// Runs the action under the cursor of the Actions panel.
    fn request_run(&mut self) {
        let choices = self.choices();
        match choices.get(self.action_cursor).or(choices.first()) {
            Some(&Choice::Action(action)) => self.request_run_of(action),
            Some(&Choice::Saved(index)) => self.request_run_of_saved(index),
            None => self.report_no_action(),
        }
    }

    fn request_run_of(&mut self, action: Action) {
        if !Action::for_files(&self.targets()).contains(&action) {
            self.report_no_action();
        } else if let Some(mut params) = Params::new(action, self.text) {
            // Of a locked file, or of several files, the dialog shows nothing.
            if action == Action::EditMetadata
                && let [file] = &self.targets()[..]
                && let Ok(metadata) = Metadata::read(&file.path, None)
            {
                params.fill_metadata(metadata, self.text);
            }
            self.overlay = Some(Overlay::Params(params));
        } else if let Ok(run) = action.run(&[], self.text) {
            self.confirm_run(action, run);
        }
    }

    /// Runs the preset at once, or opens the dialog if its values do not work.
    fn request_run_of_saved(&mut self, index: usize) {
        let Some(mut params) = Params::restore(&self.saved[index], self.text) else {
            return;
        };
        if !params.action.supports_all(&self.targets()) {
            self.report_no_action();
            return;
        }
        if params.problem.is_none() {
            match params.action.run(&params.list, self.text) {
                Ok(run) => return self.confirm_run(params.action, run),
                Err(problem) => params.problem = Some(problem),
            }
        }
        self.overlay = Some(Overlay::Params(params));
    }

    fn confirm_run(&mut self, action: Action, run: Run) {
        if self.options.in_place && run.can_replace() {
            self.overlay = Some(Overlay::Confirm(Question::ReplaceOriginals(action, run)));
        } else {
            self.run(action, run);
        }
    }

    fn is_at_document(&self) -> bool {
        matches!(self.browser.current(), Some(Entry::Document { .. }))
    }

    fn report_no_action_for_document(&mut self) {
        self.notice = Some(Notice {
            text: self.text.only_opens.into(),
            is_error: true,
        });
    }

    fn report_no_action(&mut self) {
        if self.selection.is_empty() && self.is_at_document() {
            return self.report_no_action_for_document();
        }
        let text = if self.targets().is_empty() {
            self.text.select_first
        } else {
            self.text.no_actions
        };
        self.notice = Some(Notice {
            text: text.into(),
            is_error: true,
        });
    }

    fn confirmed(&mut self, question: Question) {
        match question {
            Question::ReplaceOriginals(action, run) => self.run(action, run),
            Question::DeletePreset(preset) => {
                self.save(move |config| config.saved_presets.retain(|other| *other != preset));
            }
            Question::Quit => self.quit = true,
        }
    }

    fn run(&mut self, action: Action, run: Run) {
        let files = self.targets();
        self.jobs.run(action, &run, &files, &self.options);
        self.selection.clear();
        self.shows_selection = false;
        // The next run must not replace files because of an old choice.
        self.options.in_place = false;
        self.focus = Focus::Queue;
    }

    fn retry(&mut self) {
        if self.jobs.current().is_some_and(Item::needs_password) {
            self.overlay = Some(Overlay::Password(LineEdit::default()));
        } else {
            self.jobs.retry_current();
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
                self.move_cursor_to(self.selection_cursor);
            }
            return;
        }
        if self.is_at_document() {
            self.report_no_action_for_document();
        } else if let Some(Entry::File(file)) = self.browser.current() {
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
            // So that the user sees what was selected.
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
            let path = paths::clean(self.browser.folder().join(path));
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
