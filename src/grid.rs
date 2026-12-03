//! The results grid: a cell cursor that moves with the arrows, columns as wide as what they hold (up to a limit),
//! numbers to the right, NULL told apart from an empty text, line breaks shown as ↵. Only what's on screen is
//! drawn, so ten thousand rows move as fast as ten. Edited cells wait in `pending` until they're saved.

use std::collections::BTreeMap;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::db::Row;

pub const MAX_COL: usize = 40;
const SAMPLE: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct Grid {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    pub widths: Vec<usize>,
    pub numeric: Vec<bool>,
    pub row: usize,
    pub col: usize,
    pub top: usize,
    pub left: usize,
    /// Edited cells not saved yet: (row, column) → the new value (None is NULL).
    pub pending: BTreeMap<(usize, usize), Option<String>>,
}

/// A value on one row: line breaks as ↵, tabs as a space, nothing that moves the terminal's cursor.
pub fn flat(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' => Some('↵'),
            '\r' => None,
            '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// s cut to w cells, with … when it doesn't fit.
pub fn cut(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.push('…');
    out
}

fn looks_numeric(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.len() < 40 && t.parse::<f64>().is_ok() && !t.starts_with('+')
}

impl Grid {
    pub fn new(columns: Vec<String>, rows: Vec<Row>) -> Grid {
        let mut g = Grid { widths: columns.iter().map(|c| c.width().clamp(4, MAX_COL)).collect(), numeric: vec![true; columns.len()], columns, ..Default::default() };
        g.measure(&rows);
        g.rows = rows;
        g
    }

    /// Widens the columns for new rows (never narrows, so the grid doesn't jump while loading more).
    fn measure(&mut self, rows: &[Row]) {
        let mut seen = vec![false; self.columns.len()];
        for r in rows.iter().take(SAMPLE) {
            for (i, v) in r.iter().enumerate().take(self.columns.len()) {
                match v {
                    Some(s) => {
                        self.widths[i] = self.widths[i].max(flat(s).width().min(MAX_COL));
                        if !looks_numeric(s) {
                            self.numeric[i] = false;
                        }
                        seen[i] = true;
                    }
                    None => self.widths[i] = self.widths[i].max(4),
                }
            }
        }
        for (i, s) in seen.iter().enumerate() {
            if !s && self.rows.is_empty() {
                self.numeric[i] = false; // only NULLs so far: nothing says it's a number
            }
        }
    }

    pub fn append(&mut self, rows: Vec<Row>) {
        self.measure(&rows);
        self.rows.extend(rows);
    }

    /// The value a cell shows: its edit if it has one.
    pub fn value(&self, r: usize, c: usize) -> Option<&str> {
        if let Some(v) = self.pending.get(&(r, c)) {
            return v.as_deref();
        }
        self.rows.get(r).and_then(|row| row.get(c)).and_then(|v| v.as_deref())
    }

    pub fn original(&self, r: usize, c: usize) -> Option<&str> {
        self.rows.get(r).and_then(|row| row.get(c)).and_then(|v| v.as_deref())
    }

    pub fn current(&self) -> Option<&str> {
        self.value(self.row, self.col)
    }

    pub fn move_by(&mut self, dr: isize, dc: isize) {
        if self.rows.is_empty() && self.columns.is_empty() {
            return;
        }
        let rmax = self.rows.len().saturating_sub(1) as isize;
        let cmax = self.columns.len().saturating_sub(1) as isize;
        self.row = (self.row as isize + dr).clamp(0, rmax.max(0)) as usize;
        self.col = (self.col as isize + dc).clamp(0, cmax.max(0)) as usize;
    }

    /// The gutter with the row numbers: as wide as the biggest number.
    pub fn gutter(&self) -> usize {
        self.rows.len().max(1).to_string().len() + 1
    }

    /// Scrolls so the cursor's cell is inside h rows of w cells.
    pub fn follow(&mut self, h: usize, w: usize) {
        if h > 0 {
            if self.row < self.top {
                self.top = self.row;
            }
            if self.row >= self.top + h {
                self.top = self.row + 1 - h;
            }
            self.top = self.top.min(self.rows.len().saturating_sub(h.min(self.rows.len())));
        }
        if self.col < self.left {
            self.left = self.col;
        }
        let room = w.saturating_sub(self.gutter());
        while self.left < self.col {
            let used: usize = (self.left..=self.col).map(|i| self.widths[i] + 1).sum();
            if used <= room {
                break;
            }
            self.left += 1;
        }
    }

    /// The columns on screen from `left`: (column, x from the grid's left, width). The last one may be cut.
    pub fn visible(&self, w: usize) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::new();
        let mut x = self.gutter();
        for c in self.left..self.columns.len() {
            if x >= w {
                break;
            }
            let cw = self.widths[c].min(w - x);
            out.push((c, x, cw));
            x += self.widths[c] + 1;
        }
        out
    }

    /// The cell at a click (x, y from the grid's top-left, the header on row 0).
    pub fn at(&self, x: usize, y: usize, w: usize) -> Option<(Option<usize>, usize)> {
        let col = self.visible(w).into_iter().find(|(_, cx, cw)| x >= *cx && x < cx + cw + 1).map(|v| v.0)?;
        if y == 0 {
            return Some((None, col));
        }
        let r = self.top + y - 1;
        (r < self.rows.len()).then_some((Some(r), col))
    }

    /// A row as tab-separated values, the way a spreadsheet takes a paste.
    pub fn row_tsv(&self, r: usize) -> String {
        (0..self.columns.len()).map(|c| self.value(r, c).unwrap_or("NULL").replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g() -> Grid {
        let rows = (0..100).map(|i| vec![Some(i.to_string()), Some(format!("nombre {i}")), if i % 2 == 0 { None } else { Some("a\nb".into()) }]).collect();
        Grid::new(vec!["id".into(), "nombre".into(), "nota".into()], rows)
    }

    #[test]
    fn widths_and_numbers() {
        let g = g();
        assert_eq!(g.widths, vec![4, 9, 4]);
        assert_eq!(g.numeric, vec![true, false, false]);
        assert_eq!(flat("a\nb\tc\x1b"), "a↵b c");
        assert_eq!(cut("abcdef", 4), "abc…");
    }

    #[test]
    fn follows_the_cursor() {
        let mut g = g();
        g.move_by(50, 2);
        g.follow(10, 12);
        assert_eq!(g.top, 41);
        assert_eq!(g.left, 2, "only the cursor's column fits");
        g.move_by(-100, -100);
        g.follow(10, 80);
        assert_eq!((g.row, g.col, g.top, g.left), (0, 0, 0, 0));
    }

    #[test]
    fn pending_edits_show() {
        let mut g = g();
        g.pending.insert((0, 1), None);
        assert_eq!(g.value(0, 1), None);
        assert_eq!(g.original(0, 1), Some("nombre 0"));
        assert_eq!(g.row_tsv(1), "1\tnombre 1\ta b");
    }
}
