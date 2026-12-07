//! The mouse does what the keys do, never alone: a click chooses, a double click opens, a right click opens the
//! menu of what's under it, the wheel scrolls what's under the pointer (not what has the focus), and dragging the
//! tree's edge changes its width (remembered). Each click lands on the rectangle exactly where it was drawn.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::app::{App, Focus, Screen, TreeRow};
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
            MouseEventKind::Drag(MouseButton::Left) => self.diagram_drag(x, y),
            MouseEventKind::Up(MouseButton::Left) => self.diagram_release(),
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
        if self.dumps_panel.is_some() {
            return self.dumps_key(if d < 0 { "up" } else { "down" });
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
        let id = self.current_id();
        let Some(o) = self.ws_mut() else { return };
        if inside(h.tree, x, y) {
            let n = o.tree_rows().len();
            let t = &mut o.tree;
            t.top = (t.top as isize + d).clamp(0, n.saturating_sub(1) as isize) as usize;
            t.sel = t.sel.clamp(t.top, (t.top + h.tree.height as usize).saturating_sub(1)).min(n.saturating_sub(1));
        } else if inside(h.diagram, x, y) {
            self.diagram_wheel(d, false);
        } else if inside(h.grid, x, y) || inside(h.result, x, y) {
            let row = o.grid().map(|(g, _, _)| {
                g.move_by(d, 0);
                g.row
            });
            if let (Some(row), Some(id)) = (row, id) {
                o.ws.more_rows(id, row);
            }
        } else if inside(h.editor, x, y) {
            if let Some(ed) = id.and_then(|id| o.view(id).editor.as_mut()) {
                let max = ed.lines.len().saturating_sub(1);
                ed.top = (ed.top as isize + d).clamp(0, max as isize) as usize;
                ed.row = ed.row.clamp(ed.top, (ed.top + h.editor.height as usize).saturating_sub(1).min(max));
            }
        } else if let Some(id) = id {
            let v = o.view(id);
            v.scroll = (v.scroll as isize + d).max(0) as usize;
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
        if let Some(p) = self.dumps_panel.as_mut() {
            match p.rows.iter().find(|(r, _)| inside(*r, x, y)) {
                Some((_, i)) => {
                    p.sel = *i;
                    if double {
                        self.dumps_key("enter");
                    }
                }
                None if !inside(p.area, x, y) => self.dumps_panel = None,
                None => {}
            }
            return;
        }
        if self.menu.is_none() && inside(h.dumps, x, y) {
            self.open_dumps();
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
                        self.open_connection(p);
                    }
                }
                b'e' => self.edit_connection(),
                b't' => {
                    if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                        self.connect(p, crate::app::Purpose::Test);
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
                    self.open_connection(p);
                }
            }
        }
    }

    fn click_work(&mut self, x: u16, y: u16, double: bool, h: &crate::app::Hits) {
        if let Some((_, i)) = h.conns.iter().find(|(r, _)| inside(*r, x, y)) {
            self.switch_to(*i);
            return;
        }
        if let Some((_, i)) = h.tabs.iter().find(|(r, _)| inside(*r, x, y)) {
            self.switch_tab(*i);
            return;
        }
        if h.tree_edge > 0 && x == h.tree_edge && y > 0 && y + 1 < self.h {
            self.dragging = true;
            return;
        }
        let Some(o) = self.ws_mut() else { return };
        if inside(h.tree, x, y) {
            o.focus = Focus::Tree;
            o.tree.filtering = false;
            let i = o.tree.top + (y - h.tree.y) as usize;
            if i < o.tree_rows().len() {
                let again = i == o.tree.sel;
                o.tree.sel = i;
                // a click on a schema opens or closes it; on a table, a second click opens it
                match o.tree_selected() {
                    Some(TreeRow::Schema(_)) => self.tree_open(true),
                    Some(TreeRow::Table(..)) if double || again => self.tree_open(true),
                    _ => {}
                }
            }
            return;
        }
        if h.tree.width > 0 && y == h.tree.y.saturating_sub(1) && x >= h.tree.x && x < h.tree.right() {
            o.focus = Focus::Tree;
            o.tree.filtering = true;
            o.ws.load_all_tables();
            return;
        }
        if let Some((_, v)) = h.views.iter().find(|(r, _)| inside(*r, x, y)) {
            if let Some(tv) = self.tab_view() {
                tv.view = *v;
                tv.scroll = 0;
            }
            self.set_focus(Focus::Content);
            return;
        }
        if inside(h.popup, x, y) {
            let row = (y.saturating_sub(h.popup.y + 1)) as usize;
            if let Some(p) = self.tab_view().and_then(|v| v.popup.as_mut()) {
                let top = p.sel.saturating_sub(p.items.len().min(8) - 1);
                if top + row < p.items.len() {
                    p.sel = top + row;
                }
            }
            self.accept_suggestion();
            return;
        }
        if inside(h.diagram, x, y) {
            self.diagram_click(x, y, double);
            return;
        }
        let in_grid = inside(h.grid, x, y);
        let in_result = inside(h.result, x, y);
        if in_grid || in_result {
            let area = if in_grid { h.grid } else { h.result };
            self.set_focus(if in_grid { Focus::Content } else { Focus::Result });
            let id = self.current_id();
            let Some(o) = self.ws_mut() else { return };
            let Some((g, _, _)) = o.grid() else { return };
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
                    if let Some(id) = id {
                        o.ws.more_rows(id, r);
                    }
                    if double || again {
                        self.run_cmd(Cmd::ViewCell);
                    }
                }
                None => {}
            }
            return;
        }
        if inside(h.editor, x, y) {
            self.set_focus(Focus::Editor);
            if let Some(v) = self.tab_view() {
                v.popup = None;
                if let Some(ed) = v.editor.as_mut() {
                    ed.click((y - h.editor.y) as usize, (x.saturating_sub(h.editor.x + 5)) as usize);
                }
            }
            return;
        }
        if x >= self.tree_w && y > 0 && y + 1 < self.h && self.is_table_tab() {
            self.set_focus(Focus::Content);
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
        let Some(o) = self.ws_mut() else { return };
        if inside(h.tree, x, y) {
            let i = o.tree.top + (y - h.tree.y) as usize;
            if i < o.tree_rows().len() {
                o.tree.sel = i;
                o.focus = Focus::Tree;
                self.tree_menu(x, y);
            }
            return;
        }
        let in_grid = inside(h.grid, x, y);
        if in_grid || inside(h.result, x, y) {
            let area = if in_grid { h.grid } else { h.result };
            o.focus = if in_grid { Focus::Content } else { Focus::Result };
            if let Some((g, _, _)) = o.grid() {
                if let Some((Some(r), c)) = g.at((x - area.x) as usize, (y - area.y) as usize, area.width as usize) {
                    g.row = r;
                    g.col = c;
                    self.grid_menu(x, y);
                }
            }
        }
    }
}
