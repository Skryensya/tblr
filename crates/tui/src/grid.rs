//! How a grid of rows looks on screen: a cell cursor, the scroll, columns as wide as what they hold (up to a limit)
//! and numbers to the right. The rows themselves and their pending changes belong to the workspace; this is only
//! the view, measured again when the rows change. Only what's on screen is drawn, so ten thousand rows move as fast
//! as ten.

use tblr_application::workspace::Data;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const MAX_COL: usize = 40;
const SAMPLE: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct GridView {
    pub widths: Vec<usize>,
    pub numeric: Vec<bool>,
    pub row: usize,
    pub col: usize,
    pub top: usize,
    pub left: usize,
    /// The rows measured: their revision and how many.
    rev: u64,
    measured: usize,
    rows: usize,
    cols: usize,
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

impl GridView {
    /// Measures what changed since the last time: everything when the rows were replaced, only the new ones when
    /// more were appended (so the columns never jump while loading more).
    pub fn sync(&mut self, d: &Data) {
        if d.rev != self.rev || d.columns.len() != self.widths.len() {
            *self = GridView {
                widths: d.columns.iter().map(|c| c.width().clamp(4, MAX_COL)).collect(),
                numeric: vec![true; d.columns.len()],
                row: self.row,
                col: self.col,
                top: self.top,
                left: self.left,
                rev: d.rev,
                ..Default::default()
            };
            let mut seen = vec![false; d.columns.len()];
            self.measure(d, 0, &mut seen);
            for (i, s) in seen.iter().enumerate() {
                if !s {
                    self.numeric[i] = false; // only NULLs: nothing says it's a number
                }
            }
        } else if d.rows.len() > self.measured {
            let mut seen = vec![true; d.columns.len()];
            self.measure(d, self.measured, &mut seen);
        }
        self.measured = d.rows.len();
        self.rows = d.rows.len();
        self.cols = d.columns.len();
        self.row = self.row.min(self.rows.saturating_sub(1));
        self.col = self.col.min(self.cols.saturating_sub(1));
    }

    fn measure(&mut self, d: &Data, from: usize, seen: &mut [bool]) {
        for r in d.rows.iter().skip(from).take(SAMPLE) {
            for (i, v) in r.iter().enumerate().take(self.widths.len()) {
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
    }

    pub fn move_by(&mut self, dr: isize, dc: isize) {
        let rmax = self.rows.saturating_sub(1) as isize;
        let cmax = self.cols.saturating_sub(1) as isize;
        self.row = (self.row as isize + dr).clamp(0, rmax.max(0)) as usize;
        self.col = (self.col as isize + dc).clamp(0, cmax.max(0)) as usize;
    }

    pub fn home(&mut self) {
        self.row = 0;
        self.top = 0;
    }

    /// The gutter with the row numbers: as wide as the biggest number.
    pub fn gutter(&self) -> usize {
        self.rows.max(1).to_string().len() + 1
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
            self.top = self.top.min(self.rows.saturating_sub(h.min(self.rows)));
        }
        if self.col < self.left {
            self.left = self.col;
        }
        let room = w.saturating_sub(self.gutter());
        while self.left < self.col {
            let used: usize = self.widths[self.left..=self.col].iter().map(|w| w + 1).sum();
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
        for c in self.left..self.widths.len() {
            if x >= w {
                break;
            }
            out.push((c, x, self.widths[c].min(w - x)));
            x += self.widths[c] + 1;
        }
        out
    }

    /// The cell at a click (x, y from the grid's top-left, the header on row 0): (row or None for the header, col).
    pub fn at(&self, x: usize, y: usize, w: usize) -> Option<(Option<usize>, usize)> {
        let col = self.visible(w).into_iter().find(|(_, cx, cw)| x >= *cx && x < cx + cw + 1).map(|v| v.0)?;
        if y == 0 {
            return Some((None, col));
        }
        let r = self.top + y - 1;
        (r < self.rows).then_some((Some(r), col))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> Data {
        let rows = (0..100).map(|i| vec![Some(i.to_string()), Some(format!("nombre {i}")), if i % 2 == 0 { None } else { Some("a\nb".into()) }]).collect();
        Data::new(vec!["id".into(), "nombre".into(), "nota".into()], rows)
    }

    #[test]
    fn widths_and_numbers() {
        let mut g = GridView::default();
        g.sync(&data());
        assert_eq!(g.widths, vec![4, 9, 4]);
        assert_eq!(g.numeric, vec![true, false, false]);
        assert_eq!(flat("a\nb\tc\x1b"), "a↵b c");
        assert_eq!(cut("abcdef", 4), "abc…");
    }

    #[test]
    fn follows_the_cursor_and_keeps_it_after_new_rows() {
        let d = data();
        let mut g = GridView::default();
        g.sync(&d);
        g.move_by(50, 2);
        g.follow(10, 12);
        assert_eq!((g.top, g.left), (41, 2));
        g.sync(&d);
        assert_eq!(g.row, 50, "the same rows: the cursor stays");
        g.move_by(-100, -100);
        g.follow(10, 80);
        assert_eq!((g.row, g.col, g.top, g.left), (0, 0, 0, 0));
    }
}
