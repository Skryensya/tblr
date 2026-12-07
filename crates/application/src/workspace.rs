//! One open connection and what's done with it: its catalog (schemas, tables, columns), its tabs (a table's rows
//! with their pending changes, or a query's result), running SQL, saving changes, exporting, the history and the
//! drafts. Several can be open at once, each with its own state; the terminal decides which one shows.
//!
//! Jobs go to the database and their answers come back later (apply). What the person should be told comes out as
//! effects (take_effects): a note, the list of databases to choose from, an export ready to save.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use tblr_domain::catalog::{TableItem, TableMeta, TableRef};
use tblr_domain::changes::ChangeSet;
use tblr_domain::connection::{Engine, Profile};
use tblr_domain::dialect::{count_rows, select_rows};
use tblr_domain::diagram::Diagram;
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::dump::{Source, Spec};
use tblr_domain::export::{self, Format};
use tblr_domain::history::{HistoryEntry, SavedQuery};
use tblr_domain::results::{ResultSet, Row};
use tblr_domain::sql::{self, Tx};

use crate::ports::{DraftStore, ErrorLog, HistoryStore, Lane, Output, Request, SavedStore, Session};

/// Rows a table brings at a time; more come when the cursor nears the end.
pub const PAGE: usize = 300;
/// Rows a query keeps; past them it's stopped.
pub const QUERY_CAP: usize = 10_000;
pub const EXPORT_CAP: usize = 1_000_000;
/// Counting every row of a table this big would take long: its estimate is shown instead.
const EXACT_COUNT_UNDER: i64 = 500_000;

/// Rows to show. rev goes up when they're replaced (not when more are appended).
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    pub rev: u64,
}

