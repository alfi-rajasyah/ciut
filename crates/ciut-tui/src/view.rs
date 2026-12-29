//! Draws the model.

use std::cell::Cell;

use ciut_core::format_size;
use opentui::prelude::*;

use crate::{
    browser::{self, Entry, File},
    layout::{Area, Layout, scroll},
    line_edit::LineEdit,
    model::{Model, Overlay},
    text::Key,
};

/// Styles by meaning. Without color, only bold, dim, and inverse text separate the parts.
#[derive(Clone, Copy)]
pub struct Styles {
    pub base: Style,
    pub muted: Style,
    pub strong: Style,
    pub border: Style,
    pub cursor: Style,
    pub marked: Style,
    pub good: Style,
    pub bad: Style,
    /// Behind an overlay. `None` keeps the background of the terminal.
    pub panel: Color,
}

impl Styles {
    pub fn new(theme: &Theme) -> Self {
        let base = Style::new().fg(theme.foreground);
        Self {
            base,
            muted: Style::new().fg(theme.muted),
            strong: base.bold(),
            border: Style::new().fg(theme.border),
            cursor: Style::new().fg(theme.highlight_fg).bg(theme.highlight_bg),
            marked: Style::new().fg(theme.accent).bold(),
            good: Style::new().fg(theme.success),
            bad: Style::new().fg(theme.error).bold(),
            panel: theme.background,
        }
    }

    pub fn without_color() -> Self {
        let base = Style::new().fg(Color::DEFAULT_FOREGROUND);
        Self {
            base,
            muted: base.dim(),
            strong: base.bold(),
            border: base.dim(),
            cursor: base.inverse(),
            marked: base.bold(),
            good: base,
            bad: base.bold(),
            panel: Color::DEFAULT_BACKGROUND,
        }
    }
}

/// The only widget. It draws the whole screen, so all state lives in one place.
pub struct Screen {
    pub model: Model,
    pub styles: Styles,
    layout: Cell<Option<Layout>>,
    top: Cell<usize>,
}

impl Screen {
    pub fn new(model: Model, styles: Styles) -> Self {
        Self {
            model,
            styles,
            layout: Cell::default(),
            top: Cell::default(),
        }
    }

    fn frame(&self, painter: &mut Painter<'_>, layout: &Layout) {
        let style = self.styles.border;
        let (right, bottom) = (layout.width as i32 - 1, layout.height as i32 - 2);
        let middle = layout.actions.x - 1;
        let line = "─".repeat(layout.width as usize - 2);
        for y in [0, bottom] {
            painter.text(1, y, &line, style);
        }
        for y in 1..bottom {
            for x in [0, middle, right] {
                painter.cell(x, y, '│', style);
            }
        }
        for (x, y, corner) in [
            (0, 0, '┌'),
            (middle, 0, '┬'),
            (right, 0, '┐'),
            (0, bottom, '└'),
            (middle, bottom, '┴'),
            (right, bottom, '┘'),
        ] {
            painter.cell(x, y, corner, style);
        }
    }

    /// A title on the border above an area.
    fn title(&self, painter: &mut Painter<'_>, area: Area, title: &str) {
        painter.text(area.x + 1, area.y - 1, title, self.styles.strong);
    }

    fn files(&self, painter: &mut Painter<'_>, layout: &Layout) {
        let (model, area) = (&self.model, layout.files);
        let room = area.width - 4;
        let title = if model.shows_selection {
            model.text.selected_files.to_owned()
        } else {
            let folder = clean(&model.browser.folder().to_string_lossy());
            keep_end(painter, &folder, room)
        };
        self.title(painter, area, &format!(" {title} "));

        let rows = area.height as usize;
        let cursor = model.list_cursor();
        let top = scroll(self.top.get(), cursor, rows, model.list_len());
        self.top.set(top);
        if model.shows_selection {
            for (index, file) in model.selection.iter().enumerate().skip(top).take(rows) {
                let row = Row {
                    mark: true,
                    name: file.name(),
                    detail: format_size(file.bytes),
                };
                self.row(painter, area, index - top, index == cursor, &row);
            }
        } else {
            for (index, entry) in model.browser.entries().enumerate().skip(top).take(rows) {
                let row = self.entry_row(entry);
                self.row(painter, area, index - top, index == cursor, &row);
            }
        }

        let is_empty = if model.shows_selection {
            model
                .selection
                .is_empty()
                .then_some(model.text.nothing_selected)
        } else {
            let has_entries = model
                .browser
                .entries()
                .any(|entry| !matches!(entry, Entry::Parent));
            (!has_entries).then_some(model.text.empty_folder)
        };
        if let Some(message) = is_empty {
            painter.text(area.x + 3, area.y + 2, message, self.styles.muted);
        }
    }

