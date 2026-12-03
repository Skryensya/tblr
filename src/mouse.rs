//! The mouse does what the keys do, never alone: a click chooses, a double click opens, a right click opens the
//! menu of what's under it, the wheel scrolls what's under the pointer (not what has the focus), and dragging the
//! tree's edge changes its width (remembered). Each click lands on the rectangle exactly where it was drawn.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::app::{App, Focus, Screen, TabKind, View};
use crate::cmds::Cmd;

fn inside(r: Rect, x: u16, y: u16) -> bool {
    r.contains(Position::new(x, y))
}

impl App {
    pub fn on_mouse(&mut self, m: MouseEvent) {
        self.dirty = true;
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::ScrollUp => self.wheel(x, y, -3),
            MouseEventKind::ScrollDown => self.wheel(x, y, 3),
            MouseEventKind::Down(MouseButton::Left) => {
                let double = self.last_click.0.elapsed() < Duration::from_millis(400) && self.last_click.1 == x && self.last_click.2 == y;
                self.last_click = (Instant::now(), x, y);
                self.click(x, y, double);
            }
            MouseEventKind::Down(MouseButton::Right) => self.right_click(x, y),
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => {
                self.tree_w = (x + 1).clamp(18, self.w.saturating_sub(30).max(18));
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging => {
                self.dragging = false;
                self.settings.tree_width = self.tree_w;
                self.settings.save();
            }
            _ => {}
        }
    }

    fn wheel(&mut self, x: u16, y: u16, d: isize) {
        if self.modal.is_some() || self.menu.is_some() || self.prompt.is_some() {
            return;
        }
        if let Some(t) = self.help.as_mut() {
            *t = (*t as isize + d).max(0) as usize;
            return;
        }
        if let Some(v) = self.viewer.as_mut() {
            v.top = (v.top as isize + d).max(0) as usize;
            return;
        }
        if let Some(p) = self.picker.as_mut() {
            p.sel = (p.sel as isize + d).clamp(0, p.shown.len().saturating_sub(1) as isize) as usize;
            return;
        }
        if self.screen == Screen::Conns {
            if inside(self.hits.conn_list, x, y) {
                self.conn_sel = (self.conn_sel as isize + d.signum()).clamp(0, self.profiles.len().saturating_sub(1) as isize) as usize;
            }
            return;
        }
        let h = self.hits.clone();
        if inside(h.tree, x, y) {
            let n = self.tree.rows().len();
            self.tree.top = (self.tree.top as isize + d).clamp(0, n.saturating_sub(1) as isize) as usize;
            self.tree.sel = self.tree.sel.clamp(self.tree.top, (self.tree.top + h.tree.height as usize).saturating_sub(1)).min(n.saturating_sub(1));
        } else if inside(h.grid, x, y) || inside(h.result, x, y) {
            if let Some(g) = self.grid_mut() {
                g.move_by(d, 0);
            }
            self.more_rows();
        } else if inside(h.editor, x, y) {
            if let Some(id) = self.current_id() {
                if let Some(q) = self.query_tab(id) {
                    let max = q.editor.lines.len().saturating_sub(1);
                    q.editor.top = (q.editor.top as isize + d).clamp(0, max as isize) as usize;
                    q.editor.row = q.editor.row.clamp(q.editor.top, (q.editor.top + h.editor.height as usize).saturating_sub(1).min(max));
                }
            }
        } else if let Some(id) = self.current_id() {
            if let Some(t) = self.table_tab(id) {
                if t.view() != View::Data {
                    t.scroll = (t.scroll as isize + d).max(0) as usize;
                }
            }
        }
    }

