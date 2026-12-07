//! Keys. What's on top takes them first (a modal, a field, a list, a menu, the ? page); then the screen. While
//! typing, letters are text: only ctrl, ⌥ and Esc/Enter do something. A capital with no meaning of its own acts as
//! its lowercase, so a Shift left on by accident doesn't make the app go deaf.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tblr_application::workspace::TabKind;

use crate::app::{App, Focus, Menu, PickAct, PromptKind, Screen, TreeRow, View};
use crate::cmds::Cmd;
use crate::conn::Val;

fn ctrl(k: &KeyEvent, c: char) -> bool {
    k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char(c)
}

/// The key as a short name: "a", "A", "enter", "ctrl+e", "f6".
fn name(k: &KeyEvent) -> String {
    let base = match k.code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "backtab".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::PageUp => "pgup".into(),
        KeyCode::PageDown => "pgdn".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::F(n) => format!("f{n}"),
        _ => String::new(),
    };
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        format!("ctrl+{base}")
    } else if k.modifiers.contains(KeyModifiers::ALT) {
        format!("alt+{base}")
    } else {
        base
    }
}

impl App {
    pub fn on_key(&mut self, k: KeyEvent) {
        self.dirty = true;
        // ⌘ never falls on the plain key (⌘R isn't r)
        if k.modifiers.contains(KeyModifiers::SUPER) {
            if k.code == KeyCode::Char('r') || k.code == KeyCode::Char('R') {
                self.run_cmd(Cmd::Restart);
            }
            return;
        }
        if ctrl(&k, 'c') {
            if !self.cancel() && self.modal.is_none() && self.prompt.is_none() {
                self.say("ctrl c cancela una consulta en curso; q sale");
            }
            return;
        }
        if ctrl(&k, 'r') && self.modal.is_none() {
            self.run_cmd(Cmd::Restart);
            return;
        }
        if self.modal.is_some() {
            return self.modal_key(k);
        }
        if self.prompt.is_some() {
            return self.prompt_key(k);
        }
        if self.picker.is_some() {
            return self.picker_key(k);
        }
        if self.viewer.is_some() {
            return self.viewer_key(k);
        }
        if self.menu.is_some() {
            return self.menu_key(k);
        }
        if self.dumps_panel.is_some() {
            return self.dumps_key(&name(&k));
        }
        if let Some(top) = self.help {
            match k.code {
                KeyCode::Up | KeyCode::Char('k') => self.help = Some(top.saturating_sub(1)),
                KeyCode::Down | KeyCode::Char('j') => self.help = Some(top + 1),
                _ => self.help = None,
            }
            return;
        }
        match self.screen {
            Screen::Conns if self.form.is_some() => self.form_key(k),
            Screen::Conns => self.conns_key(k),
            Screen::Work => self.work_key(k),
        }
    }

    pub fn on_paste(&mut self, s: &str) {
        self.dirty = true;
        if let Some(p) = self.prompt.as_mut() {
            p.input.insert(s);
            return;
        }
        if let Some(p) = self.picker.as_mut() {
            p.input.insert(s);
            p.refilter();
            return;
        }
        if self.screen == Screen::Conns {
            match self.form.as_mut() {
                Some(f) => {
                    if !f.paste_address(s) {
                        if let Some(i) = f.focused_field() {
                            if let Val::Text(inp) = &mut f.fields[i].val {
                                inp.insert(s);
                                f.dirty = true;
                            }
                        }
                    }
                }
                None if tblr_domain::address::parse(s).is_some() => self.new_connection(Some(s)),
                None => self.say("Pega una dirección postgres://… o mysql://… para crear una conexión"),
            }
            return;
        }
        let Some(o) = self.ws_mut() else { return };
        if o.tree.filtering && o.focus == Focus::Tree {
            o.tree.filter.insert(s);
            o.tree.sel = 0;
            return;
        }
        if let Some(v) = self.tab_view() {
            if let Some(ed) = v.editor.as_mut() {
                ed.insert(s);
                v.popup = None;
                self.set_focus(Focus::Editor);
            }
        }
    }

