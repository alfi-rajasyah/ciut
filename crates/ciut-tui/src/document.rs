//! Shows and edits a Markdown file on a page of its own.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    io,
    path::{Path, PathBuf},
};

use ciut_core::{Error, TextFile};
use opentui::{prelude::*, widget::MarkdownColors};

use crate::{
    browser,
    line_edit::command_key,
    model::Notice,
    text::Text as Texts,
    view::{Styles, app_theme, clean},
};

/// Much longer than most documents. With more, the page takes seconds to open.
const MAX_BYTES: u64 = 300_000;
/// Longer lines are hard to read.
const MAX_WIDTH: u32 = 100;
/// Lines that Page Up and Page Down move in the editor.
const PAGE: usize = 15;

pub enum Problem {
    TooLarge,
    System(io::Error),
}

pub fn read(path: &Path) -> Result<TextFile, Problem> {
    match TextFile::open(path, MAX_BYTES) {
        Ok(Some(file)) => Ok(file),
        Ok(None) => Err(Problem::TooLarge),
        Err(error) => Err(Problem::System(error)),
    }
}

/// What to do once the changes are saved or dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Close,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Question {
    Unsaved(Leave),
    ChangedOutside(Option<Leave>),
}

/// What the page cannot do itself.
#[derive(Debug)]
pub enum Step {
    /// The widget with the focus gets the key.
    Pass,
    Stay,
    CannotEdit,
    Leave(Leave),
    /// Open the file in another program.
    View,
    /// Save this text on another thread and answer with [`Page::saved`].
    Save {
        file: TextFile,
        text: String,
        overwrite: bool,
    },
    /// Read the file and answer with [`Page::reloaded`].
    Reload,
}

/// The page with a document. It covers the whole screen.
pub struct Page {
    file: RefCell<TextFile>,
    view: View,
    frame: View,
    pub reader: ScrollBox,
    markdown: Markdown,
    pub editor: Textarea,
    hints: Text,
    styles: Styles,
    texts: &'static Texts,
    editing: Cell<bool>,
    /// The editor has the text. Before the first edit it is empty.
    has_draft: Cell<bool>,
    question: Cell<Option<Question>>,
    /// A thread saves or reads the file.
    is_busy: Cell<bool>,
    /// Leave when the thread has saved the file.
    leave: Cell<Option<Leave>>,
}

impl Page {
    pub fn new(app: &App, file: TextFile, texts: &'static Texts, theme: ciut_core::Theme) -> Self {
        let (styles, colors) = (Styles::new(theme), app_theme(theme));
        let parts = if theme == ciut_core::Theme::NoColor {
            let (text, code_bg) = (colors.foreground, colors.background);
            MarkdownColors {
                text,
                heading: text,
                emphasis: text,
                code: text,
                code_bg,
                link: text,
                quote: text,
                marker: text,
                rule: text,
            }
        } else {
            MarkdownColors {
                // The default is for a dark background only.
                code: colors.accent,
                ..MarkdownColors::from_theme(&colors)
            }
        };
        let markdown = Markdown::new(app)
            .colors(parts)
            .max_width(MAX_WIDTH)
            .set_markdown(prepare(file.text()));
        let reader = ScrollBox::new(app)
            .content_padding(1)
            .grow(1.0)
            .bind("space", ScrollAction::PageDown);
        reader.add(&markdown);
        let editor = Textarea::new(app)
            .colors(colors.foreground, colors.background)
            .focused_colors(colors.foreground, colors.background)
            .max_length(MAX_BYTES as usize)
            // As in most editors, instead of the start and end of the text.
            .bind("home", EditorAction::VisualLineHome)
            .bind("end", EditorAction::VisualLineEnd)
            .bind("shift+home", EditorAction::SelectVisualLineHome)
            .bind("shift+end", EditorAction::SelectVisualLineEnd)
            .bind("ctrl+home", EditorAction::BufferHome)
            .bind("ctrl+end", EditorAction::BufferEnd)
            .bind("ctrl+z", EditorAction::Undo)
            .bind("ctrl+y", EditorAction::Redo)
            .min_height(0)
            .grow(1.0)
            .visible(false);
        let frame = View::new(app)
            .column()
            .border(BorderStyle::Single)
            .border_color(colors.border)
            .title_color(colors.foreground)
            .min_height(0)
            .grow(1.0)
            .child(&reader)
            .child(&editor);
        let hints = Text::new(app, "")
            .wrap(WrapMode::None)
            .height(1)
            .shrink(0.0)
            .selectable(false);
        let page = Self {
            view: View::new(app)
                .column()
                .grow(1.0)
                .child(&frame)
                .child(&hints),
            file: file.into(),
            frame,
            reader,
            markdown,
            editor,
            hints,
            styles,
            texts,
            editing: Cell::new(false),
            has_draft: Cell::new(false),
            question: Cell::new(None),
            is_busy: Cell::new(false),
            leave: Cell::new(None),
        };
        page.refresh();
        page
    }