    fn click(&mut self, x: u16, y: u16, double: bool) {
        let h = self.hits.clone();
        if self.modal.is_some() {
            if let Some((_, i)) = h.modal_buttons.iter().find(|(r, _)| inside(*r, x, y)) {
                self.press_modal(*i);
            } else if !inside(h.modal, x, y) {
                self.modal = None; // a click outside says no
            }
            return;
        }
        if self.prompt.is_some() {
            if !inside(h.prompt, x, y) {
                self.prompt = None;
            }
            return;
        }
        if let Some(p) = self.picker.as_mut() {
            if inside(h.picker_list, x, y) {
                // rows include section headings: find the item drawn on this row
                let row = (y - h.picker_list.y) as usize;
                let q = p.input.value();
                let mut line = 0usize;
                let mut last = "";
                for (k, &i) in p.shown.iter().enumerate().skip(p.top) {
                    let it = &p.items[i];
                    if it.section != last && !it.section.is_empty() && q.is_empty() {
                        last = it.section;
                        line += 1;
                    }
                    if line == row {
                        p.sel = k;
                        self.pick();
                        return;
                    }
                    line += 1;
                }
            } else if !inside(h.picker, x, y) {
                self.picker = None;
            }
            return;
        }
        if self.viewer.is_some() || self.help.is_some() {
            self.viewer = None;
            self.help = None;
            return;
        }
        if let Some(m) = self.menu.as_ref() {
            if inside(h.menu, x, y) {
                let i = (y.saturating_sub(h.menu.y + 1)) as usize;
                if y > h.menu.y && i < m.items.len() && m.items[i].action.is_some() {
                    self.run_menu(i);
                }
            } else {
                self.menu = None; // a click outside closes it, doing nothing
            }
            return;
        }
        match self.screen {
            Screen::Conns => self.click_conns(x, y, double, &h),
            Screen::Work => self.click_work(x, y, double, &h),
        }
    }

