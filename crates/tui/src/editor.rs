//! The SQL editor: several lines, edited as in any editor (Enter is a new line that keeps the indent, ⌥← ⌥→ by
//! words, ⌥⌫ a word back, ctrl+u to the start of the line), ctrl+z / ctrl+y undo and redo, and pasting keeps the
//! text as it was. The view follows the cursor.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use crate::text::word_char;

#[derive(Clone, Debug)]
pub struct Editor {
    pub lines: Vec<String>,
    pub row: usize,
    pub col: usize, // in characters
    pub top: usize,
    pub left: usize, // in cells
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Goes up with every change, so what's computed from the text (colors, the statement) is redone only then.
    pub rev: u64,
    last_kind: u8,
}

#[derive(Clone, Debug)]
struct Snapshot {
    lines: Vec<String>,
    row: usize,
    col: usize,
}

const UNDO_MAX: usize = 300;

impl Default for Editor {
    fn default() -> Self {
        Editor::new("")
    }
}

fn byte_at(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map(|(b, _)| b).unwrap_or(s.len())
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

impl Editor {
    pub fn new(text: &str) -> Editor {
        let lines: Vec<String> = text.replace("\r\n", "\n").split('\n').map(String::from).collect();
        Editor { lines, row: 0, col: 0, top: 0, left: 0, undo: Vec::new(), redo: Vec::new(), rev: 1, last_kind: 0 }
    }

    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn is_blank(&self) -> bool {
        self.lines.iter().all(|l| l.trim().is_empty())
    }

    /// The cursor as a byte offset into text().
    pub fn offset(&self) -> usize {
        self.lines[..self.row].iter().map(|l| l.len() + 1).sum::<usize>() + byte_at(&self.lines[self.row], self.col)
    }

    /// Moves the cursor to a byte offset of text().
    pub fn goto(&mut self, off: usize) {
        let mut rest = off;
        for (i, l) in self.lines.iter().enumerate() {
            if rest <= l.len() {
                self.row = i;
                self.col = chars(&l[..floor_char(l, rest)]);
                return;
            }
            rest -= l.len() + 1;
        }
        self.row = self.lines.len() - 1;
        self.col = chars(&self.lines[self.row]);
    }

    /// Row and column (in characters) of a byte offset.
    pub fn pos_of(&self, off: usize) -> (usize, usize) {
        let mut rest = off;
        for (i, l) in self.lines.iter().enumerate() {
            if rest <= l.len() {
                return (i, chars(&l[..floor_char(l, rest)]));
            }
            rest -= l.len() + 1;
        }
        (self.lines.len() - 1, chars(self.lines.last().unwrap()))
    }

    /// Keeps the state before a change, grouping a run of typed characters into one undo step.
    fn remember(&mut self, kind: u8) {
        if kind == 0 || kind != self.last_kind {
            self.undo.push(Snapshot { lines: self.lines.clone(), row: self.row, col: self.col });
            if self.undo.len() > UNDO_MAX {
                self.undo.remove(0);
            }
        }
        self.last_kind = kind;
        self.redo.clear();
        self.rev += 1;
    }

    pub fn set_text(&mut self, text: &str) {
        self.remember(0);
        self.lines = text.replace("\r\n", "\n").split('\n').map(String::from).collect();
        self.row = self.row.min(self.lines.len() - 1);
        self.col = self.col.min(chars(&self.lines[self.row]));
    }

    /// Replaces the bytes start..end of text() with s, leaving the cursor after it.
    pub fn replace(&mut self, start: usize, end: usize, s: &str) {
        self.remember(0);
        let mut t = self.text();
        let (start, end) = (floor_char(&t, start.min(t.len())), floor_char(&t, end.min(t.len())));
        t.replace_range(start..end, s);
        self.lines = t.split('\n').map(String::from).collect();
        self.goto(start + s.len());
    }

    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "  ");
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n').collect();
        if s.is_empty() {
            return;
        }
        self.remember(if s.len() == 1 && s != "\n" { 1 } else { 0 });
        let line = &mut self.lines[self.row];
        let b = byte_at(line, self.col);
        let tail = line.split_off(b);
        let mut parts = s.split('\n');
        line.push_str(parts.next().unwrap_or(""));
        let mut row = self.row;
        for p in parts {
            row += 1;
            self.lines.insert(row, p.to_string());
        }
        self.col = chars(&self.lines[row]);
        self.lines[row].push_str(&tail);
        self.row = row;
    }

    fn newline(&mut self) {
        let indent: String = self.lines[self.row].chars().take_while(|c| *c == ' ').collect();
        let indent = &indent[..indent.len().min(self.col)];
        self.insert(&format!("\n{indent}"));
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.remember(2);
            let line = &mut self.lines[self.row];
            let b = byte_at(line, self.col - 1);
            line.remove(b);
            self.col -= 1;
        } else if self.row > 0 {
            self.remember(0);
            let line = self.lines.remove(self.row);
            self.row -= 1;
            self.col = chars(&self.lines[self.row]);
            self.lines[self.row].push_str(&line);
        }
    }

    fn delete(&mut self) {
        if self.col < chars(&self.lines[self.row]) {
            self.remember(3);
            let line = &mut self.lines[self.row];
            let b = byte_at(line, self.col);
            line.remove(b);
        } else if self.row + 1 < self.lines.len() {
            self.remember(0);
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].push_str(&next);
        }
    }

    fn word_left(&self) -> (usize, usize) {
        let cs: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col;
        if i == 0 {
            return if self.row > 0 { (self.row - 1, chars(&self.lines[self.row - 1])) } else { (0, 0) };
        }
        while i > 0 && !word_char(cs[i - 1]) {
            i -= 1;
        }
        while i > 0 && word_char(cs[i - 1]) {
            i -= 1;
        }
        (self.row, i)
    }

    fn word_right(&self) -> (usize, usize) {
        let cs: Vec<char> = self.lines[self.row].chars().collect();
        let mut i = self.col;
        if i >= cs.len() {
            return if self.row + 1 < self.lines.len() { (self.row + 1, 0) } else { (self.row, i) };
        }
        while i < cs.len() && !word_char(cs[i]) {
            i += 1;
        }
        while i < cs.len() && word_char(cs[i]) {
            i += 1;
        }
        (self.row, i)
    }

    fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(Snapshot { lines: self.lines.clone(), row: self.row, col: self.col });
        self.lines = s.lines;
        self.row = s.row;
        self.col = s.col;
        self.last_kind = 0;
        self.rev += 1;
        true
    }

    fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(Snapshot { lines: self.lines.clone(), row: self.row, col: self.col });
        self.lines = s.lines;
        self.row = s.row;
        self.col = s.col;
        self.last_kind = 0;
        self.rev += 1;
        true
    }

    /// Handles an editing or moving key; false when it isn't one. `page` is how many rows a page moves.
    pub fn key(&mut self, k: KeyEvent, page: usize) -> bool {
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let line_len = chars(&self.lines[self.row]);
        let moving = !matches!(k.code, KeyCode::Char(_) | KeyCode::Enter | KeyCode::Backspace | KeyCode::Delete | KeyCode::Tab);
        match k.code {
            KeyCode::Char('z') if ctrl => {
                self.undo();
            }
            KeyCode::Char('y') if ctrl => {
                self.redo();
            }
            KeyCode::Char('u') if ctrl => {
                if self.col > 0 {
                    self.remember(0);
                    let b = byte_at(&self.lines[self.row], self.col);
                    self.lines[self.row].drain(..b);
                    self.col = 0;
                }
            }
            KeyCode::Char('a') if ctrl => self.col = 0,
            KeyCode::Char('b') if alt => (self.row, self.col) = self.word_left(),
            KeyCode::Char('f') if alt => (self.row, self.col) = self.word_right(),
            KeyCode::Char(c) if !ctrl && !alt => self.insert(&c.to_string()),
            KeyCode::Enter if !ctrl => self.newline(),
            KeyCode::Tab => self.insert("  "),
            KeyCode::Backspace if alt || ctrl => {
                let (r, c) = self.word_left();
                if (r, c) != (self.row, self.col) {
                    self.remember(0);
                    if r == self.row {
                        let line = &mut self.lines[r];
                        let (a, b) = (byte_at(line, c), byte_at(line, self.col));
                        line.drain(a..b);
                    } else {
                        let line = self.lines.remove(self.row);
                        self.lines[r].push_str(&line);
                    }
                    self.row = r;
                    self.col = c;
                }
            }
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left if alt || ctrl => (self.row, self.col) = self.word_left(),
            KeyCode::Right if alt || ctrl => (self.row, self.col) = self.word_right(),
            KeyCode::Left => {
                if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = chars(&self.lines[self.row]);
                }
            }
            KeyCode::Right => {
                if self.col < line_len {
                    self.col += 1;
                } else if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.col = 0;
                }
            }
            KeyCode::Up if self.row > 0 => {
                self.row -= 1;
                self.col = self.col.min(chars(&self.lines[self.row]));
            }
            KeyCode::Down if self.row + 1 < self.lines.len() => {
                self.row += 1;
                self.col = self.col.min(chars(&self.lines[self.row]));
            }
            KeyCode::Up | KeyCode::Down => return false, // at the edge: the caller decides
            KeyCode::PageUp => {
                self.row = self.row.saturating_sub(page);
                self.col = self.col.min(chars(&self.lines[self.row]));
            }
            KeyCode::PageDown => {
                self.row = (self.row + page).min(self.lines.len() - 1);
                self.col = self.col.min(chars(&self.lines[self.row]));
            }
            KeyCode::Home if ctrl => (self.row, self.col) = (0, 0),
            KeyCode::End if ctrl => {
                self.row = self.lines.len() - 1;
                self.col = chars(&self.lines[self.row]);
            }
            KeyCode::Home => {
                // first to the indent, then to the very start
                let indent = self.lines[self.row].chars().take_while(|c| *c == ' ').count();
                self.col = if self.col == indent { 0 } else { indent };
            }
            KeyCode::End => self.col = line_len,
            _ => return false,
        }
        if moving {
            self.last_kind = 0;
        }
        true
    }

    /// Scrolls so the cursor is inside a view h rows by w cells.
    pub fn follow(&mut self, h: usize, w: usize) {
        if h == 0 || w == 0 {
            return;
        }
        if self.row < self.top {
            self.top = self.row;
        }
        if self.row >= self.top + h {
            self.top = self.row + 1 - h;
        }
        let cx = self.cursor_cells();
        if cx < self.left {
            self.left = cx.saturating_sub(4);
        }
        if cx >= self.left + w {
            self.left = cx + 1 - w + 4.min(w / 2);
        }
    }

    /// The cursor's column in cells.
    pub fn cursor_cells(&self) -> usize {
        self.lines[self.row].chars().take(self.col).map(|c| c.width().unwrap_or(0)).sum()
    }

    /// Puts the cursor on a clicked cell of the view.
    pub fn click(&mut self, row: usize, cell: usize) {
        self.row = (self.top + row).min(self.lines.len() - 1);
        let mut acc = 0;
        let mut col = 0;
        for c in self.lines[self.row].chars() {
            let w = c.width().unwrap_or(0);
            if acc + w > self.left + cell {
                break;
            }
            acc += w;
            col += 1;
        }
        self.col = col;
        self.last_kind = 0;
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn typing_new_lines_and_undo() {
        let mut e = Editor::new("");
        for c in "select *".chars() {
            e.key(k(KeyCode::Char(c)), 10);
        }
        e.key(k(KeyCode::Enter), 10);
        e.insert("  from t");
        e.key(k(KeyCode::Enter), 10);
        assert_eq!(e.text(), "select *\n  from t\n  ", "Enter keeps the indent");
        e.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 10);
        e.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 10);
        assert_eq!(e.text(), "select *\n");
        e.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 10);
        e.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 10);
        assert_eq!(e.text(), "", "typed characters undo as one step");
        e.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL), 10);
        assert_eq!(e.text(), "select *");
    }

    #[test]
    fn offsets_round_trip() {
        let mut e = Editor::new("uno\ndós\ntres");
        e.goto(8);
        assert_eq!((e.row, e.col), (1, 3));
        assert_eq!(e.offset(), 8);
        assert_eq!(e.pos_of(10), (2, 1));
        e.replace(4, 8, "dos");
        assert_eq!(e.text(), "uno\ndos\ntres");
        assert_eq!(e.offset(), 7);
    }

    #[test]
    fn word_moves_and_deletes() {
        let mut e = Editor::new("select nombre, email");
        e.key(k(KeyCode::End), 10);
        e.key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT), 10);
        assert_eq!(e.text(), "select nombre, ");
        e.key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT), 10);
        assert_eq!(e.col, 7);
    }
}
