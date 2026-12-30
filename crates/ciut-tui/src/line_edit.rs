//! One line of text that the user edits.

use opentui::input::{KeyCode, KeyEvent, Modifiers};

/// Whether the key is pressed without Ctrl or Alt, so it is text and not a shortcut.
pub fn is_plain(key: &KeyEvent) -> bool {
    let held = |modifier| key.modifiers.contains(modifier);
    !held(Modifiers::CTRL) && !held(Modifiers::ALT)
}

#[derive(Default)]
pub struct LineEdit {
    text: String,
    /// Byte index of the cursor. Always at a character boundary.
    cursor: usize,
}

impl LineEdit {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text before and after the cursor.
    pub fn parts(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    /// The same line with a star for each character.
    pub fn masked(&self) -> Self {
        let (before, after) = self.parts();
        let stars = |text: &str| "*".repeat(text.chars().count());
        Self {
            cursor: before.chars().count(),
            text: stars(before) + &stars(after),
        }
    }

    /// Inserts text without its control characters.
    pub fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            self.text.insert(self.cursor, c);
            self.cursor += c.len_utf8();
        }
    }

    pub fn key(&mut self, key: &KeyEvent) {
        let (before, after) = self.parts();
        let previous = before.chars().next_back().map_or(0, char::len_utf8);
        let next = after.chars().next().map_or(0, char::len_utf8);
        if key.matches("ctrl+u") {
            self.text.drain(..self.cursor);
            self.cursor = 0;
            return;
        }
        match key.code {
            KeyCode::Char(c) if is_plain(key) => {
                self.insert(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace if previous > 0 => {
                self.cursor -= previous;
                self.text.remove(self.cursor);
            }
            KeyCode::Delete if next > 0 => {
                self.text.remove(self.cursor);
            }
            KeyCode::Left => self.cursor -= previous,
            KeyCode::Right => self.cursor += next,
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            _ => {}
        }
    }
}

/// The key without its case, so that Caps Lock or Shift never changes what a key does.
pub fn command_key(key: &KeyEvent) -> KeyCode {
    match key.code {
        KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
        code => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_at_character_boundaries() {
        let mut line = LineEdit::default();
        line.insert("aé\n字");
        let press = |line: &mut LineEdit, key| line.key(&KeyEvent::from_shortcut(key).unwrap());
        press(&mut line, "left");
        press(&mut line, "backspace");
        press(&mut line, "x");
        assert_eq!(line.parts(), ("ax", "字"));
        assert_eq!(line.masked().parts(), ("**", "*"));
        press(&mut line, "delete");
        press(&mut line, "right");
        assert_eq!(line.parts(), ("ax", ""));
        press(&mut line, "home");
        press(&mut line, "backspace");
        assert_eq!(line.parts(), ("", "ax"));
        press(&mut line, "end");
        press(&mut line, "ctrl+u");
        assert_eq!(line.text(), "");
    }
}