    fn entry_row(&self, entry: &Entry) -> Row {
        let folder = |name| Row {
            mark: false,
            name,
            detail: String::new(),
        };
        match entry {
            Entry::Parent => folder(format!("../  {}", self.model.text.parent_folder)),
            Entry::Folder(path) => folder(format!("{}/", browser::name(path))),
            Entry::File(file) => self.file_row(file),
        }
    }

    fn file_row(&self, file: &File) -> Row {
        Row {
            mark: self.model.is_selected(file),
            name: file.name(),
            detail: format_size(file.bytes),
        }
    }

    fn row(&self, painter: &mut Painter<'_>, area: Area, line: usize, cursor: bool, row: &Row) {
        let y = area.y + line as i32;
        let mut style = if row.mark {
            self.styles.marked
        } else {
            self.styles.base
        };
        let mut detail_style = self.styles.muted;
        if cursor {
            (style, detail_style) = (self.styles.cursor, self.styles.cursor);
            painter.text(area.x, y, &" ".repeat(area.width as usize), style);
        }
        if row.mark {
            painter.text(area.x + 1, y, "x", style);
        }
        let detail = painter.text_width(&row.detail);
        let room = area.width - 3 - detail - if detail > 0 { 3 } else { 1 };
        let name = keep_ends(painter, &clean(&row.name), room);
        painter.text(area.x + 3, y, &name, style);
        let x = area.x + (area.width - detail) as i32 - 1;
        painter.text(x, y, &row.detail, detail_style);
    }

    fn summary(&self, painter: &mut Painter<'_>, area: Area) {
        let model = &self.model;
        let count = model.selection.len();
        let (text, style) = if count == 0 {
            (model.text.nothing_selected.to_owned(), self.styles.muted)
        } else {
            let bytes = format_size(model.selected_bytes());
            let text = format!("{count} {}, {bytes}", model.text.selected);
            (text, self.styles.strong)
        };
        painter.text(area.x + 1, area.y, &text, style);
        if !model.shows_selection {
            let filter = model.filter_name();
            let x = area.x + (area.width - painter.text_width(filter)) as i32 - 1;
            painter.text(x, area.y, filter, self.styles.muted);
        }
    }

    fn hints(&self, painter: &mut Painter<'_>, area: Area) {
        let model = &self.model;
        if let Some(notice) = &model.notice {
            let style = if notice.is_error {
                self.styles.bad
            } else {
                self.styles.good
            };
            let text = keep_ends(painter, &clean(&notice.text), area.width - 2);
            painter.text(area.x + 1, area.y, &text, style);
            return;
        }
        let keys = if model.shows_selection {
            model.text.keys_selected
        } else {
            model.text.keys_folder
        };
        let mut x = area.x + 1;
        for (key, does) in keys {
            painter.text(x, area.y, key, self.styles.strong);
            x += painter.text_width(key) as i32 + 1;
            painter.text(x, area.y, does, self.styles.muted);
            x += painter.text_width(does) as i32 + 3;
        }
    }

    /// Draws an empty box in the middle of the screen and returns its inside.
    fn dialog(
        &self,
        painter: &mut Painter<'_>,
        layout: &Layout,
        title: &str,
        width: u32,
        height: u32,
    ) -> Area {
        let (width, height) = (width.min(layout.width - 4), height.min(layout.height - 2));
        let area = Area {
            x: ((layout.width - width) / 2) as i32,
            y: ((layout.height - height) / 2) as i32,
            width,
            height,
        };
        // Text, because a fill keeps the characters below it.
        let blank = " ".repeat(width as usize);
        for y in 0..height as i32 {
            painter.text(
                area.x,
                area.y + y,
                &blank,
                self.styles.base.bg(self.styles.panel),
            );
        }
        let border = self.styles.border.fg.unwrap_or(Color::DEFAULT_FOREGROUND);
        let spec = opentui::native::BoxSpec {
            border_color: border,
            ..Default::default()
        };
        painter.draw_box(area.x, area.y, width, height, &spec);
        painter.text(
            area.x + 2,
            area.y,
            &format!(" {title} "),
            self.styles.strong,
        );
        Area {
            x: area.x + 2,
            y: area.y + 1,
            width: width - 4,
            height: height - 2,
        }
    }

