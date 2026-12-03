//! Every action by its name, with its key. One list feeds the command palette (: or ctrl+k), the ? page and the
//! help line, so an action is called the same everywhere.

use crate::app::{App, Focus, Menu, PickAct, PickItem, Picker, Prompt, PromptKind, TabKind, View, copy_text};
use crate::config;
use crate::export::Format;
use crate::text::Input;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Run,
    RunAll,
    Explain,
    Cancel,
    Format,
    Suggest,
    NewQuery,
    CloseTab,
    NextTab,
    PrevTab,
    History,
    SaveQuery,
    Export,
    CopyCell,
    CopyRow,
    CopyInsert,
    ViewCell,
    EditCell,
    SetNull,
    SaveEdits,
    UndoEdit,
    Filter,
    ClearFilter,
    Sort,
    Reload,
    NextView,
    Structure,
    SearchTree,
    Connections,
    Databases,
    UseSchema,
    Commit,
    Rollback,
    Options,
    ToggleSystem,
    Help,
    Palette,
    Restart,
    Quit,
    Wider,
    Narrower,
}

pub struct Info {
    pub cmd: Cmd,
    pub label: &'static str,
    pub key: &'static str,
    pub group: &'static str,
}

const fn i(cmd: Cmd, label: &'static str, key: &'static str, group: &'static str) -> Info {
    Info { cmd, label, key, group }
}

pub const ALL: &[Info] = &[
    i(Cmd::Run, "Ejecutar la sentencia bajo el cursor", "ctrl e", "Editor SQL"),
    i(Cmd::RunAll, "Ejecutar todo el script", "F6", "Editor SQL"),
    i(Cmd::Explain, "Explicar la consulta (EXPLAIN)", "ctrl x", "Editor SQL"),
    i(Cmd::Cancel, "Cancelar la consulta en curso", "ctrl c", "Editor SQL"),
    i(Cmd::Format, "Formatear el SQL", "ctrl l", "Editor SQL"),
    i(Cmd::Suggest, "Sugerir tablas y columnas", "tab", "Editor SQL"),
    i(Cmd::History, "Historial y consultas guardadas", "h", "Editor SQL"),
    i(Cmd::SaveQuery, "Guardar la consulta con un nombre", "", "Editor SQL"),
    i(Cmd::Commit, "Confirmar la transacción (COMMIT)", "", "Editor SQL"),
    i(Cmd::Rollback, "Deshacer la transacción (ROLLBACK)", "", "Editor SQL"),
    i(Cmd::ViewCell, "Ver la celda entera", "⏎", "Resultados"),
    i(Cmd::CopyCell, "Copiar la celda", "y", "Resultados"),
    i(Cmd::CopyRow, "Copiar la fila (para pegar en una hoja)", "Y", "Resultados"),
    i(Cmd::CopyInsert, "Copiar la fila como INSERT", "", "Resultados"),
    i(Cmd::Export, "Exportar (CSV, JSON, INSERT, Markdown)", "x", "Resultados"),
    i(Cmd::Filter, "Filtrar la tabla (WHERE)", "f", "Tabla"),
    i(Cmd::ClearFilter, "Quitar el filtro", "F", "Tabla"),
    i(Cmd::Sort, "Ordenar por la columna", "o", "Tabla"),
    i(Cmd::NextView, "Datos, Estructura, Índices, DDL", "v", "Tabla"),
    i(Cmd::Structure, "Ver la estructura", "", "Tabla"),
    i(Cmd::EditCell, "Editar la celda", "e", "Tabla"),
    i(Cmd::SetNull, "Poner la celda en NULL", "", "Tabla"),
    i(Cmd::SaveEdits, "Guardar los cambios", "w", "Tabla"),
    i(Cmd::UndoEdit, "Deshacer un cambio", "u", "Tabla"),
    i(Cmd::Reload, "Recargar", "r", "Tabla"),
    i(Cmd::NewQuery, "Nueva consulta", "n", "Pestañas"),
    i(Cmd::NextTab, "Pestaña siguiente", "]", "Pestañas"),
    i(Cmd::PrevTab, "Pestaña anterior", "[", "Pestañas"),
    i(Cmd::CloseTab, "Cerrar la pestaña", "ctrl w", "Pestañas"),
    i(Cmd::SearchTree, "Buscar tablas", "/", "Base"),
    i(Cmd::UseSchema, "Usar el esquema en el editor", "", "Base"),
    i(Cmd::Databases, "Cambiar de base (PostgreSQL)", "b", "Base"),
    i(Cmd::Connections, "Conexiones", "c", "Base"),
    i(Cmd::ToggleSystem, "Mostrar u ocultar los esquemas del sistema", "", "Base"),
    i(Cmd::Wider, "Árbol más ancho", ">", "Pantalla"),
    i(Cmd::Narrower, "Árbol más angosto", "<", "Pantalla"),
    i(Cmd::Options, "Opciones (tema)", "p", "Pantalla"),
    i(Cmd::Palette, "Paleta de comandos", ": ctrl k", "Pantalla"),
    i(Cmd::Help, "Todas las teclas", "?", "Pantalla"),
    i(Cmd::Restart, "Reiniciar en el sitio", "ctrl r", "Pantalla"),
    i(Cmd::Quit, "Salir", "q", "Pantalla"),
];

