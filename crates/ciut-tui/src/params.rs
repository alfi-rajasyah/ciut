//! The dialog that asks for the values that an action needs. It draws nothing.

use opentui::input::{KeyCode, KeyEvent};

use crate::{
    actions::{Action, Run},
    line_edit::LineEdit,
    text::Text,
};

pub enum Value {
    Choice {
        choices: &'static [&'static str],
        index: usize,
    },
    Text {
        line: LineEdit,
        /// Shown while the line is empty.
        example: &'static str,
    },
}

pub struct Param {
    pub label: &'static str,
    pub value: Value,
}

impl Param {
    pub fn choice(label: &'static str, choices: &'static [&'static str]) -> Self {
        let value = Value::Choice { choices, index: 0 };
        Self { label, value }
    }

    pub fn text(label: &'static str, example: &'static str) -> Self {
        let line = LineEdit::default();
        let value = Value::Text { line, example };
        Self { label, value }
    }

    /// The position of the choice, or 0 for text.
    pub fn index(&self) -> usize {
        match &self.value {
            Value::Choice { index, .. } => *index,
            Value::Text { .. } => 0,
        }
    }

    /// The typed text without spaces around it, or nothing for a choice.
    pub fn typed(&self) -> &str {
        match &self.value {
            Value::Choice { .. } => "",
            Value::Text { line, .. } => line.text().trim(),
        }
    }
}

pub struct Params {
    pub action: Action,
    pub list: Vec<Param>,
    pub cursor: usize,
    /// Why the values do not work.
    pub problem: Option<&'static str>,
}

/// What the model must do after a key.
pub enum Step {
    Stay,
    Close,
    Run(Action, Run),
}

impl Params {
    /// `None` if the action needs no values.
    pub fn new(action: Action, text: &Text) -> Option<Self> {
        let list = action.params(text);
        (!list.is_empty()).then_some(Self {
            action,
            list,
            cursor: 0,
            problem: None,
        })
    }

    pub fn key(&mut self, key: &KeyEvent, text: &Text) -> Step {
        let last = self.list.len() - 1;
        match key.code {
            KeyCode::Escape => return Step::Close,
            KeyCode::Up | KeyCode::BackTab => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Enter => match self.action.run(&self.list, text) {
                Ok(run) => return Step::Run(self.action, run),
                Err(problem) => self.problem = Some(problem),
            },
            code => {
                self.problem = None;
                match &mut self.list[self.cursor].value {
                    Value::Text { line, .. } => line.key(key),
                    Value::Choice { choices, index } => match code {
                        KeyCode::Left => *index = (*index + choices.len() - 1) % choices.len(),
                        KeyCode::Right | KeyCode::Char(' ') => {
                            *index = (*index + 1) % choices.len()
                        }
                        _ => {}
                    },
                }
            }
        }
        Step::Stay
    }

    pub fn paste(&mut self, text: &str) {
        if let Value::Text { line, .. } = &mut self.list[self.cursor].value {
            line.insert(text);
            self.problem = None;
        }
    }
}