    pub fn path(&self) -> PathBuf {
        self.file.borrow().path().to_owned()
    }

    /// Covers the screen and takes the keyboard.
    pub fn open(&self, app: &App) {
        app.root().add(&self.view);
        self.reader.focus();
    }

    pub fn close(&self) {
        self.view.detach();
    }

    /// Runs before the widget with the focus gets the key.
    pub fn key(&self, key: &KeyEvent) -> Step {
        let step = self.step(key);
        self.refresh();
        if matches!(step, Step::CannotEdit) {
            self.show_text(self.texts.cannot_edit, self.styles.bad);
        }
        step
    }

    fn step(&self, key: &KeyEvent) -> Step {
        let quits = key.matches("ctrl+c");
        if self.is_busy.get() {
            // The second time, do not wait for a drive that does not answer.
            if quits && self.leave.get() == Some(Leave::Quit) {
                return Step::Leave(Leave::Quit);
            }
            if quits {
                self.leave.set(Some(Leave::Quit));
            }
            return Step::Stay;
        }
        if let Some(question) = self.question.get() {
            return self.answer(question, command_key(key));
        }
        if quits {
            return self.request(Leave::Quit);
        }
        if key.matches("ctrl+s") {
            return if self.is_unsaved() {
                self.save(false, None)
            } else {
                Step::Stay
            };
        }
        if self.editing.get() {
            match key.code {
                KeyCode::Escape => self.show_reader(),
                // Not a tab character, which starts a code block in Markdown.
                KeyCode::Tab => {
                    self.editor.insert("    ");
                }
                KeyCode::BackTab => {}
                KeyCode::PageUp => self.move_lines(EditorAction::MoveUp),
                KeyCode::PageDown => self.move_lines(EditorAction::MoveDown),
                _ => return Step::Pass,
            }
            return Step::Stay;
        }
        match command_key(key) {
            KeyCode::Escape | KeyCode::Char('q') => self.request(Leave::Close),
            KeyCode::Char('e') if self.edit() => Step::Stay,
            KeyCode::Char('e') => Step::CannotEdit,
            KeyCode::Char('v') => Step::View,
            _ => Step::Pass,
        }
    }

    fn move_lines(&self, action: EditorAction) {
        for _ in 0..PAGE {
            self.editor.perform(action);
        }
    }

    fn answer(&self, question: Question, code: KeyCode) -> Step {
        let step = match (question, code) {
            (Question::Unsaved(leave), KeyCode::Char('y')) => self.save(false, Some(leave)),
            (Question::Unsaved(leave), KeyCode::Char('n')) => Step::Leave(leave),
            (Question::ChangedOutside(leave), KeyCode::Char('o')) => self.save(true, leave),
            (Question::ChangedOutside(_), KeyCode::Char('d')) => {
                self.is_busy.set(true);
                Step::Reload
            }
            (_, KeyCode::Escape) => Step::Stay,
            // Another key does not answer the question.
            _ => return Step::Stay,
        };
        self.question.set(None);
        step
    }

    fn request(&self, leave: Leave) -> Step {
        if self.is_unsaved() {
            self.question.set(Some(Question::Unsaved(leave)));
            Step::Stay
        } else {
            Step::Leave(leave)
        }
    }

    fn save(&self, overwrite: bool, leave: Option<Leave>) -> Step {
        self.is_busy.set(true);
        self.leave.set(leave);
        Step::Save {
            file: self.file.borrow().clone(),
            text: self.editor.text(),
            overwrite,
        }
    }

    /// Whether a pasted text goes to the editor. It must not answer a question.
    pub fn takes_paste(&self) -> bool {
        self.editing.get() && self.question.get().is_none() && !self.is_busy.get()
    }

    pub fn is_unsaved(&self) -> bool {
        self.has_draft.get() && self.editor.text() != self.file.borrow().text()
    }

    /// `false` if the editor would damage the file.
    fn edit(&self) -> bool {
        let file = self.file.borrow();
        if !self.has_draft.get() {
            self.editor.set_text(file.text()).set_cursor_offset(0);
            // The editor must not change anything by itself.
            if !file.is_utf8() || self.editor.text() != file.text() {
                self.editor.set_text("");
                return false;
            }
            self.has_draft.set(true);
        }
        self.editing.set(true);
        self.reader.visible(false);
        self.editor.visible(true).focus();
        true
    }