impl App {
    pub fn palette(&mut self) {
        let items = ALL
            .iter()
            .filter(|x| x.cmd != Cmd::Palette)
            .map(|x| PickItem { label: x.label.into(), detail: x.group.into(), key: x.key.into(), section: "", act: PickAct::Cmd(x.cmd) })
            .collect();
        self.picker = Some(Picker::new("Comandos", items));
    }

    pub fn history(&mut self) {
        let Some(conn) = self.sess.as_ref().map(|s| s.profile.id.clone()) else { return };
        let mut items: Vec<PickItem> = config::load_saved()
            .into_iter()
            .filter(|s| s.conn.is_empty() || s.conn == conn)
            .map(|s| PickItem { label: s.name.clone(), detail: config::one_line(&s.sql), key: String::new(), section: "Guardadas", act: PickAct::Insert(s.sql) })
            .collect();
        let mut seen = std::collections::HashSet::new();
        for h in config::load_history(&conn).into_iter().rev() {
            if !seen.insert(h.sql.clone()) {
                continue;
            }
            let state = if h.ok { String::new() } else { " · falló".into() };
            items.push(PickItem { label: config::one_line(&h.sql), detail: format!("{}{state}", config::when(h.ts)), key: String::new(), section: "Historial", act: PickAct::Insert(h.sql) });
            if items.len() > 500 {
                break;
            }
        }
        if items.is_empty() {
            self.say("Aún no hay historial: lo que ejecutes queda aquí");
            return;
        }
        self.picker = Some(Picker::new("Historial", items));
    }

    /// Puts SQL from the history in the query tab: in place of an empty one, else after what's there.
    pub fn insert_sql(&mut self, sql: String) {
        let Some(id) = self.current_id() else {
            self.new_query(&sql);
            return;
        };
        match self.query_tab(id) {
            Some(q) if q.editor.is_blank() => {
                q.editor.set_text(&sql);
                q.editor.goto(sql.len());
            }
            Some(q) => {
                let t = q.editor.text();
                let at = t.len();
                let sep = if t.ends_with('\n') { "\n" } else { "\n\n" };
                q.editor.replace(at, at, &format!("{sep}{sql}"));
            }
            None => {
                self.new_query(&sql);
                return;
            }
        }
        self.focus = Focus::Editor;
    }

    fn current_statement(&mut self) -> Option<String> {
        let e = self.engine();
        let id = self.current_id()?;
        let q = self.query_tab(id)?;
        let text = q.editor.text();
        let s = crate::sql::statement_at(&text, e, q.editor.offset())?;
        Some(text[s.start..s.end].to_string())
    }