static DATA_REVS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Data {
    pub fn new(columns: Vec<String>, rows: Vec<Row>) -> Data {
        Data { columns, rows, rev: DATA_REVS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SchemaNode {
    pub name: String,
    pub expanded: bool,
    /// None: not asked for yet.
    pub tables: Option<Vec<TableItem>>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub schemas: Vec<SchemaNode>,
    pub loaded: bool,
    /// Schemas whose tables are on their way.
    pub loading: HashSet<String>,
    /// Each schema's tables with their columns, for suggestions.
    pub columns: HashMap<String, Vec<(String, Vec<String>)>>,
}

impl Catalog {
    pub fn item(&self, t: &TableRef) -> Option<&TableItem> {
        self.schemas.iter().find(|s| s.name == t.schema)?.tables.as_ref()?.iter().find(|x| x.name == t.name)
    }
}

#[derive(Debug, Default)]
pub struct TableTab {
    pub table: TableRef,
    pub meta: Option<TableMeta>,
    pub data: Data,
    pub changes: ChangeSet,
    pub loading: bool,
    /// There are more rows than loaded.
    pub more: bool,
    pub filter: String,
    pub order: Option<(String, bool)>,
    pub count: Option<i64>,
    pub estimate: Option<i64>,
    pub writable: bool,
    pub is_view: bool,
    pub error: Option<String>,
}

impl TableTab {
    /// A cell as it shows: its pending change if it has one.
    pub fn value(&self, r: usize, c: usize) -> Option<&str> {
        match self.changes.get(r, c) {
            Some(v) => v.as_deref(),
            None => self.original(r, c),
        }
    }

    pub fn original(&self, r: usize, c: usize) -> Option<&str> {
        self.data.rows.get(r).and_then(|row| row.get(c)).and_then(|v| v.as_deref())
    }
}

/// What a statement did, for the screen to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Rows { n: usize, truncated: bool },
    Changed { verb: String, n: u64 },
    Script { ok: usize, failed: Option<usize>, last_rows: Option<usize> },
}

#[derive(Debug)]
pub struct QueryResult {
    pub data: Option<Data>,
    /// The statement that brought it (None for a script's last result).
    pub sql: Option<String>,
    pub outcome: Outcome,
    pub elapsed: Duration,
}

#[derive(Debug)]
pub struct Running {
    pub id: u64,
    pub started: Instant,
}

#[derive(Debug, Default)]
pub struct QueryTab {
    /// Its number, which names it ("Consulta 2") and its draft.
    pub n: u32,
    pub result: Option<QueryResult>,
    pub running: Option<Running>,
    pub error: Option<String>,
    /// Where the error is, as a byte offset of the tab's text, when the server says.
    pub error_at: Option<usize>,
}

#[derive(Debug)]
pub enum TabKind {
    Table(TableTab),
    Query(QueryTab),
    /// A schema's tables and how they relate.
    Diagram(DiagramTab),
}

#[derive(Debug, Default)]
pub struct DiagramTab {
    pub schema: String,
    /// None while it comes.
    pub diagram: Option<Diagram>,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct Tab {
    pub id: u64,
    pub kind: TabKind,
}

impl Tab {
    pub fn title(&self) -> String {
        match &self.kind {
            TabKind::Table(t) => t.table.name.clone(),
            TabKind::Query(q) => format!("Consulta {}", q.n),
            TabKind::Diagram(d) => format!("Diagrama {}", d.schema),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Info(String),
    /// One worth reading: it stays longer.
    Long(String),
    Error(String),
}

#[derive(Clone, Debug)]
pub enum Effect {
    Note(Notice),
    /// The server's databases, to choose one (PostgreSQL).
    Databases {
        list: Vec<String>,
        current: String,
    },
    /// An export rendered: to the clipboard (file None) or to that file.
    Export {
        format: Format,
        file: Option<String>,
        text: String,
        rows: usize,
    },
}

#[derive(Debug)]
enum Wait {
    Schemas,
    Tables(String),
    Columns(String),
    Table(u64),
    Diagram(u64),
    Page { tab: u64, offset: usize },
    Count(u64),
    Query { tab: u64, sql: String, base: usize, started: Instant },
    Script { tab: u64, started: Instant },
    Save { tab: u64, cells: usize },
    Databases,
    Use(String),
    Export { format: Format, file: Option<String>, table: String },
    TxEnd(&'static str),
}

/// The stores a workspace keeps things in.
#[derive(Clone)]
pub struct Stores {
    pub history: Rc<dyn HistoryStore>,
    pub drafts: Rc<dyn DraftStore>,
    pub saved: Rc<dyn SavedStore>,
    pub log: Rc<dyn ErrorLog>,
}

pub struct Workspace {
    pub session: Session,
    pub catalog: Catalog,
    pub tabs: Vec<Tab>,
    /// A transaction the person opened (BEGIN) and hasn't closed.
    pub tx_open: bool,
    /// The schema the editor uses (b, or USE), when one was chosen.
    pub using: Option<String>,
    waiting: HashMap<u64, Wait>,
    next_tab: u64,
    expand_after: Vec<String>,
    stores: Stores,
    effects: Vec<Effect>,
}

impl Workspace {
    /// Starts with a new session: the query tabs as they were left, and the schemas on their way. `expand` are the
    /// schemas to open (as they were before a restart).
    pub fn open(session: Session, stores: Stores, show_system: bool, expand: Vec<String>) -> Workspace {
        let mut ws = Workspace {
            session,
            catalog: Catalog::default(),
            tabs: Vec::new(),
            tx_open: false,
            using: None,
            waiting: HashMap::new(),
            next_tab: 0,
            expand_after: expand,
            stores,
            effects: Vec::new(),
        };
        for (n, _) in ws.stores.drafts.load(&ws.session.profile.id) {
            ws.push_query(n);
        }
        ws.ask(Lane::Meta, Request::Schemas { system: show_system }, Wait::Schemas);
        ws
    }

    pub fn id(&self) -> u64 {
        self.session.id
    }

    pub fn profile(&self) -> &Profile {
        &self.session.profile
    }

    pub fn engine(&self) -> Engine {
        self.session.profile.engine
    }

    /// Read only by the connection or by the server.
    pub fn read_only(&self) -> bool {
        self.session.profile.read_only || self.session.info.server_read_only
    }

    /// Nothing can be changed: read only, or the user has no privilege to change anything.
    pub fn cannot_write(&self) -> bool {
        self.read_only() || !self.session.info.can_write
    }

    /// What was written in a query tab when it was left.
    pub fn draft(&self, n: u32) -> String {
        self.stores.drafts.load(&self.session.profile.id).into_iter().find(|d| d.0 == n).map(|d| d.1).unwrap_or_default()
    }

    pub fn save_draft(&self, n: u32, text: &str) {
        self.stores.drafts.save(&self.session.profile.id, n, text);
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn note(&mut self, n: Notice) {
        if let Notice::Error(m) = &n {
            self.stores.log.error("pantalla", m);
        }
        self.effects.push(Effect::Note(n));
    }

    fn ask(&mut self, lane: Lane, req: Request, w: Wait) -> u64 {
        let id = self.session.db.send(lane, req);
        self.waiting.insert(id, w);
        id
    }

    // ---- the catalog ------------------------------------------------------ //

    pub fn load_tables(&mut self, schema: &str) {
        self.catalog.loading.insert(schema.to_string());
        self.ask(Lane::Meta, Request::Tables { schema: schema.into() }, Wait::Tables(schema.into()));
    }

    /// The tables of every schema not asked for yet, so a search finds them in closed schemas too.
    pub fn load_all_tables(&mut self) {
        let missing: Vec<String> = self.catalog.schemas.iter().filter(|s| s.tables.is_none()).map(|s| s.name.clone()).collect();
        for s in missing {
            if let Some(n) = self.catalog.schemas.iter_mut().find(|n| n.name == s) {
                n.tables = Some(Vec::new()); // asked for: not asked again while it comes
            }
            self.load_tables(&s);
        }
    }

    /// Opens a schema in the tree (asking for its tables and columns the first time), or closes it.
    pub fn expand(&mut self, schema: &str, open: bool) {
        let Some(n) = self.catalog.schemas.iter_mut().find(|n| n.name == schema) else { return };
        n.expanded = open;
        if open && n.tables.is_none() {
            self.load_tables(schema);
        }
        if open && !self.catalog.columns.contains_key(schema) {
            self.request_columns(schema);
        }
    }

    /// Every table's columns of a schema, for suggestions (asked once).
    pub fn request_columns(&mut self, schema: &str) {
        self.catalog.columns.entry(schema.to_string()).or_default();
        self.ask(Lane::Meta, Request::Columns { schema: schema.into() }, Wait::Columns(schema.into()));
    }

    /// The tree again (after a CREATE or DROP, or on request), keeping the open schemas open.
    pub fn reload_tree(&mut self, show_system: bool) {
        self.expand_after = self.catalog.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect();
        self.ask(Lane::Meta, Request::Schemas { system: show_system }, Wait::Schemas);
        let schemas: Vec<String> = self.catalog.columns.keys().cloned().collect();
        for s in schemas {
            self.request_columns(&s);
        }
    }

    /// The schema unqualified names in the editor refer to.
    pub fn use_schema(&mut self, schema: &str) {
        self.ask(Lane::Work, Request::Use { schema: schema.into() }, Wait::Use(schema.into()));
        if !self.catalog.columns.contains_key(schema) {
            self.request_columns(schema);
        }
    }

    /// The server's databases, to change to another one: PostgreSQL connects to one at a time.
    pub fn ask_databases(&mut self) {
        match self.engine() {
            Engine::Postgres => {
                self.ask(Lane::Meta, Request::Databases, Wait::Databases);
            }
            Engine::Mysql => self.note(Notice::Long("En MySQL cada base es un esquema del árbol: ábrela ahí (y m → Usar en el editor)".into())),
            Engine::Demo => self.note(Notice::Info("La demo tiene una sola base".into())),
        }
    }

    // ---- tabs -------------------------------------------------------------- //

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn table(&self, id: u64) -> Option<&TableTab> {
        match &self.tab(id)?.kind {
            TabKind::Table(t) => Some(t),
            _ => None,
        }
    }

    pub fn table_mut(&mut self, id: u64) -> Option<&mut TableTab> {
        match &mut self.tabs.iter_mut().find(|t| t.id == id)?.kind {
            TabKind::Table(t) => Some(t),
            _ => None,
        }
    }

    pub fn query(&self, id: u64) -> Option<&QueryTab> {
        match &self.tab(id)?.kind {
            TabKind::Query(q) => Some(q),
            _ => None,
        }
    }

    pub fn query_mut(&mut self, id: u64) -> Option<&mut QueryTab> {
        match &mut self.tabs.iter_mut().find(|t| t.id == id)?.kind {
            TabKind::Query(q) => Some(q),
            _ => None,
        }
    }

    fn push_query(&mut self, n: u32) -> u64 {
        self.next_tab += 1;
        self.tabs.push(Tab { id: self.next_tab, kind: TabKind::Query(QueryTab { n, ..Default::default() }) });
        self.next_tab
    }

    /// A new query tab; its id.
    pub fn new_query(&mut self) -> u64 {
        let n = self.tabs.iter().filter_map(|t| if let TabKind::Query(q) = &t.kind { Some(q.n) } else { None }).max().unwrap_or(0) + 1;
        self.push_query(n)
    }

    /// Opens a table: its tab if it's open; else in place of `reuse` (the table tab on screen, when it has no
    /// pending changes); else a new tab. Its id.
    pub fn open_table(&mut self, t: &TableRef, reuse: Option<u64>) -> u64 {
        if let Some(tab) = self.tabs.iter().find(|x| matches!(&x.kind, TabKind::Table(tt) if tt.table == *t)) {
            return tab.id;
        }
        let item = self.catalog.item(t).cloned();
        self.next_tab += 1;
        let id = self.next_tab;
        let tt = TableTab {
            table: t.clone(),
            loading: true,
            estimate: item.as_ref().and_then(|i| i.estimate),
            writable: item.as_ref().map(|i| i.writable).unwrap_or(true) && !self.cannot_write(),
            is_view: item.as_ref().is_some_and(|i| i.view),
            ..Default::default()
        };
        let tab = Tab { id, kind: TabKind::Table(tt) };
        let replace = reuse.and_then(|r| self.index_of(r)).filter(|&i| matches!(&self.tabs[i].kind, TabKind::Table(x) if x.changes.is_empty()));
        match replace {
            Some(i) => self.tabs[i] = tab,
            None => self.tabs.push(tab),
        }
        self.ask(Lane::Meta, Request::Table { schema: t.schema.clone(), table: t.name.clone() }, Wait::Table(id));
        id
    }

    /// Opens the diagram of a schema (its tab if it's open) and asks for its tables and keys. Its id.
    pub fn open_diagram(&mut self, schema: &str) -> u64 {
        if let Some(tab) = self.tabs.iter().find(|x| matches!(&x.kind, TabKind::Diagram(d) if d.schema == schema)) {
            return tab.id;
        }
        self.next_tab += 1;
        let id = self.next_tab;
        self.tabs.push(Tab { id, kind: TabKind::Diagram(DiagramTab { schema: schema.into(), ..Default::default() }) });
        self.load_diagram(id);
        id
    }

    /// Asks again for what a diagram shows.
    pub fn load_diagram(&mut self, tab: u64) {
        let Some(d) = self.diagram_mut(tab) else { return };
        d.error = None;
        let schema = d.schema.clone();
        self.ask(Lane::Meta, Request::Relations { schema }, Wait::Diagram(tab));
    }

    pub fn diagram_mut(&mut self, id: u64) -> Option<&mut DiagramTab> {
        match &mut self.tabs.iter_mut().find(|t| t.id == id)?.kind {
            TabKind::Diagram(d) => Some(d),
            _ => None,
        }
    }

    /// Closes a tab; a query tab's draft goes with it.
    pub fn close_tab(&mut self, id: u64) {
        let Some(i) = self.index_of(id) else { return };
        let tab = self.tabs.remove(i);
        if let TabKind::Query(q) = &tab.kind {
            self.stores.drafts.remove(&self.session.profile.id, q.n);
        }
    }

    /// Puts tabs in this order (after a restart), the rest after.
    pub fn reorder(&mut self, ids: &[u64]) {
        self.tabs.sort_by_key(|t| ids.iter().position(|x| *x == t.id).unwrap_or(usize::MAX));
    }

    // ---- a table's rows ---------------------------------------------------- //

    pub fn load_page(&mut self, tab: u64, offset: usize) {
        let e = self.engine();
        let Some(t) = self.table_mut(tab) else { return };
        let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
        let sql = select_rows(e, &t.table, &t.filter, t.order.as_ref().map(|(c, d)| (c.as_str(), *d)), &pk, Some((PAGE, offset)));
        t.loading = true;
        self.ask(Lane::Meta, Request::Query { sql, cap: PAGE }, Wait::Page { tab, offset });
    }

    fn count(&mut self, tab: u64) {
        let e = self.engine();
        let Some(t) = self.table_mut(tab) else { return };
        if t.filter.is_empty() && t.estimate.is_some_and(|n| n >= EXACT_COUNT_UNDER) {
            return; // the estimate shows
        }
        t.count = None;
        let sql = count_rows(e, &t.table, &t.filter);
        self.ask(Lane::Meta, Request::Count { sql }, Wait::Count(tab));
    }

    /// The cursor near the end of what's loaded: the next page.
    pub fn more_rows(&mut self, tab: u64, cursor: usize) {
        let Some(t) = self.table(tab) else { return };
        if t.more && !t.loading && cursor + 30 >= t.data.rows.len() {
            let off = t.data.rows.len();
            self.load_page(tab, off);
        }
    }

    pub fn reload_table(&mut self, tab: u64) {
        if self.table(tab).is_some() {
            self.load_page(tab, 0);
            self.count(tab);
        }
    }

    pub fn set_filter(&mut self, tab: u64, filter: &str) {
        let Some(t) = self.table_mut(tab) else { return };
        t.filter = filter.trim().to_string();
        self.load_page(tab, 0);
        self.count(tab);
    }

    /// Sorts by a column: up, then down, then as stored.
    pub fn sort(&mut self, tab: u64, column: &str) {
        let Some(t) = self.table_mut(tab) else { return };
        t.order = match &t.order {
            Some((c, false)) if c == column => Some((column.into(), true)),
            Some((c, true)) if c == column => None,
            _ => Some((column.into(), false)),
        };
        self.load_page(tab, 0);
    }

    // ---- editing cells ----------------------------------------------------- //

    /// Why a cell of this column can't be edited, if it can't.
    pub fn edit_refusal(&self, tab: u64, column: &str) -> Option<String> {
        let t = self.table(tab)?;
        if t.is_view {
            return Some("Es una vista: sus filas no se editan aquí".into());
        }
        let meta = t.meta.as_ref()?;
        if meta.primary_key().is_empty() {
            return Some(format!("{} no tiene llave primaria: tblr no sabe qué fila cambiar. Usa una consulta con WHERE", t.table.name));
        }
        if meta.column(column).is_some_and(|c| c.generated) {
            return Some(format!("«{column}» es una columna calculada: la base la llena sola"));
        }
        None
    }

    pub fn stage(&mut self, tab: u64, row: usize, col: usize, value: Option<String>) {
        let Some(t) = self.table_mut(tab) else { return };
        let original = t.original(row, col).map(String::from);
        t.changes.set(row, col, original.as_deref(), value);
    }

    /// Undoes the change of this cell, or else the last one; the cell undone.
    pub fn unstage(&mut self, tab: u64, row: usize, col: usize) -> Option<(usize, usize)> {
        let t = self.table_mut(tab)?;
        if t.changes.remove(row, col) {
            return Some((row, col));
        }
        let last = t.changes.last()?;
        t.changes.remove(last.0, last.1);
        Some(last)
    }

    /// The UPDATEs that save a tab's changes.
    pub fn pending_sql(&self, tab: u64) -> Vec<String> {
        let Some(t) = self.table(tab) else { return Vec::new() };
        let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
        t.changes.updates(self.engine(), &t.table, &t.data.columns, &t.data.rows, &pk)
    }

    /// Saves a tab's changes in one transaction: all or none.
    pub fn save_changes(&mut self, tab: u64) {
        let cells = self.table(tab).map(|t| t.changes.len()).unwrap_or(0);
        if cells == 0 {
            return;
        }
        let stmts = self.pending_sql(tab);
        self.ask(Lane::Work, Request::Exec { stmts }, Wait::Save { tab, cells });
    }

    // ---- running SQL ------------------------------------------------------- //

    /// What a read-only connection won't run: a statement that would switch its protection off.
    fn refused(&mut self, stmt: &str) -> bool {
        if self.session.profile.read_only && sql::undoes_read_only(stmt, self.engine()) {
            self.note(Notice::Long("Conexión de solo lectura: tblr no ejecuta lo que la volvería de escritura. Para cambiar datos, quita «solo lectura» en la conexión".into()));
            return true;
        }
        false
    }

    /// Runs a statement of a query tab. `base` is where it starts in the tab's text, to place an error.
    pub fn run(&mut self, tab: u64, stmt: String, base: usize) {
        if self.refused(&stmt) {
            return;
        }
        let started = Instant::now();
        let id = self.ask(Lane::Work, Request::Query { sql: stmt.clone(), cap: QUERY_CAP }, Wait::Query { tab, sql: stmt, base, started });
        if let Some(q) = self.query_mut(tab) {
            q.running = Some(Running { id, started });
            q.error = None;
            q.error_at = None;
        }
    }

    /// Runs statements one after another, stopping at the first that fails.
    pub fn run_script(&mut self, tab: u64, stmts: Vec<String>) {
        if stmts.iter().any(|s| sql::undoes_read_only(s, self.engine())) && self.refused("SET TRANSACTION READ WRITE") {
            return;
        }
        let started = Instant::now();
        let id = self.ask(Lane::Work, Request::Script { stmts, cap: QUERY_CAP }, Wait::Script { tab, started });
        if let Some(q) = self.query_mut(tab) {
            q.running = Some(Running { id, started });
            q.error = None;
            q.error_at = None;
        }
    }

    pub fn running(&self) -> bool {
        self.tabs.iter().any(|t| matches!(&t.kind, TabKind::Query(q) if q.running.is_some()))
    }

    /// Stops what's running; false when nothing is.
    pub fn cancel(&mut self) -> bool {
        let running = self.running();
        if running {
            self.session.db.cancel();
        }
        running
    }

    pub fn end_transaction(&mut self, commit: bool) {
        if !self.tx_open {
            self.note(Notice::Info("No hay una transacción abierta".into()));
            return;
        }
        let (sql, what) = if commit { ("COMMIT", "Transacción confirmada") } else { ("ROLLBACK", "Transacción deshecha: nada de lo que hiciste quedó") };
        self.ask(Lane::Work, Request::Query { sql: sql.into(), cap: 1 }, Wait::TxEnd(what));
    }

    // ---- history, saved queries, exports ------------------------------------ //

    /// What was run on this connection, newest first, each statement once.
    pub fn history(&self) -> Vec<HistoryEntry> {
        let mut seen = HashSet::new();
        self.stores.history.load(&self.session.profile.id).into_iter().rev().filter(|h| seen.insert(h.sql.clone())).take(500).collect()
    }

    pub fn saved(&self) -> Vec<SavedQuery> {
        let id = &self.session.profile.id;
        self.stores.saved.load().into_iter().filter(|s| s.conn.is_empty() || s.conn == *id).collect()
    }

    pub fn save_query(&mut self, name: &str, sql: &str) {
        let conn = self.session.profile.id.clone();
        let mut all = self.stores.saved.load();
        all.retain(|s| !(s.name == name && s.conn == conn));
        all.push(SavedQuery { name: name.into(), sql: sql.into(), conn });
        match self.stores.saved.store(&all) {
            Ok(()) => self.note(Notice::Info(format!("Guardada como «{name}»: está en h"))),
            Err(e) => self.note(Notice::Error(e)),
        }
    }

    fn remember(&self, sql: &str, ok: bool, elapsed: Duration, rows: Option<u64>) {
        if self.engine() == Engine::Demo || sql::mentions_password(sql) {
            return; // a password never goes to a file in the clear
        }
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        self.stores.history.add(&self.session.profile.id, &HistoryEntry { ts, sql: sql.into(), ok, ms: elapsed.as_millis() as u64, rows });
    }

    /// Exports a tab: a table's every row (with its filter and order), or a query's result.
    pub fn export(&mut self, tab: u64, format: Format, file: Option<String>) {
        let e = self.engine();
        match self.tab(tab).map(|t| &t.kind) {
            Some(TabKind::Table(t)) => {
                let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
                let sql = select_rows(e, &t.table, &t.filter, t.order.as_ref().map(|(c, d)| (c.as_str(), *d)), &pk, None);
                let table = e.table(&t.table);
                self.note(Notice::Info("Trayendo todas las filas…".into()));
                self.ask(Lane::Meta, Request::Query { sql, cap: EXPORT_CAP }, Wait::Export { format, file, table });
            }
            Some(TabKind::Query(q)) => match q.result.as_ref().and_then(|r| r.data.as_ref()) {
                Some(d) => {
                    let text = export::render(format, e, "tabla", &d.columns, &d.rows);
                    let rows = d.rows.len();
                    self.effects.push(Effect::Export { format, file, text, rows });
                }
                None => self.note(Notice::Info("No hay filas que exportar: ejecuta una consulta primero".into())),
            },
            Some(TabKind::Diagram(_)) => self.note(Notice::Info("Un diagrama no tiene filas que exportar".into())),
            None => {}
        }
    }

    /// What a dump of a tab takes: a table's every row (with its filter and order); a query's result, whole when
    /// it's all here, or the query run again when it was cut and only reads. The second value is worth telling.
    pub fn dump_spec(&self, tab: u64, format: Format, file: String) -> Result<(Spec, Option<String>), String> {
        let e = self.engine();
        match self.tab(tab).map(|t| (&t.kind, t.title())) {
            Some((TabKind::Table(t), title)) => {
                let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
                let source = Source::Table { table: t.table.clone(), filter: t.filter.clone(), order: t.order.clone(), pk };
                Ok((Spec { source, format, file, label: title }, None))
            }
            Some((TabKind::Query(q), title)) => {
                let Some(r) = q.result.as_ref() else { return Err("No hay filas que guardar: ejecuta una consulta primero".into()) };
                let Some(d) = r.data.as_ref() else { return Err("Esa consulta no devolvió filas".into()) };
                let truncated = matches!(r.outcome, Outcome::Rows { truncated: true, .. });
                let rows = Source::Rows { columns: d.columns.clone(), rows: d.rows.clone() };
                let (source, note) = match (&r.sql, truncated) {
                    (Some(stmt), true) if sql::rerunnable(stmt, e) => {
                        (Source::Query { sql: stmt.clone(), schema: self.using.clone() }, Some("La consulta se ejecuta otra vez, aparte, para traer todas sus filas".to_string()))
                    }
                    (_, true) => (rows, Some(format!("Solo van las {} filas que se trajeron: la consulta cambia datos y no se ejecuta otra vez", d.rows.len()))),
                    _ => (rows, None),
                };
                Ok((Spec { source, format, file, label: title }, note))
            }
            Some((TabKind::Diagram(_), _)) => Err("Un diagrama no tiene filas que guardar".into()),
            None => Err("No hay una pestaña abierta".into()),
        }
    }

    /// A whole database: every schema of the tree in PostgreSQL, the one asked for (or the connection's) in MySQL.
    pub fn database_spec(&self, file: String, schema: Option<&str>) -> Spec {
        let e = self.engine();
        let db = self.session.info.database.clone();
        let (name, schemas) = match e {
            Engine::Postgres => (db, self.catalog.schemas.iter().map(|s| s.name.clone()).filter(|s| !s.starts_with("pg_") && s != "information_schema").collect()),
            Engine::Mysql => {
                let s = schema.map(String::from).filter(|s| !s.is_empty()).unwrap_or(db);
                (s.clone(), vec![s])
            }
            Engine::Demo => (db, vec!["main".to_string()]),
        };
        Spec { label: name.clone(), source: Source::Database { name, schemas }, format: Format::Insert, file }
    }

    // ---- answers ------------------------------------------------------------ //

    /// Takes in a job's answer; false when it isn't one of this workspace's.
    pub fn apply(&mut self, id: u64, result: Result<Output, DbErr>) -> bool {
        let Some(w) = self.waiting.remove(&id) else { return false };
        self.reply(w, id, result);
        true
    }

    fn reply(&mut self, w: Wait, id: u64, res: Result<Output, DbErr>) {
        match (w, res) {
            (Wait::Schemas, Ok(Output::Schemas(names))) => self.schemas(names),
            (Wait::Tables(schema), Ok(Output::Tables(ts))) => {
                self.catalog.loading.remove(&schema);
                if let Some(n) = self.catalog.schemas.iter_mut().find(|n| n.name == schema) {
                    n.tables = Some(ts);
                }
            }
            (Wait::Columns(schema), Ok(Output::Columns(cols))) => {
                self.catalog.columns.insert(schema, cols);
            }
            (Wait::Table(tab), Ok(Output::Table(meta))) => {
                let Some(t) = self.table_mut(tab) else { return };
                t.meta = Some(meta);
                t.error = None;
                self.load_page(tab, 0);
                self.count(tab);
            }
            (Wait::Diagram(tab), Ok(Output::Diagram(diagram))) => {
                if let Some(d) = self.diagram_mut(tab) {
                    d.diagram = Some(diagram);
                }
            }
            (Wait::Diagram(tab), Err(e)) => {
                if let Some(d) = self.diagram_mut(tab) {
                    d.error = Some(e.msg);
                }
            }
            (Wait::Page { tab, offset }, Ok(Output::Rows(rs))) => {
                let Some(t) = self.table_mut(tab) else { return };
                t.loading = false;
                t.more = rs.rows.len() >= PAGE;
                t.error = None;
                if offset == 0 {
                    t.data = Data::new(rs.columns, rs.rows);
                } else {
                    t.data.rows.extend(rs.rows);
                }
            }
            (Wait::Count(tab), Ok(Output::Count(n))) => {
                if let Some(t) = self.table_mut(tab) {
                    t.count = Some(n);
                }
            }
            (Wait::Query { tab, sql, base, started }, res) => self.query_done(tab, id, sql, base, started, res),
            (Wait::Script { tab, started }, res) => self.script_done(tab, id, started, res),
            (Wait::Save { tab, cells }, Ok(_)) => {
                if let Some(t) = self.table_mut(tab) {
                    t.changes.clear();
                }
                self.note(Notice::Info(format!("Guardado: {}", if cells == 1 { "1 celda".to_string() } else { format!("{cells} celdas") })));
                self.load_page(tab, 0);
            }
            (Wait::Save { .. }, Err(e)) => {
                let extra = if matches!(e.kind, ErrKind::ReadOnly | ErrKind::Permission) { "" } else { " Nada se guardó; los cambios siguen marcados." };
                self.note(Notice::Error(format!("{}.{extra}", e.msg.trim_end_matches('.'))));
            }
            (Wait::Databases, Ok(Output::Databases(list))) => {
                let current = self.session.info.database.clone();
                self.effects.push(Effect::Databases { list, current });
            }
            (Wait::Use(schema), Ok(_)) => {
                self.note(Notice::Info(format!("El editor usa ahora «{schema}»")));
                self.using = Some(schema);
            }
            (Wait::Export { format, file, table }, Ok(Output::Rows(rs))) => {
                let text = export::render(format, self.engine(), &table, &rs.columns, &rs.rows);
                self.effects.push(Effect::Export { format, file, text, rows: rs.rows.len() });
            }
            (Wait::TxEnd(what), Ok(_)) => {
                self.tx_open = false;
                self.note(Notice::Info(what.into()));
            }
            (Wait::Table(tab), Err(e)) | (Wait::Page { tab, .. }, Err(e)) | (Wait::Count(tab), Err(e)) => {
                if let Some(t) = self.table_mut(tab) {
                    t.loading = false;
                    if t.error.is_none() {
                        t.error = Some(e.msg);
                    }
                }
            }
            (Wait::Tables(schema), Err(e)) => {
                self.catalog.loading.remove(&schema);
                self.note(Notice::Error(e.msg));
            }
            (_, Err(e)) => self.note(Notice::Error(e.msg)),
            (w, Ok(o)) => self.stores.log.error("respuesta", &format!("{w:?} no esperaba {o:?}")),
        }
    }

    /// The schemas came: the default one (public, or the connection's database in MySQL) opens, with those open
    /// before.
    fn schemas(&mut self, names: Vec<String>) {
        let default = match self.engine() {
            Engine::Mysql => self.session.info.database.clone(),
            Engine::Demo => "main".into(),
            Engine::Postgres => {
                if names.iter().any(|n| n == "public") {
                    "public".into()
                } else {
                    names.first().cloned().unwrap_or_default()
                }
            }
        };
        let keep = std::mem::take(&mut self.expand_after);
        self.catalog.schemas = names.into_iter().map(|name| SchemaNode { expanded: name == default || keep.contains(&name), name, tables: None }).collect();
        self.catalog.loaded = true;
        let open: Vec<String> = self.catalog.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect();
        for s in open {
            self.load_tables(&s);
        }
        if !default.is_empty() && !self.catalog.columns.contains_key(&default) {
            self.request_columns(&default);
        }
    }

    fn track_transaction(&mut self, stmt: &str) {
        match sql::transaction(stmt, self.engine()) {
            Tx::Opens => self.tx_open = true,
            Tx::Closes => self.tx_open = false,
            Tx::Nothing => {}
        }
    }

    fn query_done(&mut self, tab: u64, id: u64, stmt: String, base: usize, started: Instant, res: Result<Output, DbErr>) {
        let elapsed = started.elapsed();
        match res {
            Ok(Output::Rows(rs)) => {
                let rows = if rs.has_rows() { rs.rows.len() as u64 } else { rs.affected.unwrap_or(0) };
                self.remember(&stmt, true, elapsed, Some(rows));
                self.track_transaction(&stmt);
                let result = result_of(rs, &stmt);
                if let Some(q) = self.query_mut(tab) {
                    if q.running.as_ref().is_some_and(|r| r.id == id) {
                        q.running = None;
                    }
                    q.result = Some(result);
                    q.error = None;
                    q.error_at = None;
                }
                if sql::changes_schema(&stmt) {
                    self.reload_tree(false);
                }
            }
            Ok(other) => self.stores.log.error("consulta", &format!("respuesta inesperada {other:?}")),
            Err(err) => {
                self.remember(&stmt, false, elapsed, None);
                if let Some(q) = self.query_mut(tab) {
                    if q.running.as_ref().is_some_and(|r| r.id == id) {
                        q.running = None;
                    }
                    q.error_at = err.offset_in(&stmt).map(|o| base + o);
                    q.error = Some(err.msg);
                }
            }
        }
    }

    fn script_done(&mut self, tab: u64, id: u64, started: Instant, res: Result<Output, DbErr>) {
        let out = match res {
            Ok(Output::Script(o)) => o,
            Ok(_) => return,
            Err(err) => {
                if let Some(q) = self.query_mut(tab) {
                    q.running = None;
                    q.error = Some(err.msg);
                }
                return;
            }
        };
        let mut changed_schema = false;
        for s in &out.steps {
            self.track_transaction(&s.sql);
            changed_schema |= sql::changes_schema(&s.sql);
            self.remember(&s.sql, true, Duration::from_millis(s.ms), s.rows.map(|r| r as u64).or(s.affected));
        }
        let ok = out.steps.len();
        let last = out.last.map(|rs| Data::new(rs.columns, rs.rows));
        let last_rows = last.as_ref().map(|d| d.rows.len());
        let failed = out.failed;
        if let Some(q) = self.query_mut(tab) {
            if q.running.as_ref().is_some_and(|r| r.id == id) {
                q.running = None;
            }
            q.result =
                Some(QueryResult { data: last, sql: None, outcome: Outcome::Script { ok, failed: failed.as_ref().map(|f| f.0), last_rows }, elapsed: started.elapsed() });
            q.error = failed.map(|(i, e)| format!("Sentencia {}: {}", i + 1, e.msg));
        }
        if changed_schema {
            self.reload_tree(false);
        }
    }
}

/// A statement's result: its rows, or what it changed.
fn result_of(rs: ResultSet, stmt: &str) -> QueryResult {
    let elapsed = rs.elapsed;
    if rs.has_rows() {
        let outcome = Outcome::Rows { n: rs.rows.len(), truncated: rs.truncated };
        return QueryResult { data: Some(Data::new(rs.columns, rs.rows)), sql: Some(stmt.to_string()), outcome, elapsed };
    }
    QueryResult { data: None, sql: Some(stmt.to_string()), outcome: Outcome::Changed { verb: sql::verb(stmt), n: rs.affected.unwrap_or(0) }, elapsed }
}
