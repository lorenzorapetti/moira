//! A line of text the user can edit.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Default)]
pub struct Input {
    text: String,
    /// Before which byte the next character goes.
    cursor: usize,
}

impl Input {
    /// With the cursor at the end.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self { text, cursor }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text before and after the cursor.
    pub fn parts(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    /// Whether a key only types a character.
    pub fn is_character(event: &KeyEvent) -> bool {
        matches!(event.code, KeyCode::Char(_)) && (event.modifiers - KeyModifiers::SHIFT).is_empty()
    }

    /// Edits the text. Returns whether the key does that.
    pub fn press(&mut self, event: &KeyEvent) -> bool {
        match event.code {
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => {
                *self = Self::default();
            }
            KeyCode::Char(character) if Self::is_character(event) => {
                self.insert(&character.to_string());
            }
            KeyCode::Backspace => {
                if let Some(before) = self.before() {
                    self.text.remove(before);
                    self.cursor = before;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.text.len() {
                    self.text.remove(self.cursor);
                }
            }
            KeyCode::Left => self.cursor = self.before().unwrap_or(0),
            KeyCode::Right => {
                let next = self.text[self.cursor..].chars().next();
                self.cursor += next.map_or(0, char::len_utf8);
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            _ => return false,
        }
        true
    }

    /// Adds text at the cursor, without its ends of lines.
    pub fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|one| !one.is_control()).collect();
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    /// Where the character before the cursor starts.
    fn before(&self) -> Option<usize> {
        let (at, _) = self.text[..self.cursor].char_indices().next_back()?;
        Some(at)
    }
}
