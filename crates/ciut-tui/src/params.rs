//! The dialog that asks for the values that an action needs. It draws nothing.

use ciut_core::SavedPreset;
use opentui::input::{KeyCode, KeyEvent};

use crate::{
    actions::{Action, Run},
    line_edit::LineEdit,
    text::{ENGLISH, Text},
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

/// The action of a preset, if this version of Ciut has it.
pub fn preset_action(preset: &SavedPreset) -> Option<Action> {
    Action::ALL
        .into_iter()
        .find(|action| action.key() == preset.action)
}

pub struct Params {
    pub action: Action,
    pub list: Vec<Param>,
    pub cursor: usize,
    /// Why the values do not work.
    pub problem: Option<&'static str>,
    /// The name of the new preset, while the user saves the values.
    pub name: Option<LineEdit>,
}

/// What the model must do after a key.
pub enum Step {
    Stay,
    Close,
    Run(Action, Run),
    Save(SavedPreset),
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
            name: None,
        })
    }

    /// The dialog with the values of a preset. `None` if its action does not exist or needs none.
    pub fn restore(preset: &SavedPreset, text: &Text) -> Option<Self> {
        let action = preset_action(preset)?;
        let mut params = Self::new(action, text)?;
        let english = action.params(&ENGLISH);
        if preset.values.len() != english.len() {
            params.problem = Some(text.preset_not_valid);
        }
        for ((param, english), saved) in params.list.iter_mut().zip(english).zip(&preset.values) {
            match (&mut param.value, english.value) {
                (Value::Choice { index, .. }, Value::Choice { choices, .. }) => {
                    match choices.iter().position(|choice| choice == saved) {
                        Some(position) => *index = position,
                        None => params.problem = Some(text.preset_not_valid),
                    }
                }
                (Value::Text { line, .. }, _) => line.insert(saved),
                _ => {}
            }
        }
        Some(params)
    }

    /// Choices are saved in English, so that a preset works in every language.
    fn preset(&self, name: &str) -> SavedPreset {
        let english = self.action.params(&ENGLISH);
        let values = self.list.iter().zip(english);
        SavedPreset {
            name: name.into(),
            action: self.action.key().into(),
            values: values
                .map(|(param, english)| match english.value {
                    Value::Choice { choices, .. } => choices[param.index()].into(),
                    Value::Text { .. } => param.typed().into(),
                })
                .collect(),
        }
    }

    pub fn key(&mut self, key: &KeyEvent, text: &Text) -> Step {
        if let Some(name) = &mut self.name {
            match key.code {
                KeyCode::Escape => {
                    self.name = None;
                    self.problem = None;
                }
                KeyCode::Enter if !name.text().trim().is_empty() => {
                    let name = name.text().trim().to_owned();
                    return Step::Save(self.preset(&name));
                }
                _ => {
                    name.key(key);
                    self.problem = None;
                }
            }
            return Step::Stay;
        }
        if key.matches("ctrl+s") {
            self.problem = self.action.run(&self.list, text).err();
            self.name = self.problem.is_none().then(LineEdit::default);
            return Step::Stay;
        }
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
        if let Some(name) = &mut self.name {
            name.insert(text);
            self.problem = None;
        } else if let Value::Text { line, .. } = &mut self.list[self.cursor].value {
            line.insert(text);
            self.problem = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::INDONESIAN;

    #[test]
    fn presets_keep_every_value_in_every_language() {
        for action in Action::ALL {
            let Some(mut params) = Params::new(action, &INDONESIAN) else {
                continue;
            };
            for param in &mut params.list {
                match &mut param.value {
                    Value::Choice { choices, index } => *index = choices.len() - 1,
                    Value::Text { line, .. } => line.insert("1-3"),
                }
            }
            let preset = params.preset("mine");
            let restored = Params::restore(&preset, &INDONESIAN).unwrap();
            assert!(restored.action == action && restored.problem.is_none());
            assert_eq!(restored.preset("mine"), preset);
        }
    }

    #[test]
    fn reports_a_preset_that_does_not_fit() {
        let restore = |action: &str, values: &[&str]| {
            let preset = SavedPreset {
                name: "mine".into(),
                action: action.into(),
                values: values.iter().map(|value| value.to_string()).collect(),
            };
            Params::restore(&preset, &ENGLISH).map(|params| params.problem.is_some())
        };
        assert_eq!(restore("convert-image", &["WebP"]), Some(false));
        assert_eq!(restore("convert-image", &["BMP"]), Some(true));
        assert_eq!(restore("convert-image", &[]), Some(true));
        assert_eq!(restore("fly", &[]), None);
    }
}