    // ---- on top ------------------------------------------------------------ //

    fn modal_key(&mut self, k: KeyEvent) {
        let Some(m) = self.modal.as_mut() else { return };
        let n = m.buttons.len();
        match k.code {
            KeyCode::Left | KeyCode::BackTab | KeyCode::Char('h') => m.sel = (m.sel + n - 1) % n,
            KeyCode::Right | KeyCode::Tab | KeyCode::Char('l') => m.sel = (m.sel + 1) % n,
            KeyCode::Enter | KeyCode::Char(' ') => {
                let i = m.sel;
                self.press_modal(i);
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                let last = n - 1;
                self.press_modal(last);
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => self.modal = None,
            _ => {}
        }
    }

    pub fn press_modal(&mut self, i: usize) {
        let Some(mut m) = self.modal.take() else { return };
        if i < m.buttons.len() {
            if let Some(a) = m.buttons.swap_remove(i).action {
                a(self);
            }
        }
    }

    fn prompt_key(&mut self, k: KeyEvent) {
        let Some(p) = self.prompt.as_mut() else { return };
        match k.code {
            KeyCode::Esc => {
                self.prompt = None;
            }
            KeyCode::Enter => self.submit_prompt(),
            _ => {
                p.input.key(k);
                p.err = None;
            }
        }
    }

    fn submit_prompt(&mut self) {
        let Some(mut p) = self.prompt.take() else { return };
        let v = p.input.value();
        match &mut p.kind {
            PromptKind::Filter { tab } => {
                let tab = *tab;
                self.set_filter(tab, v.trim());
            }
            PromptKind::Cell { tab, row, col } => {
                let (tab, row, col) = (*tab, *row, *col);
                self.set_cell(tab, row, col, Some(v));
            }
            PromptKind::SaveQuery { sql } => {
                let name = v.trim().to_string();
                if name.is_empty() {
                    p.err = Some("Ponle un nombre".into());
                    self.prompt = Some(p);
                    return;
                }
                let sql = sql.clone();
                if let Some(o) = self.ws_mut() {
                    o.ws.save_query(&name, &sql);
                }
            }
            PromptKind::DumpFile { .. } | PromptKind::DumpDatabase { .. } => self.dump_prompt_done(p),
            PromptKind::OpenScript => self.open_script_done(p),
            PromptKind::Phrase { phrase, action } => {
                if v.trim() == phrase.as_str() {
                    if let Some(a) = action.take() {
                        a(self);
                    }
                } else {
                    self.say("No coincide: no se hizo nada");
                }
            }
        }
    }

    fn picker_key(&mut self, k: KeyEvent) {
        let Some(p) = self.picker.as_mut() else { return };
        let n = p.shown.len();
        match k.code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Up => p.sel = p.sel.saturating_sub(1),
            KeyCode::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => p.sel = p.sel.saturating_sub(10),
            KeyCode::PageDown => p.sel = (p.sel + 10).min(n.saturating_sub(1)),
            KeyCode::Enter => self.pick(),
            _ => {
                if p.input.key(k) {
                    p.refilter();
                }
            }
        }
    }

    pub fn pick(&mut self) {
        let Some(p) = self.picker.take() else { return };
        let Some(item) = p.chosen().cloned() else { return };
        match item.act {
            PickAct::Cmd(c) => self.run_cmd(c),
            PickAct::Insert(sql) => self.insert_sql(sql),
            PickAct::Database(db) => self.switch_database(db),
            PickAct::Switch(i) => self.switch_to(i),
            PickAct::Open(id) => {
                if let Some(p) = self.profiles.iter().find(|p| p.id == id).cloned() {
                    self.open_connection(p);
                }
            }
            PickAct::Manage => self.manage_connections(),
        }
    }