    fn click_conns(&mut self, x: u16, y: u16, double: bool, h: &crate::app::Hits) {
        if let Some((_, b)) = h.form_buttons.iter().find(|(r, _)| inside(*r, x, y)) {
            if let Some(f) = self.form.as_mut() {
                f.button = *b;
            }
            self.form_button(*b);
            return;
        }
        if let Some((r, n)) = h.fields.iter().find(|(r, _)| inside(*r, x, y)) {
            if let Some(f) = self.form.as_mut() {
                f.focus = *n;
                if let Some(i) = f.focused_field() {
                    match &mut f.fields[i].val {
                        crate::conn::Val::Text(inp) => inp.click((x.saturating_sub(r.x + 18)) as usize, (r.width.saturating_sub(20)) as usize),
                        crate::conn::Val::Choice(..) | crate::conn::Val::Toggle(_) => f.change(i, 1),
                    }
                }
            }
            return;
        }
        if let Some((_, key)) = h.conn_buttons.iter().find(|(r, _)| inside(*r, x, y)) {
            match key {
                b'c' => {
                    if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                        self.connect(p, false);
                    }
                }
                b'e' => self.edit_connection(),
                b't' => {
                    if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                        self.connect(p, true);
                    }
                }
                _ => self.new_connection(None),
            }
            return;
        }
        if inside(h.conn_list, x, y) && self.form.is_none() {
            let i = h.conn_top + (y - h.conn_list.y) as usize / 3;
            if i < self.profiles.len() {
                let again = i == self.conn_sel;
                self.conn_sel = i;
                if double && again {
                    let p = self.profiles[i].clone();
                    self.connect(p, false);
                }
            }
        }
    }

    fn click_work(&mut self, x: u16, y: u16, double: bool, h: &crate::app::Hits) {
        if let Some((_, i)) = h.tabs.iter().find(|(r, _)| inside(*r, x, y)) {
            self.switch_tab(*i);
            return;
        }
        if h.tree_edge > 0 && x == h.tree_edge && y > 0 && y + 1 < self.h {
            self.dragging = true;
            return;
        }
        if inside(h.tree, x, y) {
            self.focus = Focus::Tree;
            self.tree.filtering = false;
            let i = self.tree.top + (y - h.tree.y) as usize;
            if i < self.tree.rows().len() {
                let again = i == self.tree.sel;
                self.tree.sel = i;
                // a click on a schema opens or closes it; on a table, a second click opens it
                match self.tree.selected() {
                    Some(crate::app::TreeRow::Schema(_)) => self.tree_open(true),
                    Some(crate::app::TreeRow::Table(..)) if double || again => self.tree_open(true),
                    _ => {}
                }
            }
            return;
        }
        if h.tree.width > 0 && y == h.tree.y.saturating_sub(1) && x >= h.tree.x && x < h.tree.right() {
            self.focus = Focus::Tree;
            self.tree.filtering = true;
            return;
        }
        if let Some((_, v)) = h.views.iter().find(|(r, _)| inside(*r, x, y)) {
            if let Some(id) = self.current_id() {
                if let Some(t) = self.table_tab(id) {
                    t.view = Some(*v);
                    t.scroll = 0;
                }
            }
            self.focus = Focus::Content;
            return;
        }
        if inside(h.popup, x, y) {
            if let Some(id) = self.current_id() {
                let row = (y.saturating_sub(h.popup.y + 1)) as usize;
                if let Some(p) = self.query_tab(id).and_then(|q| q.popup.as_mut()) {
                    let top = p.sel.saturating_sub(p.items.len().min(8) - 1);
                    if top + row < p.items.len() {
                        p.sel = top + row;
                    }
                }
                self.accept_suggestion();
            }
            return;
        }
        let in_grid = inside(h.grid, x, y);
        let in_result = inside(h.result, x, y);
        if in_grid || in_result {
            let area = if in_grid { h.grid } else { h.result };
            self.focus = if in_grid { Focus::Content } else { Focus::Result };
            let Some(g) = self.grid_mut() else { return };
            match g.at((x - area.x) as usize, (y - area.y) as usize, area.width as usize) {
                Some((None, c)) => {
                    g.col = c;
                    if in_grid {
                        self.run_cmd(Cmd::Sort); // a click on a header sorts by it
                    }
                }
                Some((Some(r), c)) => {
                    let again = g.row == r && g.col == c;
                    g.row = r;
                    g.col = c;
                    if double || again {
                        self.run_cmd(Cmd::ViewCell);
                    }
                    self.more_rows();
                }
                None => {}
            }
            return;
        }
        if inside(h.editor, x, y) {
            self.focus = Focus::Editor;
            if let Some(id) = self.current_id() {
                if let Some(q) = self.query_tab(id) {
                    q.popup = None;
                    q.editor.click((y - h.editor.y) as usize, (x.saturating_sub(h.editor.x + 5)) as usize);
                }
            }
            return;
        }
        if x >= self.tree_w && y > 0 && y + 1 < self.h && matches!(self.current().map(|t| &t.kind), Some(TabKind::Table(_))) {
            self.focus = Focus::Content;
        }
    }

    fn right_click(&mut self, x: u16, y: u16) {
        if self.modal.is_some() || self.prompt.is_some() || self.picker.is_some() {
            return;
        }
        self.menu = None;
        let h = self.hits.clone();
        if self.screen != Screen::Work {
            return;
        }
        if inside(h.tree, x, y) {
            let i = self.tree.top + (y - h.tree.y) as usize;
            if i < self.tree.rows().len() {
                self.tree.sel = i;
                self.focus = Focus::Tree;
                self.tree_menu(x, y);
            }
            return;
        }
        let in_grid = inside(h.grid, x, y);
        if in_grid || inside(h.result, x, y) {
            let area = if in_grid { h.grid } else { h.result };
            self.focus = if in_grid { Focus::Content } else { Focus::Result };
            if let Some(g) = self.grid_mut() {
                if let Some((Some(r), c)) = g.at((x - area.x) as usize, (y - area.y) as usize, area.width as usize) {
                    g.row = r;
                    g.col = c;
                    self.grid_menu(x, y);
                }
            }
        }
    }
}
