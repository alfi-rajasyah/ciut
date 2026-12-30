//! Draws the model.

use std::{cell::Cell, thread, time::Duration};

use ciut_core::{
    Error, Outcome, Preset, Tool, ToolCheck, ToolState,
    download::{AudioFormat, Container, Format, Placement},
    format_size,
};
use opentui::prelude::*;

use crate::{
    browser::{self, Entry, File},
    commands::Command,
    download::{Dialog, Field, Form, Picker},
    jobs::{Item, State, saved_percent},
    layout::{Area, Layout, scroll},
    line_edit::LineEdit,
    model::{Choice, Find, Focus, Model, Overlay, Question},
    params::{Params, Value},
    text::Key,
};

/// Where the values of a dialog start.
const LABELS: i32 = 22;

/// Carries the result of the tool check to the UI thread.
pub struct ToolsChecked(pub Vec<ToolCheck>);

/// The colors of the empty screen behind everything.
pub fn app_theme(theme: ciut_core::Theme) -> Theme {
    match theme {
        ciut_core::Theme::Dark => Theme::dark(),
        ciut_core::Theme::Light => Theme::light(),
        // Not transparent, or a space does not cover the line below it.
        ciut_core::Theme::NoColor => Theme {
            background: Color::DEFAULT_BACKGROUND,
            ..Theme::terminal()
        },
    }
}

/// Styles by meaning. Without color, only bold, dim, and inverse text separate the parts.
#[derive(Clone, Copy)]
pub struct Styles {
    pub base: Style,
    pub muted: Style,
    pub strong: Style,
    /// Title of the panel that has the focus.
    pub focus: Style,
    pub border: Style,
    pub cursor: Style,
    pub marked: Style,
    pub good: Style,
    pub bad: Style,
    /// Behind an overlay. `None` keeps the background of the terminal.
    pub panel: Color,
}

impl Styles {
    pub fn new(theme: ciut_core::Theme) -> Self {
        if theme == ciut_core::Theme::NoColor {
            return Self::without_color();
        }
        let theme = app_theme(theme);
        let base = Style::new().fg(theme.foreground);
        Self {
            base,
            muted: Style::new().fg(theme.muted),
            strong: base.bold(),
            focus: Style::new().fg(theme.background).bg(theme.focus).bold(),
            border: Style::new().fg(theme.border),
            cursor: Style::new().fg(theme.highlight_fg).bg(theme.highlight_bg),
            marked: Style::new().fg(theme.accent).bold(),
            good: Style::new().fg(theme.success),
            bad: Style::new().fg(theme.error).bold(),
            panel: theme.background,
        }
    }