    fn viewer_key(&mut self, k: KeyEvent) {
        let Some(v) = self.viewer.as_mut() else { return };
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => v.top = v.top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => v.top += 1,
            KeyCode::PageUp => v.top = v.top.saturating_sub(10),
            KeyCode::PageDown | KeyCode::Char(' ') => v.top += 10,
            KeyCode::Char('y') | KeyCode::Char('c') => {
                let text = v.copy.clone();
                match crate::app::copy_text(&text) {
                    Ok(()) => self.say("Celda copiada"),
                    Err(e) => self.fail(e),
                }
            }
            _ => self.viewer = None,
        }
    }

    fn menu_key(&mut self, k: KeyEvent) {
        let Some(m) = self.menu.as_mut() else { return };
        let n = m.items.len();
        let step = |m: &mut crate::app::Menu, d: isize| {
            for _ in 0..n {
                m.sel = ((m.sel as isize + d).rem_euclid(n as isize)) as usize;
                if m.items[m.sel].action.is_some() {
                    break;
                }
            }
        };
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('m') => self.menu = None,
            KeyCode::Up | KeyCode::Char('k') => step(m, -1),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => step(m, 1),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let i = m.sel;
                self.run_menu(i);
            }
            KeyCode::Char(c) => {
                let key = c.to_string();
                if let Some(i) = m.items.iter().position(|it| it.key == key && it.action.is_some()) {
                    self.run_menu(i);
                }
            }
            _ => {}
        }
    }

    pub fn run_menu(&mut self, i: usize) {
        let Some(mut m) = self.menu.take() else { return };
        if i < m.items.len() {
            if let Some(a) = m.items.swap_remove(i).action {
                a(self);
            }
        }
    }

    // ---- the connections --------------------------------------------------- //

    fn conns_key(&mut self, k: KeyEvent) {
        let n = self.profiles.len();
        let key = name(&k);
        match key.as_str() {
            "q" | "Q" => self.run_cmd(Cmd::Quit),
            "?" => self.help = Some(0),
            "up" | "k" | "K" => self.conn_sel = self.conn_sel.saturating_sub(1),
            "down" | "j" | "J" => self.conn_sel = (self.conn_sel + 1).min(n.saturating_sub(1)),
            "g" | "home" => self.conn_sel = 0,
            "G" | "end" => self.conn_sel = n.saturating_sub(1),
            "enter" => {
                if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                    self.open_connection(p);
                }
            }
            "n" | "N" => self.new_connection(None),
            "e" | "E" => self.edit_connection(),
            "d" | "delete" => self.delete_connection(),
            "D" => self.duplicate_connection(),
            "t" | "T" => {
                if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                    self.connect(p, crate::app::Purpose::Test);
                }
            }
            "esc" => {
                if !self.pending.is_empty() {
                    self.pending.clear();
                    self.say("Conexión cancelada");
                } else {
                    self.leave_connections();
                }
            }
            "p" | "P" => self.options(),
            ":" | "ctrl+k" => self.palette(),
            _ => {}
        }
    }

    fn form_key(&mut self, k: KeyEvent) {
        let Some(f) = self.form.as_mut() else { return };
        let rows = f.rows();
        let field = f.focused_field();
        let key = name(&k);
        match key.as_str() {
            "esc" => return self.close_form(),
            "tab" | "down" => f.focus = (f.focus + 1).min(rows - 1),
            "backtab" | "up" => f.focus = f.focus.saturating_sub(1),
            "ctrl+e" => return self.form_button(2),
            _ => {}
        }
        if matches!(key.as_str(), "tab" | "down" | "backtab" | "up") {
            return;
        }
        let Some(f) = self.form.as_mut() else { return };
        match field {
            None => match key.as_str() {
                // the buttons row: ← → choose, ⏎ presses
                "left" => f.button = (f.button + 2) % 3,
                "right" => f.button = (f.button + 1) % 3,
                "enter" | " " => {
                    let b = f.button;
                    self.form_button(b);
                }
                _ => {}
            },
            Some(i) => match &mut f.fields[i].val {
                Val::Text(inp) => {
                    if key == "enter" {
                        f.focus = (f.focus + 1).min(rows - 1);
                    } else if inp.key(k) {
                        f.dirty = true;
                        f.result = None;
                    }
                }
                Val::Choice(..) | Val::Toggle(_) => match key.as_str() {
                    "left" | "h" => f.change(i, -1),
                    "right" | "l" | " " => f.change(i, 1),
                    "enter" => f.focus = (f.focus + 1).min(rows - 1),
                    _ => {}
                },
            },
        }
    }

    // ---- connected --------------------------------------------------------- //

    // ---- connected --------------------------------------------------------- //

    fn work_key(&mut self, k: KeyEvent) {
        let key = name(&k);
        // what works while typing, too
        match key.as_str() {
            "ctrl+k" => return self.palette(),
            "ctrl+w" => return self.run_cmd(Cmd::CloseTab),
            "ctrl+o" => return self.run_cmd(Cmd::Reconnect),
            "ctrl+d" => return self.run_cmd(Cmd::CloseConn),
            "f5" | "ctrl+e" | "ctrl+enter" => return self.run_cmd(Cmd::Run),
            "f6" => return self.run_cmd(Cmd::RunAll),
            "ctrl+x" => return self.run_cmd(Cmd::Explain),
            _ => {}
        }
        let Some(o) = self.ws() else { return };
        let (focus, filtering) = (o.focus, o.tree.filtering);
        if focus == Focus::Tree && filtering {
            return self.filter_key(k);
        }
        if focus == Focus::Editor && self.is_query_tab() {
            return self.editor_key(k);
        }
        if focus == Focus::Content && matches!(self.current_kind(), Some(TabKind::Diagram(_))) && self.diagram_key(&key) {
            return;
        }
        // the keys of a list or a grid
        match key.as_str() {
            "q" => return self.run_cmd(Cmd::Quit),
            "?" => return self.run_cmd(Cmd::Help),
            ":" => return self.palette(),
            "/" => return self.run_cmd(Cmd::SearchTree),
            "c" | "C" => return self.run_cmd(Cmd::Switch),
            "{" => return self.run_cmd(Cmd::PrevConn),
            "}" => return self.run_cmd(Cmd::NextConn),
            "n" => return self.run_cmd(Cmd::NewQuery),
            "h" => return self.run_cmd(Cmd::History),
            "p" => return self.run_cmd(Cmd::Options),
            "b" => return self.run_cmd(Cmd::Databases),
            "d" => return self.run_cmd(Cmd::Diagram),
            "]" => return self.run_cmd(Cmd::NextTab),
            "[" => return self.run_cmd(Cmd::PrevTab),
            "D" => return self.run_cmd(Cmd::Dumps),
            ">" => return self.run_cmd(Cmd::Wider),
            "<" => return self.run_cmd(Cmd::Narrower),
            "tab" => return self.next_focus(1),
            "backtab" => return self.next_focus(-1),
            d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit() && c != '0') => {
                return self.switch_tab(d.parse::<usize>().unwrap() - 1);
            }
            _ => {}
        }
        match focus {
            Focus::Tree => self.tree_key(&key),
            Focus::Content | Focus::Result => self.grid_key(&key),
            Focus::Editor => {}
        }
    }

    /// Tab: the tree, the tab's content (in a query: the editor, then the results).
    fn next_focus(&mut self, d: i32) {
        let has_rows = matches!(self.current_kind(), Some(TabKind::Query(q)) if q.result.as_ref().is_some_and(|r| r.data.is_some()));
        let order: Vec<Focus> = match self.current_kind() {
            Some(TabKind::Query(_)) if has_rows => vec![Focus::Tree, Focus::Editor, Focus::Result],
            Some(TabKind::Query(_)) => vec![Focus::Tree, Focus::Editor],
            Some(TabKind::Table(_)) | Some(TabKind::Diagram(_)) => vec![Focus::Tree, Focus::Content],
            None => vec![Focus::Tree],
        };
        let i = order.iter().position(|f| *f == self.focus()).unwrap_or(0) as i32;
        self.set_focus(order[((i + d).rem_euclid(order.len() as i32)) as usize]);
    }

    fn filter_key(&mut self, k: KeyEvent) {
        let Some(o) = self.ws_mut() else { return };
        match k.code {
            KeyCode::Esc => {
                o.tree.filtering = false;
                o.tree.filter.set("");
                o.tree.sel = 0;
            }
            KeyCode::Enter => {
                o.tree.filtering = false;
                if o.tree.filter.value().trim().is_empty() {
                    return;
                }
                // ⏎ on a table found opens it
                if let Some(t) = o.tree_selected().and_then(|r| o.tree_table(r)) {
                    self.open_table(&t, None);
                }
            }
            KeyCode::Up => o.tree.sel = o.tree.sel.saturating_sub(1),
            KeyCode::Down => o.tree.sel = (o.tree.sel + 1).min(o.tree_rows().len().saturating_sub(1)),
            _ => {
                if o.tree.filter.key(k) {
                    // the first table that matches is chosen
                    let rows = o.tree_rows();
                    o.tree.sel = rows.iter().position(|r| matches!(r, TreeRow::Table(..))).unwrap_or(0);
                    o.tree.top = 0;
                }
            }
        }
    }

    fn tree_key(&mut self, key: &str) {
        let lower = key.to_lowercase();
        let Some(o) = self.ws_mut() else { return };
        let n = o.tree_rows().len();
        let t = &mut o.tree;
        match lower.as_str() {
            "up" | "k" => t.sel = t.sel.saturating_sub(1),
            "down" | "j" => t.sel = (t.sel + 1).min(n.saturating_sub(1)),
            "pgup" => t.sel = t.sel.saturating_sub(10),
            "pgdn" => t.sel = (t.sel + 10).min(n.saturating_sub(1)),
            "home" => t.sel = 0,
            "end" => t.sel = n.saturating_sub(1),
            "g" if key == "g" => t.sel = 0,
            "g" => t.sel = n.saturating_sub(1),
            "enter" | "right" | "l" | " " => self.tree_open(lower == "enter"),
            "left" => self.tree_close(),
            // the tree is the start: esc only clears its search
            "esc" if !t.filter.is_empty() => {
                t.filter.set("");
                t.sel = 0;
            }
            "m" => {
                let y = 4 + (t.sel.saturating_sub(t.top)) as u16;
                self.tree_menu(self.tree_w / 2, y);
            }
            "r" => self.run_cmd(Cmd::Reload),
            "x" => {
                let y = 4 + (t.sel.saturating_sub(t.top)) as u16;
                self.tree_export_menu(self.tree_w / 2, y);
            }
            "s" => {
                if let Some(t) = o.tree_selected().and_then(|r| o.tree_table(r)) {
                    self.open_table(&t, Some(View::Structure));
                }
            }
            _ => {}
        }
    }

    /// ⏎ or → on the tree: a schema opens (⏎ again closes it), a table opens in its tab.
    pub fn tree_open(&mut self, enter: bool) {
        let Some(o) = self.ws_mut() else { return };
        match o.tree_selected() {
            Some(TreeRow::Schema(i)) => {
                let s = &o.ws.catalog.schemas[i];
                let (name, open) = (s.name.clone(), !(enter && s.expanded));
                o.ws.expand(&name, open);
            }
            Some(r @ TreeRow::Table(..)) => {
                if let Some(t) = o.tree_table(r) {
                    self.open_table(&t, None);
                }
            }
            _ => {}
        }
    }

    fn tree_close(&mut self) {
        let Some(o) = self.ws_mut() else { return };
        match o.tree_selected() {
            Some(TreeRow::Schema(i)) => {
                let name = o.ws.catalog.schemas[i].name.clone();
                o.ws.expand(&name, false);
            }
            Some(TreeRow::Table(s, _)) | Some(TreeRow::Note(s)) => {
                let name = o.ws.catalog.schemas[s].name.clone();
                o.ws.expand(&name, false);
                let rows = o.tree_rows();
                o.tree.sel = rows.iter().position(|r| *r == TreeRow::Schema(s)).unwrap_or(0);
            }
            None => {}
        }
    }

    pub fn tree_menu(&mut self, x: u16, y: u16) {
        let e = self.engine();
        let Some(o) = self.ws() else { return };
        let Some(row) = o.tree_selected() else { return };
        let Some(schema) = o.tree_schema(row) else { return };
        let (title, items) = match o.tree_table(row) {
            Some(t) => {
                let select = format!("SELECT * FROM {} LIMIT 100;", e.table(&t));
                let (t1, t2, name, s1) = (t.clone(), t.clone(), t.name.clone(), schema.clone());
                (
                    t.name.clone(),
                    vec![
                        Menu::item("Abrir", "⏎", move |a| a.open_table(&t1, None)),
                        Menu::item("Ver la estructura", "s", move |a| a.open_table(&t2, Some(View::Structure))),
                        Menu::item("Nueva consulta con SELECT", "", move |a| a.new_query(&select)),
                        Menu::sep(),
                        Menu::item("Copiar el nombre", "y", move |a| match crate::app::copy_text(&name) {
                            Ok(()) => a.say("Nombre copiado"),
                            Err(e) => a.fail(e),
                        }),
                        Menu::item("Usar el esquema en el editor", "", move |a| {
                            if let Some(o) = a.ws_mut() {
                                o.ws.use_schema(&s1);
                            }
                        }),
                        Menu::item("Recargar el árbol", "r", |a| a.run_cmd(Cmd::Reload)),
                        Menu::sep(),
                        Menu::item("Exportar…", "x", |a| a.run_cmd(Cmd::Export)),
                    ],
                )
            }
            None => {
                let (s1, s2) = (schema.clone(), schema.clone());
                (
                    schema,
                    vec![
                        Menu::item("Usar en el editor", "", move |a| {
                            if let Some(o) = a.ws_mut() {
                                o.ws.use_schema(&s1);
                            }
                        }),
                        Menu::item("Recargar el árbol", "r", |a| a.run_cmd(Cmd::Reload)),
                        Menu::sep(),
                        Menu::item(if e == tblr_domain::connection::Engine::Mysql { "Dump de esta base (SQL)…" } else { "Dump de toda la base (SQL)…" }, "x", move |a| a.ask_database_dump(Some(s2))),
                    ],
                )
            }
        };
        self.menu = Some(Menu { title, items, sel: 0, x, y });
        self.place_menu();
    }

    /// x on the tree: a table's rows to a file, or the whole database.
    pub fn tree_export_menu(&mut self, x: u16, y: u16) {
        let Some(o) = self.ws() else { return };
        let Some(row) = o.tree_selected() else { return };
        let schema = o.tree_schema(row);
        match o.tree_table(row) {
            Some(t) => {
                let title = format!("Exportar {}", t.name);
                let items = self.dump_items(Some(t));
                self.menu = Some(Menu { title, items, sel: 0, x, y });
                self.place_menu();
            }
            None => self.ask_database_dump(schema),
        }
    }

    /// Keeps a menu on screen, moved left or up when it doesn't fit where it was asked.
    pub fn place_menu(&mut self) {
        let (w, h) = (self.w, self.h);
        if let Some(m) = self.menu.as_mut() {
            let mw =
                (m.items.iter().map(|i| unicode_width::UnicodeWidthStr::width(i.label.as_str()) + i.key.len() + 6).max().unwrap_or(10).max(m.title.len() + 6))
                    as u16;
            let mh = m.items.len() as u16 + 2;
            m.x = m.x.min(w.saturating_sub(mw));
            m.y = m.y.min(h.saturating_sub(mh)).max(1);
            while m.items.get(m.sel).is_some_and(|i| i.action.is_none()) {
                m.sel += 1;
            }
        }
    }

    fn grid_key(&mut self, key: &str) {
        let page = self.h.saturating_sub(8).max(1) as isize;
        let is_table = self.is_table_tab();
        let id = self.current_id();
        // a table's other views scroll
        if is_table && self.tab_view().is_some_and(|v| v.view != View::Data) {
            let Some(v) = self.tab_view() else { return };
            match key {
                "up" | "k" => v.scroll = v.scroll.saturating_sub(1),
                "down" | "j" => v.scroll += 1,
                "pgup" => v.scroll = v.scroll.saturating_sub(page as usize),
                "pgdn" | " " => v.scroll += page as usize,
                "g" | "home" => v.scroll = 0,
                "v" => v.view = v.view.next(1),
                "V" => v.view = v.view.next(-1),
                "esc" => self.set_focus(Focus::Tree),
                "r" | "R" => self.run_cmd(Cmd::Reload),
                "y" => {
                    let ddl = self.ws().and_then(|o| o.ws.table(id?)).and_then(|t| t.meta.as_ref()).map(|m| m.ddl.clone());
                    if let Some(ddl) = ddl {
                        match crate::app::copy_text(&ddl) {
                            Ok(()) => self.say("DDL copiado"),
                            Err(e) => self.fail(e),
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        let back = if is_table { Focus::Tree } else { Focus::Editor };
        let Some(o) = self.ws_mut() else { return };
        let Some((g, _, _)) = o.grid() else {
            if key == "esc" {
                self.set_focus(back);
            }
            return;
        };
        let (rows, cols) = (isize::MAX / 4, isize::MAX / 4);
        match key {
            "up" | "k" | "K" => g.move_by(-1, 0),
            "down" | "j" | "J" => g.move_by(1, 0),
            "left" | "h" | "H" => g.move_by(0, -1),
            "right" | "l" | "L" => g.move_by(0, 1),
            "pgup" => g.move_by(-page, 0),
            "pgdn" | " " => g.move_by(page, 0),
            "g" => g.move_by(-rows, 0),
            "G" => g.move_by(rows, 0),
            "home" => g.move_by(0, -cols),
            "end" => g.move_by(0, cols),
            "enter" => return self.run_cmd(Cmd::ViewCell),
            "y" => return self.run_cmd(Cmd::CopyCell),
            "Y" => return self.run_cmd(Cmd::CopyRow),
            "x" | "X" => return self.run_cmd(Cmd::Export),
            "m" | "M" => return self.grid_menu(self.w / 2, self.h / 3),
            "esc" => return self.set_focus(back),
            "e" if is_table => return self.run_cmd(Cmd::EditCell),
            "w" | "W" if is_table => return self.run_cmd(Cmd::SaveEdits),
            "u" | "U" if is_table => return self.run_cmd(Cmd::UndoEdit),
            "f" if is_table => return self.run_cmd(Cmd::Filter),
            "F" if is_table => return self.run_cmd(Cmd::ClearFilter),
            "o" | "O" if is_table => return self.run_cmd(Cmd::Sort),
            "v" if is_table => return self.run_cmd(Cmd::NextView),
            "V" if is_table => {
                if let Some(v) = self.tab_view() {
                    v.view = View::Ddl;
                }
                return;
            }
            "r" | "R" if is_table => return self.run_cmd(Cmd::Reload),
            "i" | "I" if !is_table => return self.set_focus(Focus::Editor),
            _ => return,
        }
        let row = g.row;
        if let (true, Some(id)) = (is_table, id) {
            o.ws.more_rows(id, row);
        }
    }

    pub fn grid_menu(&mut self, x: u16, y: u16) {
        let e = self.engine();
        let editable = matches!(self.current_kind(), Some(TabKind::Table(t)) if !t.is_view);
        let Some(o) = self.ws_mut() else { return };
        let Some((_, _, col, val)) = o.cell() else { return };
        let mut items = vec![
            Menu::item("Ver la celda", "⏎", |a| a.run_cmd(Cmd::ViewCell)),
            Menu::item("Copiar la celda", "y", |a| a.run_cmd(Cmd::CopyCell)),
            Menu::item("Copiar la fila", "Y", |a| a.run_cmd(Cmd::CopyRow)),
            Menu::item("Copiar la fila como INSERT", "", |a| a.run_cmd(Cmd::CopyInsert)),
        ];
        if editable {
            let filter = match &val {
                None => format!("{} IS NULL", e.quote(&col)),
                Some(v) => format!("{} = {}", e.quote(&col), e.literal(v)),
            };
            items.push(Menu::sep());
            items.push(Menu::item("Editar la celda", "e", |a| a.run_cmd(Cmd::EditCell)));
            items.push(Menu::item("Poner NULL", "", |a| a.run_cmd(Cmd::SetNull)));
            items.push(Menu::item("Filtrar por este valor", "", move |a| {
                if let Some(id) = a.current_id() {
                    a.set_filter(id, &filter);
                }
            }));
            items.push(Menu::item("Ordenar por la columna", "o", |a| a.run_cmd(Cmd::Sort)));
        }
        items.push(Menu::sep());
        items.push(Menu::item("Exportar…", "x", |a| a.run_cmd(Cmd::Export)));
        self.menu = Some(Menu { title: col, items, sel: 0, x, y });
        self.place_menu();
    }

    fn editor_key(&mut self, k: KeyEvent) {
        let key = name(&k);
        let page = self.h.saturating_sub(10).max(1) as usize;
        // the suggestions, when they show
        if self.tab_view().is_some_and(|v| v.popup.is_some()) {
            match key.as_str() {
                "tab" => {
                    self.accept_suggestion();
                    self.suggest(false);
                    return;
                }
                "up" | "down" => {
                    if let Some(p) = self.tab_view().and_then(|v| v.popup.as_mut()) {
                        let n = p.items.len();
                        p.sel = if key == "up" { (p.sel + n - 1) % n } else { (p.sel + 1) % n };
                    }
                    return;
                }
                "esc" => {
                    if let Some(v) = self.tab_view() {
                        v.popup = None;
                    }
                    return;
                }
                _ => {}
            }
        }
        match key.as_str() {
            "esc" => return self.set_focus(Focus::Tree),
            "ctrl+l" => return self.run_cmd(Cmd::Format),
            "ctrl+space" | "ctrl+ " => return self.suggest(true),
            "tab" => {
                // at the end of a word: suggest; elsewhere: indent
                let word_before = self.editor().is_some_and(|ed| {
                    let line = &ed.lines[ed.row];
                    line.chars().take(ed.col).last().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
                });
                if word_before {
                    self.suggest(true);
                    if self.tab_view().is_some_and(|v| v.popup.as_ref().is_some_and(|p| p.items.len() == 1)) {
                        self.accept_suggestion();
                    }
                    return;
                }
            }
            _ => {}
        }
        let has_rows = matches!(self.current_kind(), Some(TabKind::Query(q)) if q.result.as_ref().is_some_and(|r| r.data.is_some()));
        let Some(v) = self.tab_view() else { return };
        let Some(ed) = v.editor.as_mut() else { return };
        let typed = matches!(k.code, KeyCode::Char(_)) && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let backspace = k.code == KeyCode::Backspace;
        if !ed.key(k, page) {
            // ↓ on the last line goes to the results
            if k.code == KeyCode::Down && has_rows {
                self.set_focus(Focus::Result);
            }
            return;
        }
        let had_popup = v.popup.is_some();
        v.popup = None;
        if let Some(id) = self.current_id() {
            if let Some(q) = self.ws_mut().and_then(|o| o.ws.query_mut(id)) {
                q.error_at = None;
            }
        }
        let word = match k.code {
            KeyCode::Char(c) => c.is_alphanumeric() || c == '_' || c == '.',
            _ => false,
        };
        if (typed && word) || (backspace && had_popup) {
            self.suggest(false);
        }
    }
}