    fn show_reader(&self) {
        if self.has_draft.get() {
            self.markdown.set_markdown(prepare(&self.editor.text()));
        }
        self.editing.set(false);
        self.editor.visible(false);
        self.reader.visible(true).focus();
    }

    /// The thread has saved the file, or not.
    pub fn saved(&self, result: Result<TextFile, Error>) -> Step {
        self.is_busy.set(false);
        let leave = self.leave.take();
        match result {
            Ok(file) => {
                self.file.replace(file);
                self.refresh();
                match leave {
                    Some(leave) => return Step::Leave(leave),
                    None => self.show_text(self.texts.document_saved, self.styles.good),
                }
            }
            Err(Error::InputChanged) => {
                self.question.set(Some(Question::ChangedOutside(leave)));
                self.refresh();
            }
            Err(error) => {
                self.refresh();
                let text = format!("{}: {error}", self.texts.cannot_save);
                self.show_text(&text, self.styles.bad);
            }
        }
        Step::Stay
    }

    /// The thread has read the file again, or not.
    pub fn reloaded(&self, file: Option<TextFile>) -> Step {
        self.is_busy.set(false);
        let leave = self.leave.take();
        if let Some(file) = file {
            self.has_draft.set(false);
            self.markdown.set_markdown(prepare(file.text()));
            self.file.replace(file);
            self.show_reader();
        }
        self.refresh();
        leave.map_or(Step::Stay, |leave| self.request(leave))
    }

    /// Whether [`Self::reloaded`] or [`Self::saved`] must follow.
    pub fn is_busy(&self) -> bool {
        self.is_busy.get()
    }

    /// Shows the name and the keys, or the question.
    pub fn refresh(&self) {
        let name = clean(&browser::name(self.file.borrow().path()));
        let title = if self.is_unsaved() {
            format!(" {name} ({}) ", self.texts.not_saved)
        } else {
            format!(" {name} ")
        };
        self.frame.title(title);
        let (question, keys) = match self.question.get() {
            _ if self.is_busy.get() => (self.texts.please_wait, &[][..]),
            Some(Question::Unsaved(_)) => (self.texts.save_changes, self.texts.keys_unsaved),
            Some(Question::ChangedOutside(_)) => {
                (self.texts.changed_outside, self.texts.keys_changed_outside)
            }
            None if self.editing.get() => ("", self.texts.keys_editing),
            None => ("", self.texts.keys_reading),
        };
        let mut spans = vec![Span::raw(" ")];
        if !question.is_empty() {
            spans.push(Span::styled(format!("{question}   "), self.styles.bad));
        }
        for (key, does) in keys {
            spans.push(Span::styled(*key, self.styles.strong));
            spans.push(Span::styled(format!(" {does}   "), self.styles.muted));
        }
        self.hints.set_text(spans);
    }

    /// Shows the notice instead of the keys until the next key.
    pub fn show_notice(&self, notice: &Notice) {
        // A question must stay visible.
        if self.question.get().is_none() {
            let style = if notice.is_error {
                self.styles.bad
            } else {
                self.styles.good
            };
            self.show_text(&notice.text, style);
        }
    }

    fn show_text(&self, text: &str, style: Style) {
        self.hints
            .set_text(Span::styled(format!(" {}", clean(text)), style));
    }
}

/// The text without characters that could change the terminal, and with its metadata as code.
fn prepare(text: &str) -> String {
    let lines: Vec<Cow<'_, str>> = text
        .split('\n')
        .map(|line| {
            let parts: Vec<_> = line.split('\t').map(clean).collect();
            parts.join("\t").into()
        })
        .collect();
    let end = lines.iter().skip(1).position(|line| line == "---");
    match end {
        // Without the fence, Markdown shows it as one large heading.
        Some(end) if lines[0] == "---" => {
            let (metadata, rest) = (&lines[1..=end], &lines[end + 2..]);
            format!("```yaml\n{}\n```\n{}", metadata.join("\n"), rest.join("\n"))
        }
        _ => lines.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_the_text() {
        assert_eq!(prepare("# A\n\tb\x1b[2J"), "# A\n\tb?[2J");
        assert_eq!(
            prepare("---\ntitle: A\n---\n# A\n---\n"),
            "```yaml\ntitle: A\n```\n# A\n---\n"
        );
        for text in ["", "---", "---\nno end", "a\n---\nb\n---"] {
            assert_eq!(prepare(text), text);
        }
    }

    #[test]
    fn reads_only_documents_of_a_normal_size() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        std::fs::write(&path, b"caf\xe9").unwrap();
        assert_eq!(read(&path).ok().unwrap().text(), "caf\u{fffd}");
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert!(matches!(read(&path), Err(Problem::TooLarge)));
        assert!(matches!(read(folder.path()), Err(Problem::System(_))));
    }
}