    fn help(&self, painter: &mut Painter<'_>, layout: &Layout) {
        let (title, keys) = (self.model.text.help_title, self.model.text.help);
        let area = self.dialog(painter, layout, title, 56, keys.len() as u32 + 2);
        for (y, (key, does)) in (area.y..).zip(keys as &[Key]).take(area.height as usize) {
            painter.text(area.x, y, key, self.styles.strong);
            painter.text(area.x + 11, y, does, self.styles.base);
        }
    }

    fn open_path(&self, painter: &mut Painter<'_>, layout: &Layout, line: &LineEdit) {
        let text = self.model.text;
        let area = self.dialog(painter, layout, text.open_title, layout.width - 8, 5);
        painter.text(area.x, area.y, text.open_hint, self.styles.muted);
        self.line_edit(painter, area.x, area.y + 2, area.width, line);
    }

    fn line_edit(&self, painter: &mut Painter<'_>, x: i32, y: i32, width: u32, line: &LineEdit) {
        let (before, after) = line.parts();
        let before = keep_end(painter, before, width - 1);
        let mut after = after.chars();
        let under = after.next().unwrap_or(' ').to_string();
        let caret = x + painter.text_width(&before) as i32;
        painter.clip(x, y, width, 1, |painter| {
            painter.text(x, y, &before, self.styles.base);
            painter.text(caret, y, &under, self.styles.base.inverse());
            let rest = caret + painter.text_width(&under) as i32;
            painter.text(rest, y, after.as_str(), self.styles.base);
        });
    }
}

struct Row {
    mark: bool,
    name: String,
    detail: String,
}

impl Component for Screen {
    fn paint(&self, painter: &mut Painter<'_>) {
        let (width, height) = painter.size();
        let layout = Layout::new(width, height);
        self.layout.set(layout);
        let text = self.model.text;
        let Some(layout) = layout else {
            painter.text(0, 0, text.too_small, self.styles.base);
            return;
        };
        self.frame(painter, &layout);
        self.files(painter, &layout);
        self.summary(painter, layout.summary);
        self.title(painter, layout.actions, &format!(" {} ", text.actions));
        let actions = layout.actions;
        painter.text(actions.x + 1, actions.y, text.no_actions, self.styles.muted);
        self.hints(painter, layout.hints);
        match &self.model.overlay {
            Some(Overlay::Help) => self.help(painter, &layout),
            Some(Overlay::OpenPath(line)) => self.open_path(painter, &layout, line),
            None => {}
        }
    }

    fn key(&mut self, cx: &mut Cx<'_>, key: &KeyEvent) -> bool {
        if key.matches("ctrl+c") || key.matches("ctrl+z") {
            return false;
        }
        self.model.key(key);
        if self.model.quit {
            cx.quit();
        }
        true
    }

    fn paste(&mut self, _: &mut Cx<'_>, text: &str) -> bool {
        self.model.paste(text);
        true
    }

    fn mouse(&mut self, _: &mut Cx<'_>, event: &MouseEvent, (x, y): (i32, i32)) -> bool {
        let Some(layout) = self.layout.get() else {
            return false;
        };
        if self.model.overlay.is_some() {
            return false;
        }
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) if layout.files.contains(x, y) => {
                let line = (y - layout.files.y) as usize;
                self.model.click(self.top.get() + line);
            }
            MouseEventKind::ScrollUp => self.model.move_cursor(-3),
            MouseEventKind::ScrollDown => self.model.move_cursor(3),
            _ => return false,
        }
        true
    }
}

/// Replaces characters that could change the terminal or fake a file extension.
fn clean(text: &str) -> String {
    text.replace(
        |c: char| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        "?",
    )
}

/// Cuts the start of a text that is too wide.
fn keep_end(painter: &Painter<'_>, text: &str, width: u32) -> String {
    if painter.text_width(text) <= width {
        return text.to_owned();
    }
    format!("…{}", tail(painter, text, width.saturating_sub(1)))
}

/// Cuts the middle of a text that is too wide, so the file extension stays visible.
fn keep_ends(painter: &Painter<'_>, text: &str, width: u32) -> String {
    if painter.text_width(text) <= width {
        return text.to_owned();
    }
    let end = tail(painter, text, width / 3);
    let room = width.saturating_sub(painter.text_width(end) + 1);
    let mut start = String::new();
    for c in text.chars() {
        start.push(c);
        if painter.text_width(&start) > room {
            start.pop();
            break;
        }
    }
    format!("{start}…{end}")
}

/// The longest end of a text that fits.
fn tail<'a>(painter: &Painter<'_>, text: &'a str, width: u32) -> &'a str {
    text.char_indices()
        .map(|(index, _)| &text[index..])
        .find(|end| painter.text_width(end) <= width)
        .unwrap_or_default()
}
