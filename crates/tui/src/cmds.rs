//! Every action by its name, with its key. One list feeds the command palette (: or ctrl+k), the ? page and the
//! help line, so an action is called the same everywhere.

use tblr_domain::export::Format;
use tblr_infrastructure::files;

use crate::app::{App, Focus, Menu, PickAct, PickItem, Picker, Prompt, PromptKind, View, copy_text};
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
    DumpDatabase,
    Dumps,
    OpenScript,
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
    Diagram,
    SearchTree,
    Switch,
    NextConn,
    PrevConn,
    CloseConn,
    Reconnect,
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
    i(Cmd::Export, "Exportar o guardar las filas (CSV, JSON, INSERT, Markdown)", "x", "Resultados"),
    i(Cmd::DumpDatabase, "Dump de toda la base (SQL)", "", "Dumps"),
    i(Cmd::Dumps, "Ver los dumps y cómo van", "D", "Dumps"),
    i(Cmd::OpenScript, "Abrir un script o dump (.sql o .zip) en una consulta", "", "Dumps"),
    i(Cmd::Filter, "Filtrar la tabla (WHERE)", "f", "Tabla"),
    i(Cmd::ClearFilter, "Quitar el filtro", "F", "Tabla"),
    i(Cmd::Sort, "Ordenar por la columna", "o", "Tabla"),
    i(Cmd::NextView, "Datos, Estructura, Índices, DDL", "v", "Tabla"),
    i(Cmd::Structure, "Ver la estructura", "", "Tabla"),
    i(Cmd::Diagram, "Diagrama de las tablas y sus relaciones", "d", "Base"),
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
    i(Cmd::Switch, "Cambiar de conexión, o abrir otra", "c", "Conexiones"),
    i(Cmd::NextConn, "Conexión abierta siguiente", "}", "Conexiones"),
    i(Cmd::PrevConn, "Conexión abierta anterior", "{", "Conexiones"),
    i(Cmd::Reconnect, "Reconectar esta conexión (mismas pestañas)", "ctrl o", "Conexiones"),
    i(Cmd::CloseConn, "Cerrar esta conexión", "ctrl d", "Conexiones"),
    i(Cmd::Connections, "Administrar conexiones", "", "Conexiones"),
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
            .map(|x| {
                let mut it = PickItem::new(x.label, x.group, PickAct::Cmd(x.cmd));
                it.key = x.key.into();
                it
            })
            .collect();
        self.picker = Some(Picker::new("Comandos", items));
    }

    /// h: the queries saved with a name, then what was run, newest first.
    pub fn history(&mut self) {
        let Some(o) = self.ws() else { return };
        let mut items: Vec<PickItem> =
            o.ws.saved()
                .into_iter()
                .map(|s| {
                    let mut it = PickItem::new(s.name, files::one_line(&s.sql), PickAct::Insert(s.sql));
                    it.section = "Guardadas";
                    it
                })
                .collect();
        for h in o.ws.history() {
            let state = if h.ok { "" } else { " · falló" };
            let mut it = PickItem::new(files::one_line(&h.sql), format!("{}{state}", files::when(h.ts)), PickAct::Insert(h.sql));
            it.section = "Historial";
            items.push(it);
        }
        if items.is_empty() {
            self.say("Aún no hay historial: lo que ejecutes queda aquí");
            return;
        }
        self.picker = Some(Picker::new("Historial", items));
    }

    /// Puts SQL from the history in the query tab: in place of an empty one, else after what's there.
    pub fn insert_sql(&mut self, sql: String) {
        let Some(ed) = self.editor() else {
            self.new_query(&sql);
            return;
        };
        if ed.is_blank() {
            ed.set_text(&sql);
            ed.goto(sql.len());
        } else {
            let t = ed.text();
            let at = t.len();
            let sep = if t.ends_with('\n') { "\n" } else { "\n\n" };
            ed.replace(at, at, &format!("{sep}{sql}"));
        }
        self.set_focus(Focus::Editor);
    }

    fn current_statement(&mut self) -> Option<String> {
        let e = self.engine();
        let ed = self.editor()?;
        let text = ed.text();
        let s = tblr_domain::sql::statement_at(&text, e, ed.offset())?;
        Some(text[s.start..s.end].to_string())
    }

    pub fn options(&mut self) {
        let cur = self.settings.theme.clone();
        let mark = |t: &str| if cur == t { "● " } else { "  " };
        let theme = |name: &'static str| {
            move |a: &mut App| {
                a.settings.theme = name.into();
                a.settings.save();
                a.retheme();
            }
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
        items.extend(self.dump_items(None));
        let title = if self.is_table_tab() { "Exportar todas las filas" } else { "Exportar el resultado" };
        self.menu = Some(Menu { title: title.into(), items, sel: 0, x, y });
    }

    /// The table tab on screen: its id.
    fn table_id(&self) -> Option<u64> {
        if self.is_table_tab() { self.current_id() } else { None }
    }

    pub fn run_cmd(&mut self, c: Cmd) {
        let show_system = self.settings.show_system;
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
                if let Some(ed) = self.editor() {
                    let text = ed.text();
                    ed.set_text(&tblr_domain::sql::format(&text, e));
                }
            }
            Cmd::Suggest => self.suggest(true),
            Cmd::NewQuery => self.new_query(""),
            Cmd::CloseTab => self.close_tab(false),
            Cmd::NextTab | Cmd::PrevTab => {
                if let Some(o) = self.ws_mut() {
                    let n = o.ws.tabs.len();
                    if n > 0 {
                        let d = if c == Cmd::NextTab { 1 } else { n - 1 };
                        o.switch_tab((o.active + d) % n);
                    }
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
            Cmd::Export => {
                if self.focus() == Focus::Tree {
                    let y = self.h / 4;
                    self.tree_export_menu(self.tree_w / 2, y);
                } else {
                    self.export_menu(self.w / 3, self.h / 4);
                }
            }
            Cmd::DumpDatabase => self.ask_database_dump(None),
            Cmd::Dumps => self.open_dumps(),
            Cmd::OpenScript => self.ask_open_script(),
            Cmd::CopyCell | Cmd::CopyRow | Cmd::CopyInsert => self.copy(c),
            Cmd::ViewCell => self.view_cell(),
            Cmd::EditCell => self.edit_cell(),
            Cmd::SetNull => {
                let Some(id) = self.table_id() else {
                    self.say("NULL se pone en una celda de la pestaña de una tabla");
                    return;
                };
                let Some(o) = self.ws_mut() else { return };
                if let Some((r, col, column, _)) = o.cell() {
                    match o.ws.edit_refusal(id, &column) {
                        Some(why) => self.say_long(why),
                        None => self.set_cell(id, r, col, None),
                    }
                }
            }
            Cmd::SaveEdits => self.save_edits(),
            Cmd::UndoEdit => self.undo_edit(),
            Cmd::Filter => {
                let Some(id) = self.table_id() else {
                    self.say("Se filtra en la pestaña de una tabla; en una consulta, escribe el WHERE");
                    return;
                };
                let Some(o) = self.ws_mut() else { return };
                let cur = o.ws.table(id).map(|t| t.filter.clone()).unwrap_or_default();
                let example = o.cell().map(|(_, _, c, _)| format!("por ejemplo: {c} = 'algo'")).unwrap_or_default();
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
                if let Some(id) = self.table_id() {
                    if self.ws().and_then(|o| o.ws.table(id)).is_some_and(|t| !t.filter.is_empty()) {
                        self.set_filter(id, "");
                        self.say("Sin filtro");
                    }
                }
            }
            Cmd::Sort => {
                let Some(id) = self.table_id() else { return };
                let Some(o) = self.ws_mut() else { return };
                if let Some((_, _, column, _)) = o.cell() {
                    o.ws.sort(id, &column);
                    if let Some((g, _, _)) = o.grid() {
                        g.home();
                    }
                }
            }
            Cmd::Reload => match self.focus() {
                Focus::Tree => {
                    if let Some(o) = self.ws_mut() {
                        o.ws.reload_tree(show_system);
                    }
                    self.say("Recargando el árbol…");
                }
                _ => {
                    if let Some(id) = self.table_id() {
                        if let Some(o) = self.ws_mut() {
                            o.ws.reload_table(id);
                        }
                    }
                }
            },
            Cmd::NextView | Cmd::Structure => {
                if self.table_id().is_some() {
                    if let Some(v) = self.tab_view() {
                        v.view = if c == Cmd::Structure { View::Structure } else { v.view.next(1) };
                        v.scroll = 0;
                    }
                    self.set_focus(Focus::Content);
                }
            }
            Cmd::SearchTree => {
                if let Some(o) = self.ws_mut() {
                    o.focus = Focus::Tree;
                    o.tree.filtering = true;
                    o.ws.load_all_tables();
                }
            }
            Cmd::Switch => self.switcher(),
            Cmd::NextConn => self.cycle_connection(1),
            Cmd::PrevConn => self.cycle_connection(-1),
            Cmd::CloseConn => self.close_connection(),
            Cmd::Reconnect => self.reconnect(),
            Cmd::Connections => self.manage_connections(),
            Cmd::Diagram => self.open_diagram(),
            Cmd::Databases => {
                if let Some(o) = self.ws_mut() {
                    o.ws.ask_databases();
                }
            }
            Cmd::UseSchema => {
                if let Some(o) = self.ws_mut() {
                    if let Some(s) = o.tree_selected().and_then(|r| o.tree_schema(r)) {
                        o.ws.use_schema(&s);
                    }
                }
            }
            Cmd::Commit | Cmd::Rollback => {
                if let Some(o) = self.ws_mut() {
                    o.ws.end_transaction(c == Cmd::Commit);
                }
            }
            Cmd::Options => self.options(),
            Cmd::ToggleSystem => {
                self.settings.show_system = !self.settings.show_system;
                self.settings.save();
                let s = self.settings.show_system;
                if let Some(o) = self.ws_mut() {
                    o.ws.reload_tree(s);
                }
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

    pub fn set_filter(&mut self, tab: u64, filter: &str) {
        let Some(o) = self.ws_mut() else { return };
        o.ws.set_filter(tab, filter);
        let v = o.view(tab);
        v.view = View::Data;
        v.grid.home();
    }

    fn copy(&mut self, c: Cmd) {
        let e = self.engine();
        let table = self.ws().and_then(|o| o.ws.table(o.active_id()?)).map(|t| e.table(&t.table)).unwrap_or_else(|| "tabla".into());
        let Some(o) = self.ws_mut() else { return };
        let Some((g, d, ch)) = o.grid() else {
            self.say("No hay una celda elegida");
            return;
        };
        if d.rows.is_empty() {
            return;
        }
        let value = |c: usize| match ch.and_then(|ch| ch.get(g.row, c)) {
            Some(v) => v.clone(),
            None => d.rows[g.row].get(c).cloned().flatten(),
        };
        let (text, what) = match c {
            Cmd::CopyCell => (value(g.col).unwrap_or_else(|| "NULL".into()), "Celda copiada"),
            Cmd::CopyRow => (
                (0..d.columns.len()).map(|i| value(i).unwrap_or_else(|| "NULL".into()).replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t"),
                "Fila copiada",
            ),
            _ => {
                let row: Vec<Option<String>> = (0..d.columns.len()).map(value).collect();
                (tblr_domain::export::inserts(e, &table, &d.columns, &[row]), "Fila copiada como INSERT")
            }
        };
        match copy_text(&text) {
            Ok(()) => self.say(what),
            Err(err) => self.fail(err),
        }
    }

    /// ⏎ on a cell: all of it, JSON laid out.
    pub fn view_cell(&mut self) {
        let Some(o) = self.ws_mut() else { return };
        let Some((r, _, col, v)) = o.cell() else { return };
        let (text, json) = match &v {
            None => ("NULL".to_string(), false),
            Some(s) => match serde_json::from_str::<serde_json::Value>(s) {
                Ok(j) if j.is_object() || j.is_array() => (serde_json::to_string_pretty(&j).unwrap_or(s.clone()), true),
                _ => (s.clone(), false),
            },
        };
        let lines = text.lines().map(|l| l.chars().filter(|c| !c.is_control() || *c == '\t').collect()).collect();
        self.viewer = Some(crate::app::Viewer { title: format!("{col} · fila {}", r + 1), json, lines, top: 0, copy: v.unwrap_or_else(|| "NULL".into()) });
    }
}