    pub fn options(&mut self) {
        let cur = self.settings.theme.clone();
        let mark = |t: &str| if cur == t { "● " } else { "  " };
        let theme = |name: &'static str| move |a: &mut App| {
            a.settings.theme = name.into();
            a.settings.save();
            let c = a.sess.as_ref().map(|s| s.profile.color).unwrap_or_default();
            a.apply_theme(c);
        };
        let sys = if self.settings.show_system { "[✓] " } else { "[ ] " };
        let items = vec![
            Menu::item(format!("{}Tema del sistema", mark("")), "", theme("")),
            Menu::item(format!("{}Oscuro", mark("oscuro")), "", theme("oscuro")),
            Menu::item(format!("{}Claro", mark("claro")), "", theme("claro")),
            Menu::item(format!("{}Sin colores", mark("mono")), "", theme("mono")),
            Menu::sep(),
            Menu::item(format!("{sys}Esquemas del sistema"), "", |a| a.run_cmd(Cmd::ToggleSystem)),
        ];
        self.menu = Some(Menu { title: "Opciones".into(), items, sel: 0, x: self.w.saturating_sub(36) / 2, y: 3 });
    }

    pub fn export_menu(&mut self, x: u16, y: u16) {
        let mut items = Vec::new();
        for f in Format::ALL {
            items.push(Menu::item(format!("Copiar como {}", f.label()), "", move |a| a.export(f, false)));
        }
        items.push(Menu::sep());
        for f in Format::ALL {
            items.push(Menu::item(format!("Guardar {}…", f.label()), "", move |a| a.export(f, true)));
        }
        let title = match self.current().map(|t| &t.kind) {
            Some(TabKind::Table(_)) => "Exportar todas las filas",
            _ => "Exportar el resultado",
        };
        self.menu = Some(Menu { title: title.into(), items, sel: 0, x, y });
    }

    pub fn run_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Run => self.run_current(false),
            Cmd::RunAll => self.run_all(),
            Cmd::Explain => self.run_current(true),
            Cmd::Cancel => {
                if !self.cancel() {
                    self.say("No hay una consulta en curso");
                }
            }
            Cmd::Format => {
                let e = self.engine();
                if let Some(q) = self.current_id().and_then(|id| self.query_tab(id)) {
                    let text = q.editor.text();
                    q.editor.set_text(&crate::sql::format(&text, e));
                }
            }
            Cmd::Suggest => self.suggest(true),
            Cmd::NewQuery => self.new_query(""),
            Cmd::CloseTab => self.close_tab(false),
            Cmd::NextTab => {
                if !self.tabs.is_empty() {
                    self.switch_tab((self.active + 1) % self.tabs.len());
                }
            }
            Cmd::PrevTab => {
                if !self.tabs.is_empty() {
                    self.switch_tab((self.active + self.tabs.len() - 1) % self.tabs.len());
                }
            }
            Cmd::History => self.history(),
            Cmd::SaveQuery => {
                let Some(sql) = self.current_statement() else {
                    self.say("Escribe la consulta primero");
                    return;
                };
                self.prompt = Some(Prompt {
                    title: "Guardar la consulta".into(),
                    label: "Nombre".into(),
                    hint: "Queda en h, arriba del historial".into(),
                    input: Input::default(),
                    err: None,
                    kind: PromptKind::SaveQuery { sql },
                });
            }
            Cmd::Export => self.export_menu(self.w / 3, self.h / 4),
            Cmd::CopyCell | Cmd::CopyRow | Cmd::CopyInsert => self.copy(c),
            Cmd::ViewCell => self.view_cell(),
            Cmd::EditCell => self.edit_cell(),
            Cmd::SetNull => {
                if let Some(id) = self.current_id() {
                    let pos = self.table_tab(id).filter(|t| t.view() == View::Data && !t.is_view).map(|t| (t.grid.row, t.grid.col));
                    match pos {
                        Some((r, col)) => self.set_cell(id, r, col, None),
                        None => self.say("NULL se pone en una celda de la pestaña de una tabla"),
                    }
                }
            }
            Cmd::SaveEdits => self.save_edits(),
            Cmd::UndoEdit => self.undo_edit(),
            Cmd::Filter => {
                let Some(id) = self.current_id() else { return };
                let Some(t) = self.table_tab(id) else {
                    self.say("Se filtra en la pestaña de una tabla; en una consulta, escribe el WHERE");
                    return;
                };
                let cur = t.filter.clone();
                let example = t.grid.columns.get(t.grid.col).map(|c| format!("por ejemplo: {c} = 'algo'")).unwrap_or_default();
                self.prompt = Some(Prompt {
                    title: "Filtrar".into(),
                    label: "WHERE".into(),
                    hint: format!("{example} · ⏎ filtra · vacío lo quita · esc no cambia nada"),
                    input: Input::new(&cur),
                    err: None,
                    kind: PromptKind::Filter { tab: id },
                });
            }
            Cmd::ClearFilter => {
                if let Some(id) = self.current_id() {
                    if self.table_tab(id).is_some_and(|t| !t.filter.is_empty()) {
                        self.set_filter(id, String::new());
                        self.say("Sin filtro");
                    }
                }
            }
            Cmd::Sort => self.sort_current(),
            Cmd::Reload => match self.focus {
                Focus::Tree => {
                    self.reload_tree();
                    self.say("Recargando el árbol…");
                }
                _ => self.reload_table(),
            },
            Cmd::NextView | Cmd::Structure => {
                if let Some(id) = self.current_id() {
                    if let Some(t) = self.table_tab(id) {
                        let next = if c == Cmd::Structure { View::Structure } else { View::ALL[(View::ALL.iter().position(|v| *v == t.view()).unwrap_or(0) + 1) % 4] };
                        t.view = Some(next);
                        t.scroll = 0;
                        self.focus = Focus::Content;
                    }
                }
            }
            Cmd::SearchTree => {
                self.focus = Focus::Tree;
                self.tree.filtering = true;
                self.load_all_tables();
            }
            Cmd::Connections => self.try_quit(|a| a.disconnect()),
            Cmd::Databases => self.ask_databases(),
            Cmd::UseSchema => {
                let s = match self.tree.selected() {
                    Some(crate::app::TreeRow::Schema(i)) | Some(crate::app::TreeRow::Table(i, _)) | Some(crate::app::TreeRow::Note(i)) => self.tree.schemas.get(i).map(|s| s.name.clone()),
                    None => None,
                };
                if let Some(s) = s {
                    self.use_schema(s);
                }
            }
            Cmd::Commit => self.end_transaction(true),
            Cmd::Rollback => self.end_transaction(false),
            Cmd::Options => self.options(),
            Cmd::ToggleSystem => {
                self.settings.show_system = !self.settings.show_system;
                self.settings.save();
                self.reload_tree();
            }
            Cmd::Help => self.help = Some(0),
            Cmd::Palette => self.palette(),
            Cmd::Restart => self.restart(),
            Cmd::Quit => self.try_quit(|a| a.quit = true),
            Cmd::Wider | Cmd::Narrower => {
                let d: i32 = if c == Cmd::Wider { 4 } else { -4 };
                self.tree_w = (self.tree_w as i32 + d).clamp(18, 80) as u16;
                self.settings.tree_width = self.tree_w;
                self.settings.save();
            }
        }
    }

    fn grid_here(&self) -> Option<(&crate::grid::Grid, String)> {
        let e = self.engine();
        match &self.current()?.kind {
            TabKind::Table(t) if t.view() == View::Data => Some((&t.grid, crate::db::qtable(e, &t.schema, &t.name))),
            TabKind::Query(q) => q.result.as_ref().filter(|r| r.has_rows).map(|r| (&r.grid, "tabla".to_string())),
            _ => None,
        }
    }

    fn copy(&mut self, c: Cmd) {
        let e = self.engine();
        let Some((g, table)) = self.grid_here() else {
            self.say("No hay una celda elegida");
            return;
        };
        if g.rows.is_empty() {
            return;
        }
        let (text, what) = match c {
            Cmd::CopyCell => (g.current().unwrap_or("NULL").to_string(), "Celda copiada"),
            Cmd::CopyRow => (g.row_tsv(g.row), "Fila copiada"),
            _ => {
                let row: Vec<Option<String>> = (0..g.columns.len()).map(|i| g.value(g.row, i).map(String::from)).collect();
                (crate::export::inserts(e, &table, &g.columns, &[row]), "Fila copiada como INSERT")
            }
        };
        match copy_text(&text) {
            Ok(()) => self.say(what),
            Err(err) => self.fail(err),
        }
    }

    /// ⏎ on a cell: all of it, JSON laid out.
    pub fn view_cell(&mut self) {
        let Some((g, _)) = self.grid_here() else { return };
        if g.rows.is_empty() {
            return;
        }
        let col = g.columns.get(g.col).cloned().unwrap_or_default();
        let v = g.current().map(String::from);
        let (text, json) = match &v {
            None => ("NULL".to_string(), false),
            Some(s) => match serde_json::from_str::<serde_json::Value>(s) {
                Ok(j) if j.is_object() || j.is_array() => (serde_json::to_string_pretty(&j).unwrap_or(s.clone()), true),
                _ => (s.clone(), false),
            },
        };
        let lines = text.lines().map(crate::db::clean).collect();
        self.viewer = Some(crate::app::Viewer { title: format!("{col} · fila {}", g.row + 1), json, lines, top: 0, copy: v.unwrap_or_else(|| "NULL".into()) });
    }
}