    fn without_color() -> Self {
        let base = Style::new().fg(Color::DEFAULT_FOREGROUND);
        Self {
            base,
            muted: base.dim(),
            strong: base.bold(),
            focus: base.bold().inverse(),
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
    styles: Styles,
    layout: Cell<Option<Layout>>,
    /// First visible row of the file list and of the queue.
    top: Cell<usize>,
    queue_top: Cell<usize>,
}

impl Screen {
    pub fn new(model: Model) -> Self {
        Self {
            styles: Styles::new(model.theme),
            model,
            layout: Cell::default(),
            top: Cell::default(),
            queue_top: Cell::default(),
        }
    }

    fn frame(&self, painter: &mut Painter<'_>, layout: &Layout) {
        let style = self.styles.border;
        let (right, bottom) = (layout.width as i32 - 1, layout.height as i32 - 2);
        let middle = layout.actions.x - 1;
        let (options, queue) = (layout.options.y - 1, layout.queue.y - 1);
        let line = "─".repeat(layout.width as usize - 2);
        for y in [0, queue, bottom] {
            painter.text(1, y, &line, style);
        }
        painter.text(
            middle + 1,
            options,
            &"─".repeat(layout.options.width as usize),
            style,
        );
        for y in 1..bottom {
            painter.cell(0, y, '│', style);
            painter.cell(right, y, '│', style);
            if y < queue {
                painter.cell(middle, y, '│', style);
            }
        }
        for (x, y, corner) in [
            (0, 0, '┌'),
            (middle, 0, '┬'),
            (right, 0, '┐'),
            (middle, options, '├'),
            (right, options, '┤'),
            (0, queue, '├'),
            (middle, queue, '┴'),
            (right, queue, '┤'),
            (0, bottom, '└'),
            (right, bottom, '┘'),
        ] {
            painter.cell(x, y, corner, style);
        }
    }

    /// A title on the border above an area.
    fn title(&self, painter: &mut Painter<'_>, area: Area, title: &str, panel: Focus) {
        let style = if self.model.focus == panel {
            self.styles.focus
        } else {
            self.styles.strong
        };
        painter.text(area.x + 1, area.y - 1, &format!(" {title} "), style);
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
        self.title(painter, area, &title, Focus::Files);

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
                self.row(
                    painter,
                    area,
                    index - top,
                    index == cursor,
                    &row,
                    Focus::Files,
                );
            }
        } else {
            for (index, entry) in model.browser.entries().enumerate().skip(top).take(rows) {
                let row = self.entry_row(entry);
                self.row(
                    painter,
                    area,
                    index - top,
                    index == cursor,
                    &row,
                    Focus::Files,
                );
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
        match entry {
            Entry::Parent => Row::text(format!("../  {}", self.model.text.parent_folder)),
            Entry::Folder(path) => Row::text(format!("{}/", browser::name(path))),
            Entry::File(file) => self.file_row(file),
            Entry::Document { path, bytes } => Row {
                mark: false,
                name: browser::name(path),
                detail: format_size(*bytes),
            },
        }
    }

    fn file_row(&self, file: &File) -> Row {
        Row {
            mark: self.model.is_selected(file),
            name: file.name(),
            detail: format_size(file.bytes),
        }
    }

    /// Draws one line of a panel. The line at the cursor stands out if the panel has the focus.
    fn row(
        &self,
        painter: &mut Painter<'_>,
        area: Area,
        line: usize,
        at_cursor: bool,
        row: &Row,
        panel: Focus,
    ) {
        let y = area.y + line as i32;
        let mut style = if row.mark {
            self.styles.marked
        } else {
            self.styles.base
        };
        let mut detail_style = self.styles.muted;
        if at_cursor && self.model.focus == panel {
            (style, detail_style) = (self.styles.cursor, self.styles.cursor);
            painter.text(area.x, y, &" ".repeat(area.width as usize), style);
        } else if at_cursor {
            painter.text(area.x, y, ">", self.styles.muted);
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

    fn actions(&self, painter: &mut Painter<'_>, area: Area) {
        let model = &self.model;
        self.title(painter, area, model.text.actions, Focus::Actions);
        let targets = model.targets();
        let choices = model.choices();
        if choices.is_empty() {
            let message = if targets.is_empty() {
                model.text.select_first
            } else {
                model.text.no_actions
            };
            painter.text(area.x + 1, area.y, message, self.styles.muted);
        }
        let cursor = model.action_cursor.min(choices.len().saturating_sub(1));
        let rows = area.height as usize;
        let top = scroll(0, cursor, rows, choices.len());
        for (index, choice) in choices.iter().enumerate().skip(top).take(rows) {
            let row = match *choice {
                Choice::Action(action) => Row::text(action.name(model.text)),
                Choice::Saved(index) => Row {
                    detail: "preset".into(),
                    ..Row::text(&model.saved[index].name)
                },
            };
            self.row(
                painter,
                area,
                index - top,
                index == cursor,
                &row,
                Focus::Actions,
            );
        }
    }

    fn options(&self, painter: &mut Painter<'_>, area: Area) {
        let model = &self.model;
        self.title(painter, area, model.text.options, Focus::Options);
        let presets = Preset::ALL
            .iter()
            .zip(model.text.presets)
            .map(|(preset, name)| {
                let mark = if *preset == model.options.preset {
                    'o'
                } else {
                    ' '
                };
                format!("({mark}) {name}")
            });
        let mark = if model.options.in_place { 'x' } else { ' ' };
        let in_place = format!("[{mark}] {}", model.text.replace_originals);
        for (index, label) in presets.chain([in_place]).enumerate() {
            let y = area.y + index as i32;
            let has_cursor = model.focus == Focus::Options && model.option_cursor == index;
            let style = if has_cursor {
                painter.text(
                    area.x,
                    y,
                    &" ".repeat(area.width as usize),
                    self.styles.cursor,
                );
                self.styles.cursor
            } else {
                self.styles.base
            };
            painter.text(area.x + 1, y, &label, style);
        }
        let destination = match &model.options.output_dir {
            Some(folder) => {
                let label = model.text.saves_to;
                let room = area.width - painter.text_width(label) - 3;
                let folder = keep_end(painter, &clean(&folder.to_string_lossy()), room);
                format!("{label} {folder}")
            }
            None => model.text.saves_beside.to_owned(),
        };
        let y = area.y + Preset::ALL.len() as i32 + 1;
        painter.text(area.x + 1, y, &destination, self.styles.muted);
    }

    fn queue(&self, painter: &mut Painter<'_>, area: Area) {
        let model = &self.model;
        let jobs = &model.jobs;
        self.title(painter, area, model.text.queue, Focus::Queue);
        if jobs.items.is_empty() {
            painter.text(
                area.x + 1,
                area.y,
                model.text.queue_empty,
                self.styles.muted,
            );
            return;
        }

        let (count, totals) = (jobs.items.len(), jobs.totals());
        let mut summary = format!(" {}/{count} {}", count - jobs.active(), model.text.finished);
        if totals.failed > 0 {
            summary.push_str(&format!(", {} {}", totals.failed, model.text.failed));
        }
        if totals.input_bytes > 0 {
            let sizes = self.sizes(totals.input_bytes, totals.output_bytes);
            summary.push_str(&format!(", {sizes}"));
        }
        summary.push(' ');
        let x = area.x + (area.width - painter.text_width(&summary)) as i32 - 1;
        painter.text(x, area.y - 1, &summary, self.styles.strong);

        let rows = area.height as usize;
        let top = scroll(self.queue_top.get(), jobs.cursor, rows, count);
        self.queue_top.set(top);
        let names = area.width * 2 / 5;
        for (index, item) in jobs.items.iter().enumerate().skip(top).take(rows) {
            let y = area.y + (index - top) as i32;
            let (state, mut style) = self.state(item);
            let mut name_style = self.styles.base;
            if index == jobs.cursor && model.focus == Focus::Queue {
                (style, name_style) = (self.styles.cursor, self.styles.cursor);
                painter.text(area.x, y, &" ".repeat(area.width as usize), style);
            }
            let name = keep_ends(painter, &clean(&item.name), names - 2);
            painter.text(area.x + 1, y, &name, name_style);
            let warning = if item.warnings.is_empty() { "" } else { "! " };
            let state = keep_start(
                painter,
                &format!("{warning}{}", clean(&state)),
                area.width - names - 2,
            );
            painter.text(area.x + names as i32, y, &state, style);
        }
    }

    fn sizes(&self, input: u64, output: u64) -> String {
        format!(
            "{} -> {}, {:.0}% {}",
            format_size(input),
            format_size(output),
            saved_percent(input, output),
            self.model.text.saved,
        )
    }

    /// The state of a job in one line.
    fn state(&self, item: &Item) -> (String, Style) {
        let text = self.model.text;
        match &item.state {
            State::Waiting => (text.waiting.into(), self.styles.muted),
            State::Running { percent, speed } => {
                const WIDTH: usize = 20;
                let filled = usize::from(*percent) * WIDTH / 100;
                let (done, left) = ("#".repeat(filled), ".".repeat(WIDTH - filled));
                let speed = speed.map(|speed| format!("  {}/s", format_size(speed)));
                let speed = speed.unwrap_or_default();
                (
                    format!("[{done}{left}] {percent:>3}%{speed}"),
                    self.styles.base,
                )
            }
            State::Finished(Outcome::Done(report)) => {
                let sizes = if item.is_compression() {
                    self.sizes(report.input_bytes, report.output_bytes())
                } else {
                    let name = match report.outputs.as_slice() {
                        [output] => browser::name(&output.path),
                        outputs => format!("{} {}", outputs.len(), text.files),
                    };
                    format!("{name}, {}", format_size(report.output_bytes()))
                };
                (format!("{}  {sizes}", text.done), self.styles.good)
            }
            State::Finished(Outcome::NotSmaller { .. }) => {
                (text.not_smaller.into(), self.styles.muted)
            }
            State::Finished(Outcome::Cancelled) => (text.cancelled.into(), self.styles.muted),
            State::Finished(Outcome::Failed(error)) => {
                let reason = (text.error)(error);
                (format!("{}: {reason}", text.failed), self.styles.bad)
            }
        }
    }

    fn details(&self, painter: &mut Painter<'_>, layout: &Layout) {
        let (model, text) = (&self.model, self.model.text);
        let Some(item) = model.jobs.current() else {
            return;
        };
        let (state, style) = self.state(item);
        let mut parts = vec![(state, style)];
        if let State::Finished(Outcome::Done(report)) = &item.state {
            for output in &report.outputs {
                let path = output.path.display();
                parts.push((format!("{}: {path}", text.saved_as), self.styles.base));
            }
        }
        for warning in &item.warnings {
            let warning = (text.warning_text)(warning);
            parts.push((format!("{}: {warning}", text.warning), self.styles.base));
        }
        let width = layout.width - 8;
        let lines: Vec<(String, Style)> = parts
            .iter()
            .flat_map(|(part, style)| {
                let lines = wrap(painter, &clean(part), width - 4);
                lines.into_iter().map(|line| (line, *style))
            })
            .collect();
        let title = keep_ends(painter, &clean(&item.name), width - 6);
        let area = self.dialog(painter, layout, &title, width, lines.len() as u32 + 2);
        for (y, (line, style)) in (area.y..).zip(&lines).take(area.height as usize) {
            painter.text(area.x, y, line, *style);
        }
    }

    fn confirm(&self, painter: &mut Painter<'_>, layout: &Layout, question: &Question) {
        let text = self.model.text;
        let (question, detail) = match question {
            Question::ReplaceOriginals(..) => (text.confirm_replace, text.confirm_replace_detail),
            Question::DeletePreset(preset) => (text.confirm_delete_preset, preset.name.as_str()),
            Question::Quit => (text.confirm_quit, text.confirm_quit_detail),
        };
        let area = self.dialog(painter, layout, question, 50, 5);
        let detail = keep_ends(painter, &clean(detail), area.width);
        painter.text(area.x, area.y, &detail, self.styles.base);
        self.keys(painter, area.x, area.y + 2, text.keys_confirm);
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
        let keys = match model.focus {
            Focus::Files if model.shows_selection => model.text.keys_selected,
            Focus::Files if model.enter_opens_folder() => model.text.keys_folder,
            Focus::Files => model.text.keys_file,
            Focus::Actions if model.current_saved().is_some() => model.text.keys_saved,
            Focus::Actions => model.text.keys_actions,
            Focus::Options => model.text.keys_options,
            Focus::Queue if model.jobs.current().is_some_and(Item::needs_password) => {
                model.text.keys_password_needed
            }
            Focus::Queue if model.jobs.current().is_some_and(Item::can_retry) => {
                model.text.keys_retry
            }
            Focus::Queue if model.viewable().is_some() => model.text.keys_done,
            Focus::Queue => model.text.keys_queue,
        };
        self.keys(painter, area.x + 1, area.y, keys);
    }

    fn keys(&self, painter: &mut Painter<'_>, mut x: i32, y: i32, keys: &[Key]) {
        for (key, does) in keys {
            painter.text(x, y, key, self.styles.strong);
            x += painter.text_width(key) as i32 + 1;
            painter.text(x, y, does, self.styles.muted);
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

    fn password(&self, painter: &mut Painter<'_>, layout: &Layout, line: &LineEdit) {
        let text = self.model.text;
        let area = self.dialog(painter, layout, text.password_title, 50, 5);
        self.line_edit(painter, area.x, area.y, area.width, &line.masked());
        self.keys(painter, area.x, area.y + 2, text.keys_password);
    }

    fn find(&self, painter: &mut Painter<'_>, layout: &Layout, find: &Find) {
        const ROWS: u32 = 10;
        let text = self.model.text;
        let area = self.dialog(painter, layout, text.find_title, 56, ROWS + 6);
        self.line_edit(painter, area.x, area.y, area.width, &find.query);
        let list = Area {
            y: area.y + 2,
            height: area.height - 4,
            ..area
        };
        let commands = Command::find(find.query.text(), text, &self.model.saved);
        if commands.is_empty() {
            painter.text(list.x, list.y, text.no_command, self.styles.muted);
        }
        let rows = list.height as usize;
        let top = scroll(0, find.cursor, rows, commands.len());
        for (index, command) in commands.iter().enumerate().skip(top).take(rows) {
            let y = list.y + (index - top) as i32;
            let mut style = self.styles.base;
            if index == find.cursor {
                style = self.styles.cursor;
                painter.text(list.x, y, &" ".repeat(list.width as usize), style);
            }
            painter.text(
                list.x + 1,
                y,
                &clean(&command.name(text, &self.model.saved)),
                style,
            );
        }
        let y = area.y + area.height as i32 - 1;
        self.keys(painter, area.x, y, text.keys_find);
    }

    fn doctor(&self, painter: &mut Painter<'_>, layout: &Layout, checks: Option<&[ToolCheck]>) {
        let text = self.model.text;
        let area = self.dialog(painter, layout, text.doctor_title, 64, 10);
        let Some(checks) = checks else {
            painter.text(area.x, area.y, text.doctor_checking, self.styles.muted);
            return;
        };
        for (y, check) in (area.y..).step_by(3).zip(checks) {
            let needed = match check.tool {
                Tool::Ffmpeg => text.needs_ffmpeg,
                Tool::YtDlp => text.needs_yt_dlp,
                Tool::Deno => text.needs_deno,
            };
            let (state, style, hint) = match &check.state {
                ToolState::Ready { version } => (version.clone(), self.styles.good, None),
                ToolState::TooOld { version } => (
                    format!("{version}, {}", text.doctor_too_old),
                    self.styles.bad,
                    Some(check.tool.install_hint()),
                ),
                ToolState::Missing => (
                    text.doctor_not_installed.to_owned(),
                    self.styles.bad,
                    Some(check.tool.install_hint()),
                ),
            };
            painter.text(area.x, y, check.tool.name(), self.styles.strong);
            painter.text(area.x + 8, y, needed, self.styles.muted);
            let state = keep_start(painter, &state, area.width / 2 - 4);
            let x = area.x + (area.width - painter.text_width(&state)) as i32;
            painter.text(x, y, &state, style);
            if let Some(hint) = hint {
                painter.text(area.x + 2, y + 1, hint, self.styles.base);
            }
        }
    }

    fn download(&self, painter: &mut Painter<'_>, layout: &Layout, dialog: &Dialog) {
        match dialog {
            Dialog::Address { line, problem } => {
                self.address(painter, layout, line, problem.as_ref());
            }
            Dialog::LookingUp { line, .. } => {
                let text = &self.model.text.download;
                let area = self.dialog(painter, layout, text.title, layout.width - 8, 7);
                let address = keep_start(painter, line.text(), area.width);
                painter.text(area.x, area.y, &address, self.styles.base);
                painter.text(area.x, area.y + 2, text.looking_up, self.styles.muted);
                self.keys(painter, area.x, area.y + 4, text.keys_looking_up);
            }
            Dialog::Pick(picker) => self.pick(painter, layout, picker),
            Dialog::Choose(form) => self.form(painter, layout, form),
        }
    }

    fn address(
        &self,
        painter: &mut Painter<'_>,
        layout: &Layout,
        line: &LineEdit,
        problem: Option<&Error>,
    ) {
        let text = self.model.text;
        let width = layout.width - 8;
        let (message, style) = match problem {
            Some(error) => ((text.error)(error), self.styles.bad),
            None if !self.model.reminder_seen => {
                (text.download.reminder.to_owned(), self.styles.strong)
            }
            None => (String::new(), self.styles.base),
        };
        let mut lines: Vec<String> = message
            .lines()
            .flat_map(|part| wrap(painter, &clean(part), width - 4))
            .collect();
        lines.truncate(layout.height as usize - 10);
        let below = if lines.is_empty() {
            0
        } else {
            lines.len() as i32 + 1
        };
        let area = self.dialog(
            painter,
            layout,
            text.download.title,
            width,
            below as u32 + 7,
        );
        painter.text(area.x, area.y, text.download.hint, self.styles.muted);
        self.line_edit(painter, area.x, area.y + 2, area.width, line);
        for (y, line) in (area.y + 4..).zip(&lines) {
            painter.text(area.x, y, line, style);
        }
        let y = area.y + area.height as i32 - 1;
        self.keys(painter, area.x, y, text.download.keys_address);
    }

    fn pick(&self, painter: &mut Painter<'_>, layout: &Layout, picker: &Picker) {
        let text = &self.model.text.download;
        let (width, len) = (layout.width - 8, picker.entries.len());
        let title = keep_start(painter, &clean(&picker.title), width - 6);
        let height = (len as u32).saturating_add(6).min(layout.height - 4);
        let area = self.dialog(painter, layout, &title, width, height);
        let rows = area.height as usize - 4;
        let count = format!("{}/{len} {}", picker.count(), self.model.text.selected);
        painter.text(area.x, area.y, &count, self.styles.muted);
        let top = scroll(0, picker.cursor, rows, len);
        let entries = picker.entries.iter().zip(&picker.chosen).enumerate();
        for (index, (entry, chosen)) in entries.skip(top).take(rows) {
            let y = area.y + 2 + (index - top) as i32;
            let mut style = self.styles.base;
            if index == picker.cursor {
                style = self.styles.cursor;
                painter.text(area.x, y, &" ".repeat(area.width as usize), style);
            }
            let duration = entry.duration.map(duration).unwrap_or_default();
            let end = painter.text_width(&duration);
            let mark = if *chosen { 'x' } else { ' ' };
            let title = format!("[{mark}] {}", clean(&entry.title));
            let title = keep_start(painter, &title, area.width - end - 3);
            painter.text(area.x + 1, y, &title, style);
            let x = area.x + (area.width - end) as i32 - 1;
            painter.text(x, y, &duration, style);
        }
        let y = area.y + area.height as i32 - 1;
        self.keys(painter, area.x, y, text.keys_pick);
    }

    fn form(&self, painter: &mut Painter<'_>, layout: &Layout, form: &Form) {
        let text = &self.model.text.download;
        let fields = form.fields();
        let height = fields.len() as u32 + 8;
        let area = self.dialog(painter, layout, text.title, 68, height);

        let length = form.duration.map(duration).unwrap_or_default();
        let end = painter.text_width(&length);
        let title = match form.title() {
            Ok(title) => clean(title),
            Err(count) => format!("{count} {}", text.videos),
        };
        let title = keep_start(painter, &title, area.width - end - 2);
        painter.text(area.x, area.y, &title, self.styles.strong);
        let x = area.x + (area.width - end) as i32;
        painter.text(x, area.y, &length, self.styles.muted);

        for (index, field) in fields.iter().enumerate() {
            let y = area.y + 2 + index as i32;
            let (label, value) = self.field(form, *field);
            let style = self.label(painter, area, y, label, index == form.cursor);
            painter.text(area.x + LABELS, y, &format!("< {value} >"), style);
        }

        let y = area.y + area.height as i32 - 3;
        let label = self.model.text.saves_to;
        let room = area.width - painter.text_width(label) - 1;
        let folder = self.model.download_folder();
        let folder = keep_end(painter, &clean(&folder.to_string_lossy()), room);
        painter.text(area.x, y, &format!("{label} {folder}"), self.styles.muted);
        self.keys(painter, area.x, y + 2, text.keys_form);
    }

    /// Draws the label of a field and returns the style of its value.
    fn label(
        &self,
        painter: &mut Painter<'_>,
        area: Area,
        y: i32,
        label: &str,
        at_cursor: bool,
    ) -> Style {
        let (mut style, mut label_style) = (self.styles.base, self.styles.muted);
        if at_cursor {
            (style, label_style) = (self.styles.cursor, self.styles.cursor);
            painter.text(area.x, y, &" ".repeat(area.width as usize), style);
        }
        painter.text(area.x + 1, y, label, label_style);
        style
    }

    fn params(&self, painter: &mut Painter<'_>, layout: &Layout, params: &Params) {
        let text = self.model.text;
        let title = params.action.name(text);
        let details = params.details.len();
        let gap = if details > 0 { 1 } else { 0 };
        let height = (params.list.len() + details + gap) as u32 + 6;
        let area = self.dialog(painter, layout, title, 68, height);
        for (index, param) in params.list.iter().enumerate() {
            let y = area.y + index as i32;
            let at_cursor = index == params.cursor && params.name.is_none();
            let style = self.label(painter, area, y, param.label, at_cursor);
            let x = area.x + LABELS;
            match &param.value {
                Value::Choice { choices, index } => {
                    painter.text(x, y, &format!("< {} >", choices[*index]), style);
                }
                Value::Text {
                    line,
                    example,
                    is_password,
                    ..
                } => {
                    let masked = line.masked();
                    let line = if *is_password { &masked } else { line };
                    let width = area.width - LABELS as u32 - 1;
                    if line.text().is_empty() {
                        let style = if at_cursor { style } else { self.styles.muted };
                        painter.text(x + 2, y, example, style);
                    }
                    if at_cursor {
                        self.line_edit(painter, x, y, width, line);
                    } else {
                        let value = keep_start(painter, line.text(), width);
                        painter.text(x, y, &value, style);
                    }
                }
            }
        }
        let y = area.y + (params.list.len() + gap) as i32;
        for (y, (label, value)) in (y..).zip(&params.details) {
            painter.text(area.x + 1, y, label, self.styles.muted);
            let value = keep_start(painter, &clean(value), area.width - LABELS as u32 - 1);
            painter.text(area.x + LABELS, y, &value, self.styles.muted);
        }
        let y = area.y + area.height as i32 - 3;
        let mut keys = text.keys_params;
        if !params.action.can_be_preset() {
            keys = text.keys_params_password;
        }
        if let Some(name) = &params.name {
            keys = text.keys_preset_name;
            let _ = self.label(painter, area, y, text.preset_name, true);
            self.line_edit(
                painter,
                area.x + LABELS,
                y,
                area.width - LABELS as u32 - 1,
                name,
            );
        }
        if let Some(problem) = params.problem {
            let y = if params.name.is_some() { y + 1 } else { y };
            painter.text(area.x, y, problem, self.styles.bad);
        }
        self.keys(painter, area.x, y + 2, keys);
    }

    /// The label and the current choice.
    fn field(&self, form: &Form, field: Field) -> (&'static str, String) {
        let text = &self.model.text.download;
        let size = || match form.bytes() {
            Some(bytes) => format!(", {} {}", text.about, format_size(bytes)),
            None => String::new(),
        };
        match field {
            Field::Kind if form.is_audio => (text.kind, text.audio_only.into()),
            Field::Kind => (text.kind, text.video.into()),
            Field::Format => {
                let name = match form.format() {
                    Format::Video { container, .. } => match container {
                        Container::Mp4 => "MP4",
                        Container::Webm => "WebM",
                        Container::Mkv => "MKV",
                    }
                    .to_owned(),
                    Format::Audio(format) => {
                        let name = match format {
                            AudioFormat::Mp3 => "MP3",
                            AudioFormat::Aac => "AAC (M4A)",
                            AudioFormat::Opus => "Opus",
                        };
                        format!("{name}{}", size())
                    }
                };
                (text.format, name)
            }
            Field::Quality => {
                let value = match form.resolution {
                    None => text.best.to_owned(),
                    Some(pixels) if form.is_limit() => format!("{} {pixels}p", text.up_to),
                    Some(pixels) => format!("{pixels}p{}", size()),
                };
                (text.quality, value)
            }
            Field::Subtitles => {
                let value = match &form.language {
                    None => text.none.to_owned(),
                    Some(subtitle) if subtitle.automatic => {
                        format!("{} ({})", subtitle.language, text.automatic)
                    }
                    Some(subtitle) => subtitle.language.clone(),
                };
                (text.subtitles, value)
            }
            Field::SubtitlePlacement => (
                text.subtitle_placement,
                self.placement(form.subtitle_placement).into(),
            ),
            Field::Thumbnail => {
                let value = form
                    .thumbnail
                    .map_or(text.none, |place| self.placement(place));
                (text.thumbnail, value.into())
            }
            Field::Compress => {
                let preset = form
                    .compress
                    .map(|preset| self.model.text.presets[preset as usize]);
                (text.compress, preset.unwrap_or(text.none).into())
            }
        }
    }

    fn placement(&self, placement: Placement) -> &'static str {
        match placement {
            Placement::Separate => self.model.text.download.separate,
            Placement::Embedded => self.model.text.download.embedded,
        }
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

impl Row {
    fn text(name: impl Into<String>) -> Self {
        Self {
            mark: false,
            name: name.into(),
            detail: String::new(),
        }
    }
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
        self.actions(painter, layout.actions);
        self.options(painter, layout.options);
        self.queue(painter, layout.queue);
        self.hints(painter, layout.hints);
        match &self.model.overlay {
            Some(Overlay::Help) => self.help(painter, &layout),
            Some(Overlay::Details) => self.details(painter, &layout),
            Some(Overlay::Confirm(question)) => self.confirm(painter, &layout, question),
            Some(Overlay::OpenPath(line)) => self.open_path(painter, &layout, line),
            Some(Overlay::Find(find)) => self.find(painter, &layout, find),
            Some(Overlay::Doctor(checks)) => self.doctor(painter, &layout, checks.as_deref()),
            Some(Overlay::Password(line)) => self.password(painter, &layout, line),
            Some(Overlay::Params(params)) => self.params(painter, &layout, params),
            Some(Overlay::Download(dialog)) => self.download(painter, &layout, dialog),
            None => {}
        }
    }

    fn key(&mut self, cx: &mut Cx<'_>, key: &KeyEvent) -> bool {
        if key.matches("ctrl+c") || key.matches("ctrl+z") {
            return false;
        }
        let theme = self.model.theme;
        self.model.key(key);
        if self.model.theme != theme {
            self.styles = Styles::new(self.model.theme);
            cx.set_theme(app_theme(self.model.theme));
        }
        if std::mem::take(&mut self.model.wants_tool_check) {
            let proxy = cx.app().proxy();
            thread::spawn(move || {
                // The send fails once the app has quit.
                let _ = proxy.send(ToolsChecked(ciut_core::check_tools()));
            });
        }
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
            MouseEventKind::Down(MouseButton::Left) => {
                let panels = [
                    (Focus::Files, layout.files, self.top.get()),
                    (Focus::Actions, layout.actions, 0),
                    (Focus::Options, layout.options, 0),
                    (Focus::Queue, layout.queue, self.queue_top.get()),
                ];
                let hit = panels.into_iter().find(|(_, area, _)| area.contains(x, y));
                let Some((panel, area, top)) = hit else {
                    return false;
                };
                self.model.click(panel, top + (y - area.y) as usize);
            }
            MouseEventKind::ScrollUp => self.model.move_cursor(-3),
            MouseEventKind::ScrollDown => self.model.move_cursor(3),
            _ => return false,
        }
        true
    }
}

/// Such as `4:05` or `1:02:03`.
fn duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Replaces characters that could change the terminal or fake a file extension.
pub fn clean(text: &str) -> String {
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

/// Cuts the end of a text that is too wide.
fn keep_start(painter: &Painter<'_>, text: &str, width: u32) -> String {
    if painter.text_width(text) <= width {
        return text.to_owned();
    }
    format!("{}…", head(painter, text, width.saturating_sub(1)))
}

/// Cuts the middle of a text that is too wide, so the file extension stays visible.
fn keep_ends(painter: &Painter<'_>, text: &str, width: u32) -> String {
    if painter.text_width(text) <= width {
        return text.to_owned();
    }
    let end = tail(painter, text, width / 3);
    let room = width.saturating_sub(painter.text_width(end) + 1);
    format!("{}…{end}", head(painter, text, room))
}

/// Splits a text into lines, at spaces if possible.
fn wrap(painter: &Painter<'_>, text: &str, width: u32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut rest = text.trim_end();
    while painter.text_width(rest) > width {
        let fits = head(painter, rest, width);
        let end = match fits.rfind(' ') {
            Some(space) if space > 0 => space,
            _ => fits.len(),
        };
        if end == 0 {
            break;
        }
        lines.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    lines.push(rest.to_owned());
    lines
}

/// The longest start of a text that fits.
fn head<'a>(painter: &Painter<'_>, text: &'a str, width: u32) -> &'a str {
    let ends = text.char_indices().map(|(index, c)| index + c.len_utf8());
    let end = ends
        .take_while(|&end| painter.text_width(&text[..end]) <= width)
        .last();
    &text[..end.unwrap_or(0)]
}

/// The longest end of a text that fits.
fn tail<'a>(painter: &Painter<'_>, text: &'a str, width: u32) -> &'a str {
    text.char_indices()
        .map(|(index, _)| &text[index..])
        .find(|end| painter.text_width(end) <= width)
        .unwrap_or_default()
}
