//! A one-line field with a real cursor, edited as in the shell: ← → a character, ⌥← ⌥→ a word, Home End, ⌥⌫ a
//! word back, ctrl+u everything before the cursor. Punctuation separates words, so a path or an address goes away in
//! pieces. When the text is longer than the field, what's around the cursor shows.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Debug, Default)]
pub struct Input {
    chars: Vec<char>,
    pub cursor: usize,
    pub masked: bool,
}

pub fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Input {
    pub fn new(s: &str) -> Input {
        let chars: Vec<char> = s.chars().collect();
        Input { cursor: chars.len(), chars, masked: false }
    }

    pub fn masked() -> Input {
        Input { masked: true, ..Default::default() }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn set(&mut self, s: &str) {
        self.chars = s.chars().collect();
        self.cursor = self.chars.len();
    }

    pub fn insert(&mut self, s: &str) {
        for c in s.chars() {
            let c = if c == '\n' || c == '\t' || c == '\r' { ' ' } else { c };
            if c.is_control() {
                continue;
            }
            self.chars.insert(self.cursor, c);
            self.cursor += 1;
        }
    }

    fn word_left(&self) -> usize {
        let mut i = self.cursor;
        while i > 0 && !word_char(self.chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && word_char(self.chars[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_right(&self) -> usize {
        let mut i = self.cursor;
        while i < self.chars.len() && !word_char(self.chars[i]) {
            i += 1;
        }
        while i < self.chars.len() && word_char(self.chars[i]) {
            i += 1;
        }
        i
    }

    /// Handles an editing key; false when it isn't one (the caller decides what it does).
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('u') if ctrl => {
                self.chars.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.chars.len(),
            KeyCode::Char('b') if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') if alt => self.cursor = self.word_right(),
            KeyCode::Char(c) if !ctrl && !alt => self.insert(&c.to_string()),
            KeyCode::Backspace if alt || ctrl => {
                let to = self.word_left();
                self.chars.drain(to..self.cursor);
                self.cursor = to;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.chars.remove(self.cursor);
            }
            KeyCode::Backspace => {}
            KeyCode::Delete if self.cursor < self.chars.len() => {
                self.chars.remove(self.cursor);
            }
            KeyCode::Delete => {}
            KeyCode::Left if alt || ctrl => self.cursor = self.word_left(),
            KeyCode::Right if alt || ctrl => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.chars.len(),
            _ => return false,
        }
        true
    }

    /// What shows in a field `w` cells wide, and the cursor's column in it. A long text before the cursor never
    /// takes more than half the field.
    pub fn view(&self, w: usize) -> (String, usize) {
        let (_, s, cx) = self.window(w);
        (s, cx)
    }

    /// The view and where it starts in the text.
    fn window(&self, w: usize) -> (usize, String, usize) {
        let shown: Vec<char> = if self.masked { vec!['•'; self.chars.len()] } else { self.chars.clone() };
        let width = |cs: &[char]| cs.iter().map(|c| c.width().unwrap_or(0)).sum::<usize>();
        if w == 0 {
            return (0, String::new(), 0);
        }
        let before = width(&shown[..self.cursor]);
        let mut start = 0;
        if before >= w {
            let keep = w / 2;
            let mut acc = 0;
            start = self.cursor;
            while start > 0 && acc + shown[start - 1].width().unwrap_or(0) <= keep {
                acc += shown[start - 1].width().unwrap_or(0);
                start -= 1;
            }
        }
        let mut out = String::new();
        let mut used = 0;
        let mut cx = 0;
        for (i, c) in shown.iter().enumerate().skip(start) {
            if i == self.cursor {
                cx = used;
            }
            let cw = c.width().unwrap_or(0);
            if used + cw > w {
                break;
            }
            out.push(*c);
            used += cw;
        }
        if self.cursor >= shown.len() {
            cx = used.min(w.saturating_sub(1));
        }
        (start, out, cx)
    }

    /// Puts the cursor where a click at column `col` of a field `w` wide landed.
    pub fn click(&mut self, col: usize, w: usize) {
        let (start, shown, _) = self.window(w);
        let mut acc = 0;
        let mut i = start;
        for c in shown.chars() {
            let cw = c.width().unwrap_or(0);
            if acc + cw > col {
                break;
            }
            acc += cw;
            i += 1;
        }
        self.cursor = i.min(self.chars.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn k(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, m)
    }

    #[test]
    fn edits_like_the_shell() {
        let mut i = Input::new("postgres://app@db.example.com/tienda");
        i.key(k(KeyCode::Backspace, KeyModifiers::ALT));
        assert_eq!(i.value(), "postgres://app@db.example.com/");
        i.key(k(KeyCode::Left, KeyModifiers::ALT));
        i.key(k(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(i.cursor, "postgres://app@db.".len());
        i.key(k(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(i.value(), "example.com/");
        i.key(k(KeyCode::End, KeyModifiers::NONE));
        i.insert("x\ny");
        assert_eq!(i.value(), "example.com/x y", "a pasted line break becomes a space");
    }

    #[test]
    fn a_long_text_shows_around_the_cursor() {
        let i = Input::new("abcdefghijklmnopqrstuvwxyz");
        let (s, cx) = i.view(10);
        assert_eq!(s, "vwxyz", "what's before the cursor never takes more than half the field");
        assert_eq!(cx, 5);
        let mut j = Input::new("secreto");
        j.masked = true;
        assert_eq!(j.view(20).0, "•••••••");
    }
}
