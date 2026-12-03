//! Keys. What's on top takes them first (a modal, a field, a list, a menu, the ? page); then the screen. While
//! typing, letters are text: only ctrl, ⌥ and Esc/Enter do something. A capital with no meaning of its own acts as
//! its lowercase, so a Shift left on by accident doesn't make the app go deaf.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Focus, PickAct, PromptKind, Screen, TabKind, TreeRow, View, untilde};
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
                None if crate::dsn::parse(s).is_some() => self.new_connection(Some(s)),
                None => self.say("Pega una dirección postgres://… o mysql://… para crear una conexión"),
            }
            return;
        }
        if self.tree.filtering && self.focus == Focus::Tree {
            self.tree.filter.insert(s);
            self.tree.sel = 0;
            return;
        }
        if let Some(id) = self.current_id() {
            if let Some(q) = self.query_tab(id) {
                q.editor.insert(s);
                q.popup = None;
                self.focus = Focus::Editor;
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
                self.set_filter(tab, v.trim().to_string());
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
                let conn = self.sess.as_ref().map(|s| s.profile.id.clone()).unwrap_or_default();
                let mut all = crate::config::load_saved();
                all.retain(|s| !(s.name == name && s.conn == conn));
                all.push(crate::config::Saved { name: name.clone(), sql: sql.clone(), conn });
                match crate::config::store_saved(&all) {
                    Ok(()) => self.say(format!("Guardada como «{name}»: está en h")),
                    Err(e) => self.fail(e),
                }
            }
            PromptKind::ExportFile { format } => {
                let path = std::path::PathBuf::from(untilde(&v));
                if path.exists() {
                    p.err = Some("Ese archivo ya existe: elige otro nombre".into());
                    self.prompt = Some(p);
                    return;
                }
                if !path.parent().is_some_and(|d| d.as_os_str().is_empty() || d.is_dir()) {
                    p.err = Some("Esa carpeta no existe".into());
                    self.prompt = Some(p);
                    return;
                }
                let f = *format;
                self.export_to(f, Some(path));
            }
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
            "q" | "Q" => self.quit = true,
            "?" => self.help = Some(0),
            "up" | "k" | "K" => self.conn_sel = self.conn_sel.saturating_sub(1),
            "down" | "j" | "J" => self.conn_sel = (self.conn_sel + 1).min(n.saturating_sub(1)),
            "g" | "home" => self.conn_sel = 0,
            "G" | "end" => self.conn_sel = n.saturating_sub(1),
            "enter" => {
                if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                    self.connect(p, false);
                }
            }
            "n" | "N" => self.new_connection(None),
            "e" | "E" => self.edit_connection(),
            "d" | "delete" => self.delete_connection(),
            "D" => self.duplicate_connection(),
            "t" | "T" => {
                if let Some(p) = self.profiles.get(self.conn_sel).cloned() {
                    self.connect(p, true);
                }
            }
            "esc" => {
                if self.pending.take().is_some() {
                    self.say("Conexión cancelada");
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

    fn work_key(&mut self, k: KeyEvent) {
        let key = name(&k);
        // what works while typing, too
        match key.as_str() {
            "ctrl+k" => return self.palette(),
            "ctrl+w" => return self.run_cmd(Cmd::CloseTab),
            "f5" | "ctrl+e" | "ctrl+enter" => return self.run_cmd(Cmd::Run),
            "f6" => return self.run_cmd(Cmd::RunAll),
            "ctrl+x" => return self.run_cmd(Cmd::Explain),
            _ => {}
        }
        if self.focus == Focus::Tree && self.tree.filtering {
            return self.filter_key(k);
        }
        if self.focus == Focus::Editor && self.is_query() {
            return self.editor_key(k);
        }
        // the keys of a list or a grid
        let lower = key.to_lowercase();
        match key.as_str() {
            "q" => return self.run_cmd(Cmd::Quit),
            "?" => return self.run_cmd(Cmd::Help),
            ":" => return self.palette(),
            "/" => return self.run_cmd(Cmd::SearchTree),
            "c" => return self.run_cmd(Cmd::Connections),
            "n" => return self.run_cmd(Cmd::NewQuery),
            "h" => return self.run_cmd(Cmd::History),
            "p" => return self.run_cmd(Cmd::Options),
            "b" => return self.run_cmd(Cmd::Databases),
            "]" => return self.run_cmd(Cmd::NextTab),
            "[" => return self.run_cmd(Cmd::PrevTab),
            ">" => return self.run_cmd(Cmd::Wider),
            "<" => return self.run_cmd(Cmd::Narrower),
            "tab" => return self.next_focus(1),
            "backtab" => return self.next_focus(-1),
            d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit() && c != '0') => {
                return self.switch_tab(d.parse::<usize>().unwrap() - 1);
            }
            _ => {}
        }
        match self.focus {
            Focus::Tree => self.tree_key(&key, &lower),
            Focus::Content | Focus::Result => self.grid_key(&key),
            Focus::Editor => {}
        }
    }

    fn is_query(&self) -> bool {
        matches!(self.current().map(|t| &t.kind), Some(TabKind::Query(_)))
    }

    /// Tab: the tree, the tab's content (in a query: the editor, then the results).
    fn next_focus(&mut self, d: i32) {
        let order: Vec<Focus> = match self.current().map(|t| &t.kind) {
            Some(TabKind::Query(q)) if q.result.as_ref().is_some_and(|r| r.has_rows) => vec![Focus::Tree, Focus::Editor, Focus::Result],
            Some(TabKind::Query(_)) => vec![Focus::Tree, Focus::Editor],
            Some(TabKind::Table(_)) => vec![Focus::Tree, Focus::Content],
            None => vec![Focus::Tree],
        };
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0) as i32;
        self.focus = order[((i + d).rem_euclid(order.len() as i32)) as usize];
    }

    fn filter_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc => {
                self.tree.filtering = false;
                self.tree.filter.set("");
                self.tree.sel = 0;
            }
            KeyCode::Enter => {
                self.tree.filtering = false;
                if self.tree.filter.value().trim().is_empty() {
                    return;
                }
                // ⏎ with one table found opens it
                if let Some(TreeRow::Table(s, t)) = self.tree.selected() {
                    let (schema, name) = (self.tree.schemas[s].name.clone(), self.tree.table(s, t).map(|x| x.name.clone()).unwrap_or_default());
                    self.open_table(&schema, &name, None);
                }
            }
            KeyCode::Up => self.tree.sel = self.tree.sel.saturating_sub(1),
            KeyCode::Down => self.tree.sel = (self.tree.sel + 1).min(self.tree.rows().len().saturating_sub(1)),
            _ => {
                if self.tree.filter.key(k) {
                    // the first table that matches is chosen
                    let rows = self.tree.rows();
                    self.tree.sel = rows.iter().position(|r| matches!(r, TreeRow::Table(..))).unwrap_or(0);
                    self.tree.top = 0;
                }
            }
        }
    }

    fn tree_key(&mut self, key: &str, lower: &str) {
        let rows = self.tree.rows();
        let n = rows.len();
        match lower {
            "up" | "k" => self.tree.sel = self.tree.sel.saturating_sub(1),
            "down" | "j" => self.tree.sel = (self.tree.sel + 1).min(n.saturating_sub(1)),
            "pgup" => self.tree.sel = self.tree.sel.saturating_sub(10),
            "pgdn" => self.tree.sel = (self.tree.sel + 10).min(n.saturating_sub(1)),
            "home" => self.tree.sel = 0,
            "end" => self.tree.sel = n.saturating_sub(1),
            "g" if key == "g" => self.tree.sel = 0,
            "g" => self.tree.sel = n.saturating_sub(1),
            "enter" | "right" | "l" | " " => self.tree_open(lower == "enter"),
            "left" => self.tree_close(),
            "esc" if !self.tree.filter.is_empty() => {
                // the tree is the start: esc only clears its search
                self.tree.filter.set("");
                self.tree.sel = 0;
            }
            "m" => self.tree_menu(self.tree_w / 2, 4 + (self.tree.sel.saturating_sub(self.tree.top)) as u16),
            "r" => self.run_cmd(Cmd::Reload),
            "s" => {
                if let Some(TreeRow::Table(s, t)) = self.tree.selected() {
                    let (schema, name) = (self.tree.schemas[s].name.clone(), self.tree.table(s, t).map(|x| x.name.clone()).unwrap_or_default());
                    self.open_table(&schema, &name, Some(View::Structure));
                }
            }
            _ => {}
        }
    }

    pub fn tree_open(&mut self, enter: bool) {
        match self.tree.selected() {
            Some(TreeRow::Schema(i)) => {
                let s = &mut self.tree.schemas[i];
                if enter && s.expanded {
                    s.expanded = false;
                    return;
                }
                s.expanded = true;
                let name = s.name.clone();
                if s.tables.is_none() {
                    self.load_tables(&name);
                }
                if !self.columns.contains_key(&name) {
                    self.use_columns(&name);
                }
            }
            Some(TreeRow::Table(s, t)) => {
                let (schema, name) = (self.tree.schemas[s].name.clone(), self.tree.table(s, t).map(|x| x.name.clone()).unwrap_or_default());
                self.open_table(&schema, &name, None);
            }
            _ => {}
        }
    }

    fn use_columns(&mut self, schema: &str) {
        self.columns.entry(schema.to_string()).or_default();
        self.request_columns(schema);
    }

    fn tree_close(&mut self) {
        match self.tree.selected() {
            Some(TreeRow::Schema(i)) => self.tree.schemas[i].expanded = false,
            Some(TreeRow::Table(s, _)) | Some(TreeRow::Note(s)) => {
                self.tree.schemas[s].expanded = false;
                let rows = self.tree.rows();
                self.tree.sel = rows.iter().position(|r| *r == TreeRow::Schema(s)).unwrap_or(0);
            }
            None => {}
        }
    }

    pub fn tree_menu(&mut self, x: u16, y: u16) {
        use crate::app::Menu;
        let items = match self.tree.selected() {
            Some(TreeRow::Table(s, t)) => {
                let schema = self.tree.schemas[s].name.clone();
                let Some(item) = self.tree.table(s, t).cloned() else { return };
                let e = self.engine();
                let q = crate::db::qtable(e, &schema, &item.name);
                let (s1, s2, s3, s4, n1, n2) = (schema.clone(), schema.clone(), schema.clone(), schema.clone(), item.name.clone(), item.name.clone());
                let select = format!("SELECT * FROM {q} LIMIT 100;");
                let name = item.name.clone();
                vec![
                    Menu::item("Abrir", "⏎", move |a| a.open_table(&s1, &n1, None)),
                    Menu::item("Ver la estructura", "s", move |a| a.open_table(&s2, &n2, Some(View::Structure))),
                    Menu::item("Nueva consulta con SELECT", "", move |a| a.new_query(&select)),
                    Menu::sep(),
                    Menu::item("Copiar el nombre", "y", move |a| match crate::app::copy_text(&name) {
                        Ok(()) => a.say("Nombre copiado"),
                        Err(e) => a.fail(e),
                    }),
                    Menu::item("Usar el esquema en el editor", "", move |a| a.use_schema(s3)),
                    Menu::item("Recargar el árbol", "r", move |a| {
                        let _ = s4;
                        a.reload_tree()
                    }),
                ]
            }
            Some(TreeRow::Schema(i)) | Some(TreeRow::Note(i)) => {
                let schema = self.tree.schemas[i].name.clone();
                let s2 = schema.clone();
                vec![
                    Menu::item("Usar en el editor", "", move |a| a.use_schema(schema)),
                    Menu::item("Recargar el árbol", "r", move |a| {
                        let _ = s2;
                        a.reload_tree()
                    }),
                ]
            }
            None => return,
        };
        let title = match self.tree.selected() {
            Some(TreeRow::Table(s, t)) => self.tree.table(s, t).map(|x| x.name.clone()).unwrap_or_default(),
            Some(TreeRow::Schema(i)) | Some(TreeRow::Note(i)) => self.tree.schemas[i].name.clone(),
            None => String::new(),
        };
        self.menu = Some(Menu { title, items, sel: 0, x, y });
        self.place_menu();
    }

    /// Keeps a menu on screen, moved left or up when it doesn't fit where it was asked.
    pub fn place_menu(&mut self) {
        let (w, h) = (self.w, self.h);
        if let Some(m) = self.menu.as_mut() {
            let mw = (m.items.iter().map(|i| unicode_width::UnicodeWidthStr::width(i.label.as_str()) + i.key.len() + 6).max().unwrap_or(10).max(m.title.len() + 6)) as u16;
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
        let is_table = matches!(self.current().map(|t| &t.kind), Some(TabKind::Table(_)));
        // a table's other views scroll
        if let Some(id) = self.current_id() {
            if let Some(t) = self.table_tab(id) {
                if t.view() != View::Data {
                    match key {
                        "up" | "k" => t.scroll = t.scroll.saturating_sub(1),
                        "down" | "j" => t.scroll += 1,
                        "pgup" => t.scroll = t.scroll.saturating_sub(page as usize),
                        "pgdn" | " " => t.scroll += page as usize,
                        "g" | "home" => t.scroll = 0,
                        "v" => self.run_cmd(Cmd::NextView),
                        "V" => {
                            t.view = Some(View::ALL[(View::ALL.iter().position(|v| *v == t.view()).unwrap_or(0) + 3) % 4]);
                        }
                        "esc" => self.focus = Focus::Tree,
                        "r" | "R" => self.run_cmd(Cmd::Reload),
                        "y" => {
                            if let Some(ddl) = t.meta.as_ref().map(|m| m.ddl.clone()) {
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
            }
        }
        let Some(g) = self.grid_mut() else {
            if key == "esc" {
                self.focus = if is_table { Focus::Tree } else { Focus::Editor };
            }
            return;
        };
        match key {
            "up" | "k" | "K" => g.move_by(-1, 0),
            "down" | "j" | "J" => g.move_by(1, 0),
            "left" | "h" | "H" => g.move_by(0, -1),
            "right" | "l" | "L" => g.move_by(0, 1),
            "pgup" => g.move_by(-page, 0),
            "pgdn" | " " => g.move_by(page, 0),
            "g" => g.move_by(-(g.rows.len() as isize), 0),
            "G" => g.move_by(g.rows.len() as isize, 0),
            "home" => g.move_by(0, -(g.columns.len() as isize)),
            "end" => g.move_by(0, g.columns.len() as isize),
            "enter" => return self.run_cmd(Cmd::ViewCell),
            "y" => return self.run_cmd(Cmd::CopyCell),
            "Y" => return self.run_cmd(Cmd::CopyRow),
            "x" | "X" => return self.run_cmd(Cmd::Export),
            "m" | "M" => return self.grid_menu(self.w / 2, self.h / 3),
            "esc" => {
                self.focus = if is_table { Focus::Tree } else { Focus::Editor };
                return;
            }
            "e" if is_table => return self.run_cmd(Cmd::EditCell),
            "w" | "W" if is_table => return self.run_cmd(Cmd::SaveEdits),
            "u" | "U" if is_table => return self.run_cmd(Cmd::UndoEdit),
            "f" if is_table => return self.run_cmd(Cmd::Filter),
            "F" if is_table => return self.run_cmd(Cmd::ClearFilter),
            "o" | "O" if is_table => return self.run_cmd(Cmd::Sort),
            "v" if is_table => return self.run_cmd(Cmd::NextView),
            "V" if is_table => {
                if let Some(id) = self.current_id() {
                    if let Some(t) = self.table_tab(id) {
                        t.view = Some(View::Ddl);
                    }
                }
                return;
            }
            "r" | "R" if is_table => return self.run_cmd(Cmd::Reload),
            "i" | "I" if !is_table => {
                self.focus = Focus::Editor;
                return;
            }
            _ => return,
        }
        if is_table {
            self.more_rows();
        }
    }

    pub fn grid_mut(&mut self) -> Option<&mut crate::grid::Grid> {
        let tab = self.tabs.get_mut(self.active)?;
        match &mut tab.kind {
            TabKind::Table(t) if t.view() == View::Data => Some(&mut t.grid),
            TabKind::Query(q) => q.result.as_mut().filter(|r| r.has_rows).map(|r| &mut r.grid),
            _ => None,
        }
    }

    pub fn grid_menu(&mut self, x: u16, y: u16) {
        use crate::app::Menu;
        let is_table = matches!(self.current().map(|t| &t.kind), Some(TabKind::Table(t)) if !t.is_view);
        let e = self.engine();
        let Some(g) = self.grid_mut() else { return };
        if g.rows.is_empty() {
            return;
        }
        let col = g.columns.get(g.col).cloned().unwrap_or_default();
        let val = g.current().map(String::from);
        let mut items = vec![
            Menu::item("Ver la celda", "⏎", |a| a.run_cmd(Cmd::ViewCell)),
            Menu::item("Copiar la celda", "y", |a| a.run_cmd(Cmd::CopyCell)),
            Menu::item("Copiar la fila", "Y", |a| a.run_cmd(Cmd::CopyRow)),
            Menu::item("Copiar la fila como INSERT", "", |a| a.run_cmd(Cmd::CopyInsert)),
        ];
        if is_table {
            let filter = match &val {
                None => format!("{} IS NULL", crate::db::qi(e, &col)),
                Some(v) => format!("{} = {}", crate::db::qi(e, &col), crate::db::lit(e, v)),
            };
            items.push(Menu::sep());
            items.push(Menu::item("Editar la celda", "e", |a| a.run_cmd(Cmd::EditCell)));
            items.push(Menu::item("Poner NULL", "", |a| a.run_cmd(Cmd::SetNull)));
            items.push(Menu::item("Filtrar por este valor", "", move |a| {
                if let Some(id) = a.current_id() {
                    a.set_filter(id, filter);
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
        let Some(id) = self.current_id() else { return };
        // the suggestions, when they show
        let popup = self.query_tab(id).is_some_and(|q| q.popup.is_some());
        if popup {
            match key.as_str() {
                "tab" | "enter" if key == "tab" => {
                    self.accept_suggestion();
                    self.suggest(false);
                    return;
                }
                "up" | "down" => {
                    if let Some(p) = self.query_tab(id).and_then(|q| q.popup.as_mut()) {
                        let n = p.items.len();
                        p.sel = if key == "up" { (p.sel + n - 1) % n } else { (p.sel + 1) % n };
                    }
                    return;
                }
                "esc" => {
                    if let Some(q) = self.query_tab(id) {
                        q.popup = None;
                    }
                    return;
                }
                _ => {}
            }
        }
        match key.as_str() {
            "esc" => {
                self.focus = Focus::Tree;
                return;
            }
            "ctrl+l" => return self.run_cmd(Cmd::Format),
            "ctrl+space" | "ctrl+ " => return self.suggest(true),
            "tab" => {
                // at the end of a word: suggest; elsewhere: indent
                let word_before = self.query_tab(id).is_some_and(|q| {
                    let line = &q.editor.lines[q.editor.row];
                    line.chars().take(q.editor.col).last().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
                });
                if word_before {
                    self.suggest(true);
                    if self.query_tab(id).is_some_and(|q| q.popup.as_ref().is_some_and(|p| p.items.len() == 1)) {
                        self.accept_suggestion();
                    }
                    return;
                }
            }
            _ => {}
        }
        let Some(q) = self.query_tab(id) else { return };
        let typed = matches!(k.code, KeyCode::Char(_)) && !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let edited_back = matches!(k.code, KeyCode::Backspace);
        if !q.editor.key(k, page) {
            // ↓ on the last line goes to the results
            if k.code == KeyCode::Down && q.result.as_ref().is_some_and(|r| r.has_rows) {
                self.focus = Focus::Result;
            }
            return;
        }
        q.error_at = None;
        if typed || (edited_back && q.popup.is_some()) {
            let c = match k.code {
                KeyCode::Char(c) => c,
                _ => 'a',
            };
            if c.is_alphanumeric() || c == '_' || c == '.' {
                self.suggest(false);
            } else if let Some(q) = self.query_tab(id) {
                q.popup = None;
            }
        } else if let Some(q) = self.query_tab(id) {
            q.popup = None;
        }
    }
}
