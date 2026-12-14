//! A one-line text field with a movable cursor and the usual shell editing
//! keys. Every place you type in drawer uses it, so they all behave the same.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Input {
    text: String,
    /// Byte offset, always on a character boundary.
    cursor: usize,
}

impl From<&str> for Input {
    fn from(s: &str) -> Self {
        Self { text: s.to_string(), cursor: s.len() }
    }
}

impl From<String> for Input {
    fn from(text: String) -> Self {
        Self { cursor: text.len(), text }
    }
}

/// Where a word starts: after a space or any of the separators in paths,
/// addresses and file names.
fn is_break(c: char) -> bool {
    c.is_whitespace() || "/.:@-_".contains(c)
}

impl Input {
    /// A file name, with the cursor before its extension.
    pub fn file_name(name: &str) -> Self {
        let cursor = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
        Self { text: name.to_string(), cursor }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text before and after the cursor.
    pub fn split(&self) -> (&str, &str) {
        self.text.split_at(self.cursor)
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    /// Replace what's before the cursor, keeping what's after it.
    pub fn set_before(&mut self, s: &str) {
        self.text.replace_range(..self.cursor, s);
        self.cursor = s.len();
    }

    pub fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    fn left(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn right(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    fn word_left(&self) -> usize {
        let before = self.text[..self.cursor].trim_end_matches(is_break);
        before.rfind(is_break).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8))
    }

    fn word_right(&self) -> usize {
        let after = &self.text[self.cursor..];
        let skip = after.len() - after.trim_start_matches(is_break).len();
        self.cursor + after[skip..].find(is_break).map_or(after.len(), |i| skip + i)
    }

    /// Apply an editing key, keeping the text under `max` bytes. Returns
    /// whether the key was one of ours.
    pub fn key(&mut self, k: KeyEvent, max: usize) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Char('b') if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') if alt => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.left(),
            KeyCode::Right => self.cursor = self.right(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Char('e') if ctrl => self.cursor = self.text.len(),
            KeyCode::Backspace | KeyCode::Char('w') if ctrl || (alt && k.code == KeyCode::Backspace) => {
                self.cut(self.word_left(), self.cursor)
            }
            KeyCode::Backspace => self.cut(self.left(), self.cursor),
            KeyCode::Delete => self.cut(self.cursor, self.right()),
            KeyCode::Char('u') if ctrl => self.cut(0, self.cursor),
            KeyCode::Char('k') if ctrl => self.cut(self.cursor, self.text.len()),
            KeyCode::Char(c) if !ctrl && !alt && !c.is_control() => {
                if self.text.len() + c.len_utf8() <= max {
                    self.insert(c.encode_utf8(&mut [0; 4]));
                }
            }
            _ => return false,
        }
        true
    }

    fn cut(&mut self, from: usize, to: usize) {
        self.text.replace_range(from..to, "");
        self.cursor = from;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(i: &mut Input, keys: &[(KeyCode, KeyModifiers)]) {
        for (c, m) in keys {
            i.key(KeyEvent::new(*c, *m), 64);
        }
    }

    const N: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;

    #[test]
    fn edits_in_the_middle() {
        let mut i = Input::from("héllo");
        press(&mut i, &[(KeyCode::Home, N), (KeyCode::Right, N), (KeyCode::Delete, N), (KeyCode::Char('e'), N)]);
        assert_eq!(i.as_str(), "hello");
        assert_eq!(i.split(), ("he", "llo"));
        press(&mut i, &[(KeyCode::Char('k'), CTRL), (KeyCode::Left, N), (KeyCode::Left, N), (KeyCode::Left, N)]);
        assert_eq!(i.split(), ("", "he"));
        press(&mut i, &[(KeyCode::Backspace, N), (KeyCode::End, N), (KeyCode::Right, N), (KeyCode::Delete, N)]);
        assert_eq!(i.split(), ("he", ""));
    }

    #[test]
    fn moves_and_deletes_by_word() {
        let mut i = Input::from("~/Projects/drawer/src");
        press(&mut i, &[(KeyCode::Char('w'), CTRL)]);
        assert_eq!(i.as_str(), "~/Projects/drawer/");
        press(&mut i, &[(KeyCode::Backspace, ALT)]);
        assert_eq!(i.as_str(), "~/Projects/");
        press(&mut i, &[(KeyCode::Left, CTRL)]);
        assert_eq!(i.split(), ("~/", "Projects/"));
        press(&mut i, &[(KeyCode::Char('f'), ALT)]);
        assert_eq!(i.split(), ("~/Projects", "/"));
        press(&mut i, &[(KeyCode::Char('u'), CTRL)]);
        assert_eq!(i.as_str(), "/");
    }

    #[test]
    fn rename_starts_before_the_extension() {
        assert_eq!(Input::file_name("report.pdf").split(), ("report", ".pdf"));
        assert_eq!(Input::file_name("a.tar.gz").split(), ("a.tar", ".gz"));
        assert_eq!(Input::file_name(".bashrc").split(), (".bashrc", ""));
        assert_eq!(Input::file_name("Makefile").split(), ("Makefile", ""));
    }

    #[test]
    fn keeps_to_its_limit_and_leaves_other_keys_alone() {
        let mut i = Input::from("abc");
        assert!(i.key(KeyEvent::new(KeyCode::Char('d'), N), 3));
        assert_eq!(i.as_str(), "abc");
        assert!(!i.key(KeyEvent::new(KeyCode::Tab, N), 3));
        assert!(!i.key(KeyEvent::new(KeyCode::Char('s'), CTRL), 3));
        assert!(!i.key(KeyEvent::new(KeyCode::Enter, N), 3));
    }
}
