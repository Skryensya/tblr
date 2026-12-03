//! The state of the app and what each action does. Keys (keys.rs) and the mouse (mouse.rs) call these; the screen
//! is drawn from this state (ui.rs).

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use tokio::runtime::Handle;

use crate::config::{self, Engine, HistoryEntry, Profile, Resume, ResumeTab, Settings, log_error};
use crate::db::{self, DbErr, DbEvent, ErrKind, Lane, Out, Req, ResultSet, Session, TableItem, TableMeta, qi, qtable};
use crate::editor::Editor;
use crate::export::{self, Format};
use crate::grid::Grid;
use crate::sql::{self, Danger, Tx};
use crate::text::Input;
use crate::theme::{self, ConnColor, Mode};

pub const PAGE: usize = 300;
pub const QUERY_CAP: usize = 10_000;
pub const EXPORT_CAP: usize = 1_000_000;
const NOTE_FOR: Duration = Duration::from_secs(4);
const LONG_NOTE: Duration = Duration::from_secs(9);
/// Counting every row of a table this big would take long: its estimate shows instead.
const EXACT_COUNT_UNDER: i64 = 500_000;

pub type Action = Box<dyn FnOnce(&mut App)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Conns,
    Work,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Tree,
    Content,
    Editor,
    Result,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Data,
    Structure,
    Indexes,
    Ddl,
}

impl View {
    pub const ALL: [View; 4] = [View::Data, View::Structure, View::Indexes, View::Ddl];
    pub fn label(self) -> &'static str {
        match self {
            View::Data => "Datos",
            View::Structure => "Estructura",
            View::Indexes => "Índices",
            View::Ddl => "DDL",
        }
    }
    fn index(self) -> usize {
        View::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }
}

// ---- the tree ------------------------------------------------------------ //

#[derive(Clone, Debug, Default)]
pub struct SchemaNode {
    pub name: String,
    pub expanded: bool,
    pub tables: Option<Vec<TableItem>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Schema(usize),
    Table(usize, usize),
    Note(usize),
}

#[derive(Debug, Default)]
pub struct Tree {
    pub schemas: Vec<SchemaNode>,
    pub loaded: bool,
    pub sel: usize,
    pub top: usize,
    pub filter: Input,
    pub filtering: bool,
}

/// Without accents or capitals, so "pedido" finds "Pedidos" and "region" finds "región".
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

/// Every word of the query is in the text.
pub fn matches(text: &str, query: &str) -> bool {
    let t = fold(text);
    fold(query).split_whitespace().all(|w| t.contains(w))
}

impl Tree {
    pub fn rows(&self) -> Vec<TreeRow> {
        let q = self.filter.value();
        let q = q.trim();
        let mut out = Vec::new();
        for (i, s) in self.schemas.iter().enumerate() {
            if q.is_empty() {
                out.push(TreeRow::Schema(i));
                if s.expanded {
                    match &s.tables {
                        Some(ts) if !ts.is_empty() => out.extend((0..ts.len()).map(|j| TreeRow::Table(i, j))),
                        _ => out.push(TreeRow::Note(i)),
                    }
                }
                continue;
            }
            let hits: Vec<usize> = s.tables.iter().flatten().enumerate().filter(|(_, t)| matches(&t.name, q)).map(|(j, _)| j).collect();
            if !hits.is_empty() || matches(&s.name, q) {
                out.push(TreeRow::Schema(i));
                out.extend(hits.into_iter().map(|j| TreeRow::Table(i, j)));
            }
        }
        out
    }

    pub fn selected(&self) -> Option<TreeRow> {
        self.rows().get(self.sel).copied()
    }

    pub fn table(&self, s: usize, t: usize) -> Option<&TableItem> {
        self.schemas.get(s)?.tables.as_ref()?.get(t)
    }

    fn select_table(&mut self, schema: &str, table: &str) {
        let rows = self.rows();
        if let Some(i) = rows.iter().position(|r| matches!(r, TreeRow::Table(s, t) if self.schemas[*s].name == schema && self.table(*s, *t).is_some_and(|x| x.name == table))) {
            self.sel = i;
        }
    }
}

// ---- tabs --------------------------------------------------------------- //

#[derive(Debug, Default)]
pub struct TableTab {
    pub schema: String,
    pub name: String,
    pub view: Option<View>,
    pub meta: Option<TableMeta>,
    pub grid: Grid,
    pub loading: bool,
    pub more: bool,
    pub filter: String,
    pub order: Option<(String, bool)>,
    pub count: Option<i64>,
    pub estimate: Option<i64>,
    pub writable: bool,
    pub is_view: bool,
    pub scroll: usize,
    pub error: Option<String>,
}

impl TableTab {
    pub fn view(&self) -> View {
        self.view.unwrap_or(View::Data)
    }
}

#[derive(Debug, Default)]
pub struct QResult {
    pub grid: Grid,
    pub summary: String,
    pub has_rows: bool,
}

#[derive(Debug)]
pub struct Running {
    pub id: u64,
    pub started: Instant,
}

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub text: String,
    pub kind: &'static str,
}

#[derive(Debug, Clone)]
pub struct Popup {
    pub items: Vec<Suggestion>,
    pub sel: usize,
    pub start: usize,
}

#[derive(Debug)]
pub struct QueryTab {
    pub n: u32,
    pub editor: Editor,
    pub result: Option<QResult>,
    pub running: Option<Running>,
    pub error: Option<String>,
    /// Where the error is in the editor (row, column), when the server says.
    pub error_at: Option<(usize, usize)>,
    pub saved_rev: u64,
    pub popup: Option<Popup>,
    /// The statement that just ran, tinted for a moment.
    pub flash: Option<(usize, usize, Instant)>,
}

#[derive(Debug)]
pub enum TabKind {
    Table(TableTab),
    Query(QueryTab),
}

#[derive(Debug)]
pub struct Tab {
    pub id: u64,
    pub kind: TabKind,
}

impl Tab {
    pub fn title(&self) -> String {
        match &self.kind {
            TabKind::Table(t) => t.name.clone(),
            TabKind::Query(q) => format!("Consulta {}", q.n),
        }
    }
}

// ---- overlays ----------------------------------------------------------- //

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Accent,
    Danger,
}

pub struct Button {
    pub label: String,
    pub tone: Tone,
    pub action: Option<Action>,
}

/// Questions that need a yes open as a modal over everything else, faded, with real buttons. For what can't be
/// undone it's red and Cancelar starts chosen, so a quick ⏎ never does it. The yes button says what it does.
pub struct Modal {
    pub title: String,
    pub body: Vec<String>,
    /// Lines of SQL shown in the body, in the editor's colors.
    pub code: Vec<String>,
    pub buttons: Vec<Button>,
    pub sel: usize,
    pub danger: bool,
}

pub struct MenuItem {
    pub label: String,
    pub key: &'static str,
    pub action: Option<Action>,
}

pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub sel: usize,
    pub x: u16,
    pub y: u16,
}

impl Menu {
    pub fn sep() -> MenuItem {
        MenuItem { label: String::new(), key: "", action: None }
    }
    pub fn item(label: impl Into<String>, key: &'static str, f: impl FnOnce(&mut App) + 'static) -> MenuItem {
        MenuItem { label: label.into(), key, action: Some(Box::new(f)) }
    }
}

#[derive(Clone, Debug)]
pub enum PickAct {
    Cmd(crate::cmds::Cmd),
    Insert(String),
    Database(String),
}

#[derive(Clone, Debug)]
pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub key: String,
    pub section: &'static str,
    pub act: PickAct,
}

pub struct Picker {
    pub title: String,
    pub input: Input,
    pub items: Vec<PickItem>,
    pub shown: Vec<usize>,
    pub sel: usize,
    pub top: usize,
}

impl Picker {
    pub fn new(title: &str, items: Vec<PickItem>) -> Picker {
        let mut p = Picker { title: title.into(), input: Input::default(), shown: Vec::new(), items, sel: 0, top: 0 };
        p.refilter();
        p
    }

    /// Filters by every typed word; the label starting with what's typed goes first, then a word starting with
    /// it, then the rest.
    pub fn refilter(&mut self) {
        let q = fold(self.input.value().trim());
        let mut scored: Vec<(u8, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| matches(&format!("{} {} {}", it.label, it.detail, it.key), &q))
            .map(|(i, it)| {
                let l = fold(&it.label);
                let first = q.split_whitespace().next().unwrap_or("");
                let rank = if q.is_empty() || l.starts_with(first) {
                    0
                } else if l.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(first)) {
                    1
                } else {
                    2
                };
                (rank, i)
            })
            .collect();
        if !q.is_empty() {
            scored.sort_by_key(|(r, i)| (*r, *i));
        }
        self.shown = scored.into_iter().map(|x| x.1).collect();
        self.sel = 0;
        self.top = 0;
    }

    pub fn chosen(&self) -> Option<&PickItem> {
        self.shown.get(self.sel).map(|i| &self.items[*i])
    }
}

pub struct Viewer {
    pub title: String,
    pub json: bool,
    pub lines: Vec<String>,
    pub top: usize,
    pub copy: String,
}

pub enum PromptKind {
    Filter { tab: u64 },
    Cell { tab: u64, row: usize, col: usize },
    SaveQuery { sql: String },
    ExportFile { format: Format },
    Phrase { phrase: String, action: Option<Action> },
}

pub struct Prompt {
    pub title: String,
    pub label: String,
    pub hint: String,
    pub input: Input,
    pub err: Option<String>,
    pub kind: PromptKind,
}

pub struct Note {
    pub text: String,
    pub err: bool,
    pub until: Instant,
}

/// Where the last frame put what a click can land on.
#[derive(Default, Clone, Debug)]
pub struct Hits {
    pub tabs: Vec<(Rect, usize)>,
    pub tree: Rect,
    pub tree_edge: u16,
    pub views: Vec<(Rect, View)>,
    pub grid: Rect,
    pub editor: Rect,
    pub result: Rect,
    pub conn_list: Rect,
    pub conn_top: usize,
    pub fields: Vec<(Rect, usize)>,
    pub form_buttons: Vec<(Rect, usize)>,
    pub modal: Rect,
    pub modal_buttons: Vec<(Rect, usize)>,
    pub menu: Rect,
    pub picker: Rect,
    pub picker_list: Rect,
    pub prompt: Rect,
    pub popup: Rect,
    pub conn_buttons: Vec<(Rect, u8)>,
}

/// What a reply that comes back is for.
#[derive(Debug)]
enum Wait {
    Schemas,
    Tables(String),
    Columns(String),
    Table(u64),
    Page { tab: u64, offset: usize },
    Count(u64),
    Query { tab: u64, sql: String, started: Instant },
    Script { tab: u64, started: Instant },
    Save { tab: u64, cells: usize },
    Databases,
    Use(String),
    Export { format: Format, file: Option<std::path::PathBuf>, table: String },
    TxEnd(&'static str),
}

pub struct PendingConn {
    pub token: u64,
    pub profile: Profile,
    pub test: bool,
    pub stage: String,
}

pub struct App {
    pub rt: Handle,
    tx: Sender<DbEvent>,
    rx: Receiver<DbEvent>,
    pub w: u16,
    pub h: u16,
    pub screen: Screen,
    pub settings: Settings,
    pub quit: bool,
    pub restart: Option<Resume>,

    // the connections
    pub profiles: Vec<Profile>,
    pub profiles_err: Option<String>,
    pub conn_sel: usize,
    pub form: Option<crate::conn::Form>,
    pub pending: Option<PendingConn>,
    pub conn_msg: Option<(String, bool)>,
    next_token: u64,

    // connected
    pub sess: Option<Session>,
    pub tree: Tree,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub focus: Focus,
    pub tree_w: u16,
    pub columns: HashMap<String, Vec<(String, Vec<String>)>>,
    /// Schemas whose tables are on their way.
    pub loading_tables: std::collections::HashSet<String>,
    /// The schemas to open again after the tree reloads.
    expand_after: Vec<String>,
    pub tx_open: bool,
    waiting: HashMap<u64, Wait>,
    next_tab: u64,
    resume: Option<Resume>,
    drafts_at: Instant,

    // on top
    pub modal: Option<Modal>,
    pub menu: Option<Menu>,
    pub help: Option<usize>,
    pub picker: Option<Picker>,
    pub viewer: Option<Viewer>,
    pub prompt: Option<Prompt>,
    pub note: Option<Note>,

    pub hits: Hits,
    pub last_click: (Instant, u16, u16),
    pub dragging: bool,
    /// Something changed and the screen should be drawn again.
    pub dirty: bool,
}

pub fn copy_text(s: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut c = if cfg!(target_os = "macos") {
        Command::new("pbcopy")
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Command::new("wl-copy")
    } else {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard"]);
        c
    };
    let mut child = c.stdin(Stdio::piped()).spawn().map_err(|e| format!("no hay portapapeles ({e})"))?;
    if let Some(mut i) = child.stdin.take() {
        i.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
    }
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

/// A note on one row: its lines joined with " · " (a server's message often brings a detail below it).
fn one_row(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// Thousands with a dot, as in Spanish: 12.345.
pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// A big number said short: 1,2 M, 34 mil.
pub fn about(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1} M", n as f64 / 1e6).replace('.', ","),
        n if n >= 10_000 => format!("{} mil", n / 1000),
        n => thousands(n),
    }
}

pub fn ms(d: Duration) -> String {
    let m = d.as_millis();
    if m < 1000 { format!("{m} ms") } else { format!("{:.1} s", d.as_secs_f64()).replace('.', ",") }
}

fn rows_word(n: usize) -> String {
    if n == 1 { "1 fila".into() } else { format!("{} filas", thousands(n as i64)) }
}

impl App {
    pub fn new(rt: Handle, demo: bool) -> App {
        let (tx, rx) = std::sync::mpsc::channel();
        let settings = Settings::load();
        let (profiles, profiles_err) = match config::load_profiles() {
            Ok(p) => (p, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let conn_sel = profiles.iter().position(|p| p.id == settings.last).unwrap_or(0);
        let tree_w = if settings.tree_width == 0 { 32 } else { settings.tree_width };
        let mut app = App {
            rt,
            tx,
            rx,
            w: 0,
            h: 0,
            screen: Screen::Conns,
            settings,
            quit: false,
            restart: None,
            profiles,
            profiles_err,
            conn_sel,
            form: None,
            pending: None,
            conn_msg: None,
            next_token: 0,
            sess: None,
            tree: Tree::default(),
            tabs: Vec::new(),
            active: 0,
            focus: Focus::Tree,
            tree_w,
            columns: HashMap::new(),
            loading_tables: Default::default(),
            expand_after: Vec::new(),
            tx_open: false,
            waiting: HashMap::new(),
            next_tab: 0,
            resume: config::resumed(),
            drafts_at: Instant::now(),
            modal: None,
            menu: None,
            help: None,
            picker: None,
            viewer: None,
            prompt: None,
            note: None,
            hits: Hits::default(),
            last_click: (Instant::now() - Duration::from_secs(5), 0, 0),
            dragging: false,
            dirty: true,
        };
        app.apply_theme(ConnColor::Ninguno);
        if demo {
            app.connect(Profile::demo(), false);
        } else if let Some(r) = &app.resume {
            if let Some(p) = app.profiles.iter().find(|p| p.id == r.conn).cloned() {
                let mut p = p;
                if !r.database.is_empty() {
                    p.database = r.database.clone();
                }
                app.connect(p, false);
            } else if r.conn == "demo" {
                app.connect(Profile::demo(), false);
            }
        }
        app
    }

    pub fn theme_mode(&self) -> Mode {
        match self.settings.theme.as_str() {
            "oscuro" => Mode::Dark,
            "claro" => Mode::Light,
            "mono" => Mode::Mono,
            _ => theme::system_mode(),
        }
    }

    pub fn apply_theme(&self, c: ConnColor) {
        theme::set(self.theme_mode(), c);
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.note = Some(Note { text: one_row(&text.into()), err: false, until: Instant::now() + NOTE_FOR });
    }

    pub fn say_long(&mut self, text: impl Into<String>) {
        self.note = Some(Note { text: one_row(&text.into()), err: false, until: Instant::now() + LONG_NOTE });
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        let text = text.into();
        log_error("pantalla", &text);
        self.note = Some(Note { text: one_row(&text), err: true, until: Instant::now() + LONG_NOTE });
    }

    pub fn engine(&self) -> Engine {
        self.sess.as_ref().map(|s| s.engine()).unwrap_or(Engine::Postgres)
    }

    pub fn read_only(&self) -> bool {
        self.sess.as_ref().is_some_and(|s| s.profile.read_only || s.info.server_read_only)
    }

    /// Nothing the user can change: read only by the connection, the server, or the user's privileges.
    pub fn cannot_write(&self) -> bool {
        self.read_only() || self.sess.as_ref().is_some_and(|s| !s.info.can_write)
    }

    // ---- connecting ------------------------------------------------------- //

    pub fn connect(&mut self, p: Profile, test: bool) {
        self.next_token += 1;
        let token = self.next_token;
        let password = if p.engine == Engine::Demo { None } else { crate::secret::load(&crate::secret::db_account(&p.id)) };
        self.connect_with(p, password, test, token);
    }

    /// Connects with a password typed in the form (not saved yet), or the saved one.
    pub fn connect_with(&mut self, p: Profile, password: Option<String>, test: bool, token: u64) {
        let ssh_pw = p.ssh.is_some() && crate::secret::load(&crate::secret::ssh_account(&p.id)).is_some();
        let stage = if p.ssh.is_some() { "abriendo el túnel SSH…" } else { "conectando…" };
        self.pending = Some(PendingConn { token, profile: p.clone(), test, stage: stage.into() });
        self.conn_msg = None;
        db::connect(&self.rt, p, password, ssh_pw, token, self.tx.clone());
    }

    pub fn new_token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    fn connected(&mut self, session: Session) {
        let p = session.profile.clone();
        self.sess = Some(session);
        self.screen = Screen::Work;
        self.tree = Tree::default();
        self.tabs.clear();
        self.columns.clear();
        self.waiting.clear();
        self.tx_open = false;
        self.focus = Focus::Tree;
        self.active = 0;
        self.form = None;
        self.apply_theme(p.color);
        if p.engine != Engine::Demo {
            self.settings.last = p.id.clone();
            self.settings.save();
        }
        // the query tabs as you left them
        for (n, text) in config::load_drafts(&p.id) {
            self.push_query(n, &text);
        }
        if !self.tabs.is_empty() {
            self.active = 0;
        }
        let system = self.settings.show_system;
        self.ask(Lane::Meta, Req::Schemas { system }, Wait::Schemas);
        if let Some(info) = self.sess.as_ref().map(|s| s.info.clone()) {
            if self.read_only() {
                self.say(format!("Conectado a {} · solo lectura", p.name));
            } else if !info.can_write {
                self.say_long(format!("Conectado como {}: tu usuario solo puede leer", info.user));
            } else {
                self.say(format!("Conectado a {}", p.name));
            }
        }
    }

    /// Back to the connections, keeping the drafts.
    pub fn disconnect(&mut self) {
        self.save_drafts(true);
        self.sess = None;
        self.tabs.clear();
        self.tree = Tree::default();
        self.waiting.clear();
        self.tx_open = false;
        self.screen = Screen::Conns;
        self.apply_theme(ConnColor::Ninguno);
        if let Ok(p) = config::load_profiles() {
            self.profiles = p;
        }
    }

    fn ask(&mut self, lane: Lane, req: Req, w: Wait) -> Option<u64> {
        let s = self.sess.as_mut()?;
        let id = s.send(lane, req);
        self.waiting.insert(id, w);
        Some(id)
    }

    // ---- events from the databases ----------------------------------------- //

    /// Takes in what the databases answered; true when something came.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(ev) = self.rx.try_recv() {
            any = true;
            self.event(ev);
        }
        if any {
            self.dirty = true;
        }
        any
    }

    fn event(&mut self, ev: DbEvent) {
        match ev {
            DbEvent::Stage { token, text } => {
                if let Some(p) = self.pending.as_mut().filter(|p| p.token == token) {
                    p.stage = text;
                }
            }
            DbEvent::Connected { token, session } => {
                let Some(p) = self.pending.take().filter(|p| p.token == token) else { return };
                if p.test {
                    let i = &session.info;
                    let what = if p.profile.read_only || i.server_read_only {
                        "solo lectura"
                    } else if i.can_write {
                        "puede cambiar datos"
                    } else {
                        "tu usuario solo puede leer"
                    };
                    let msg = format!("Funciona: {} · {} · {what}", i.version, i.user);
                    match self.form.as_mut() {
                        Some(f) => f.result = Some((msg, false)),
                        None => self.conn_msg = Some((msg, false)),
                    }
                    return; // the session goes away here: it was only a test
                }
                self.connected(session);
                if let Some(r) = self.resume.take() {
                    self.restore(r);
                }
            }
            DbEvent::Failed { token, msg, hostkey } => {
                let Some(p) = self.pending.take().filter(|p| p.token == token) else { return };
                self.resume = None;
                if let Some(k) = hostkey {
                    self.ask_trust(k, p);
                    return;
                }
                if self.screen == Screen::Work && self.sess.is_none() {
                    self.screen = Screen::Conns;
                    self.apply_theme(ConnColor::Ninguno);
                    if let Some(i) = self.profiles.iter().position(|x| x.id == p.profile.id) {
                        self.conn_sel = i;
                    }
                }
                match self.form.as_mut() {
                    Some(f) => f.result = Some((msg, true)),
                    None => self.conn_msg = Some((msg, true)),
                }
            }
            DbEvent::Reply { sess, id, res } => {
                if self.sess.as_ref().map(|s| s.id) != Some(sess) {
                    return;
                }
                if let Some(w) = self.waiting.remove(&id) {
                    self.reply(w, id, res);
                }
            }
        }
    }

    fn ask_trust(&mut self, k: crate::ssh::HostKey, p: PendingConn) {
        let profile = p.profile.clone();
        let test = p.test;
        let key = k.clone();
        self.modal = Some(Modal {
            title: "Servidor SSH nuevo".into(),
            body: vec![
                format!("Es la primera vez que este equipo se conecta a {}. Su huella es:", k.host),
                String::new(),
                format!("  {}", k.fingerprint),
                String::new(),
                "Si es el servidor que esperas, tblr lo agrega a ~/.ssh/known_hosts y sigue.".into(),
            ],
            code: Vec::new(),
            buttons: vec![
                Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                Button {
                    label: "Confiar y conectar".into(),
                    tone: Tone::Accent,
                    action: Some(Box::new(move |app: &mut App| match crate::ssh::trust(&key) {
                        Ok(()) => {
                            let token = app.new_token();
                            let pw = app.form.as_ref().and_then(|f| f.typed_password()).or_else(|| crate::secret::load(&crate::secret::db_account(&profile.id)));
                            app.connect_with(profile, pw, test, token);
                        }
                        Err(e) => app.conn_msg = Some((e, true)),
                    })),
                },
            ],
            sel: 1,
            danger: false,
        });
    }

    fn reply(&mut self, w: Wait, id: u64, res: Result<Out, DbErr>) {
        match (w, res) {
            (Wait::Schemas, Ok(Out::Schemas(names))) => {
                let (engine, db) = self.sess.as_ref().map(|s| (s.engine(), s.info.database.clone())).unwrap_or_default();
                let default = match engine {
                    Engine::Mysql => db,
                    Engine::Demo => "main".into(),
                    _ => if names.iter().any(|n| n == "public") { "public".into() } else { names.first().cloned().unwrap_or_default() },
                };
                let resumed: Vec<String> = self.resume_expanded();
                self.tree.schemas = names.into_iter().map(|name| SchemaNode { expanded: name == default || resumed.contains(&name), name, tables: None }).collect();
                self.tree.loaded = true;
                let open: Vec<String> = self.tree.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect();
                for s in open {
                    self.load_tables(&s);
                }
                if !default.is_empty() {
                    self.ask(Lane::Meta, Req::Columns { schema: default.clone() }, Wait::Columns(default));
                }
            }
            (Wait::Tables(schema), Ok(Out::Tables(ts))) => {
                self.loading_tables.remove(&schema);
                if let Some(n) = self.tree.schemas.iter_mut().find(|n| n.name == schema) {
                    n.tables = Some(ts);
                }
                self.fix_tree_sel();
            }
            (Wait::Columns(schema), Ok(Out::Columns(cols))) => {
                self.columns.insert(schema, cols);
            }
            (Wait::Table(tab), Ok(Out::Table(meta))) => {
                let ro = self.cannot_write();
                let Some(t) = self.table_tab(tab) else { return };
                t.meta = Some(meta);
                t.error = None;
                if ro {
                    t.writable = false;
                }
                self.load_page(tab, 0);
                self.count(tab);
            }
            (Wait::Page { tab, offset }, Ok(Out::Rows(rs))) => {
                let Some(t) = self.table_tab(tab) else { return };
                t.loading = false;
                t.more = rs.rows.len() >= PAGE;
                t.error = None;
                if offset == 0 {
                    let (row, col) = (t.grid.row, t.grid.col);
                    t.grid = Grid::new(rs.columns, rs.rows);
                    t.grid.row = row.min(t.grid.rows.len().saturating_sub(1));
                    t.grid.col = col.min(t.grid.columns.len().saturating_sub(1));
                } else {
                    t.grid.append(rs.rows);
                }
            }
            (Wait::Count(tab), Ok(Out::Count(n))) => {
                if let Some(t) = self.table_tab(tab) {
                    t.count = Some(n);
                }
            }
            (Wait::Query { tab, sql, started }, res) => self.query_done(tab, id, sql, started, res),
            (Wait::Script { tab, started }, res) => self.script_done(tab, id, started, res),
            (Wait::Save { tab, cells }, Ok(_)) => {
                if let Some(t) = self.table_tab(tab) {
                    t.grid.pending.clear();
                }
                self.say(format!("Guardado: {}", if cells == 1 { "1 celda".to_string() } else { format!("{cells} celdas") }));
                self.load_page(tab, 0);
            }
            (Wait::Save { .. }, Err(e)) => {
                let extra = if e.kind == ErrKind::ReadOnly || e.kind == ErrKind::Permission { "" } else { " Nada se guardó; los cambios siguen marcados." };
                self.fail(format!("{}.{extra}", e.msg.trim_end_matches('.')));
            }
            (Wait::Databases, Ok(Out::Databases(dbs))) => {
                let current = self.sess.as_ref().map(|s| s.info.database.clone()).unwrap_or_default();
                let items = dbs
                    .into_iter()
                    .map(|d| PickItem {
                        detail: if d == current { "la actual".into() } else { String::new() },
                        label: d.clone(),
                        key: String::new(),
                        section: "",
                        act: PickAct::Database(d),
                    })
                    .collect();
                self.picker = Some(Picker::new("Bases del servidor", items));
            }
            (Wait::Use(schema), Ok(_)) => self.say(format!("El editor usa ahora «{schema}»")),
            (Wait::Export { format, file, table }, Ok(Out::Rows(rs))) => self.export_done(format, file, &table, rs),
            (Wait::TxEnd(what), Ok(_)) => {
                self.tx_open = false;
                self.say(what);
            }
            (Wait::Table(tab), Err(e)) | (Wait::Page { tab, .. }, Err(e)) | (Wait::Count(tab), Err(e)) => {
                if let Some(t) = self.table_tab(tab) {
                    t.loading = false;
                    if t.error.is_none() {
                        t.error = Some(e.msg);
                    }
                }
            }
            (_, Err(e)) => self.fail(e.msg),
            (w, Ok(o)) => log_error("respuesta", &format!("{w:?} no esperaba {o:?}")),
        }
    }

    /// The schemas to open when the tree comes: those open before a reload, or before a restart.
    fn resume_expanded(&mut self) -> Vec<String> {
        let mut v = std::mem::take(&mut self.expand_after);
        if let Some(r) = &self.resume {
            v.extend(r.expanded.iter().cloned());
        }
        v
    }

    /// The tables of every schema not loaded yet, so the search finds them in closed schemas too.
    pub fn load_all_tables(&mut self) {
        let missing: Vec<String> = self.tree.schemas.iter().filter(|s| s.tables.is_none()).map(|s| s.name.clone()).collect();
        for s in missing {
            if let Some(n) = self.tree.schemas.iter_mut().find(|n| n.name == s) {
                n.tables = Some(Vec::new()); // asked for: not asked again while it comes
            }
            self.load_tables(&s);
        }
    }

    /// The columns of a schema's tables, for completion.
    pub fn request_columns(&mut self, schema: &str) {
        self.ask(Lane::Meta, Req::Columns { schema: schema.into() }, Wait::Columns(schema.into()));
    }

    pub fn load_tables(&mut self, schema: &str) {
        self.loading_tables.insert(schema.to_string());
        self.ask(Lane::Meta, Req::Tables { schema: schema.into() }, Wait::Tables(schema.into()));
    }

    fn fix_tree_sel(&mut self) {
        let n = self.tree.rows().len();
        if self.tree.sel >= n {
            self.tree.sel = n.saturating_sub(1);
        }
    }

    pub fn reload_tree(&mut self) {
        let system = self.settings.show_system;
        self.expand_after = self.tree.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect();
        self.ask(Lane::Meta, Req::Schemas { system }, Wait::Schemas);
        let schemas: Vec<String> = self.columns.keys().cloned().collect();
        for s in schemas {
            self.ask(Lane::Meta, Req::Columns { schema: s.clone() }, Wait::Columns(s));
        }
    }

    // ---- tabs ------------------------------------------------------------- //

    pub fn table_tab(&mut self, id: u64) -> Option<&mut TableTab> {
        self.tabs.iter_mut().find(|t| t.id == id).and_then(|t| match &mut t.kind {
            TabKind::Table(tt) => Some(tt),
            _ => None,
        })
    }

    pub fn query_tab(&mut self, id: u64) -> Option<&mut QueryTab> {
        self.tabs.iter_mut().find(|t| t.id == id).and_then(|t| match &mut t.kind {
            TabKind::Query(q) => Some(q),
            _ => None,
        })
    }

    pub fn current(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn current_id(&self) -> Option<u64> {
        self.current().map(|t| t.id)
    }

    fn push_query(&mut self, n: u32, text: &str) -> usize {
        self.next_tab += 1;
        let editor = Editor::new(text);
        let rev = editor.rev;
        self.tabs.push(Tab {
            id: self.next_tab,
            kind: TabKind::Query(QueryTab { n, editor, result: None, running: None, error: None, error_at: None, saved_rev: rev, popup: None, flash: None }),
        });
        self.tabs.len() - 1
    }

    /// A new query tab, with text to start from.
    pub fn new_query(&mut self, text: &str) {
        let n = self.tabs.iter().filter_map(|t| if let TabKind::Query(q) = &t.kind { Some(q.n) } else { None }).max().unwrap_or(0) + 1;
        let i = self.push_query(n, text);
        if let TabKind::Query(q) = &mut self.tabs[i].kind {
            q.editor.goto(text.len());
            q.saved_rev = 0; // saved on the next tick
        }
        self.active = i;
        self.focus = Focus::Editor;
    }

    /// Opens a table: its tab if it's open, else in the table tab you're on, else a new one.
    pub fn open_table(&mut self, schema: &str, name: &str, view: Option<View>) {
        if let Some(i) = self.tabs.iter().position(|t| matches!(&t.kind, TabKind::Table(tt) if tt.schema == schema && tt.name == name)) {
            self.active = i;
            if let (Some(v), TabKind::Table(tt)) = (view, &mut self.tabs[i].kind) {
                tt.view = Some(v);
            }
            self.focus = Focus::Content;
            return;
        }
        let item = self
            .tree
            .schemas
            .iter()
            .find(|s| s.name == schema)
            .and_then(|s| s.tables.as_ref())
            .and_then(|ts| ts.iter().find(|t| t.name == name))
            .cloned();
        self.next_tab += 1;
        let tt = TableTab {
            schema: schema.into(),
            name: name.into(),
            view,
            loading: true,
            estimate: item.as_ref().and_then(|i| i.estimate),
            writable: item.as_ref().map(|i| i.writable).unwrap_or(true),
            is_view: item.as_ref().is_some_and(|i| i.view),
            ..Default::default()
        };
        let tab = Tab { id: self.next_tab, kind: TabKind::Table(tt) };
        let reuse = matches!(self.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if tt.grid.pending.is_empty());
        if reuse {
            self.tabs[self.active] = tab;
        } else {
            self.tabs.push(tab);
            self.active = self.tabs.len() - 1;
        }
        self.focus = Focus::Content;
        let id = self.next_tab;
        self.ask(Lane::Meta, Req::Table { schema: schema.into(), table: name.into() }, Wait::Table(id));
    }

    fn page_sql(&self, t: &TableTab, offset: usize, limit: Option<usize>) -> String {
        let e = self.engine();
        let mut s = format!("SELECT * FROM {}", qtable(e, &t.schema, &t.name));
        if !t.filter.trim().is_empty() {
            s += &format!(" WHERE {}", t.filter.trim());
        }
        match &t.order {
            Some((c, desc)) => s += &format!(" ORDER BY {}{}", qi(e, c), if *desc { " DESC" } else { "" }),
            None => {
                let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
                if !pk.is_empty() {
                    s += &format!(" ORDER BY {}", pk.iter().map(|c| qi(e, c)).collect::<Vec<_>>().join(", "));
                }
            }
        }
        if let Some(l) = limit {
            s += &format!(" LIMIT {l} OFFSET {offset}");
        }
        s
    }

    pub fn load_page(&mut self, tab: u64, offset: usize) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab).and_then(|t| if let TabKind::Table(tt) = &t.kind { Some(tt) } else { None }) else { return };
        let sql = self.page_sql(t, offset, Some(PAGE));
        if let Some(t) = self.table_tab(tab) {
            t.loading = true;
        }
        self.ask(Lane::Meta, Req::Query { sql, cap: PAGE }, Wait::Page { tab, offset });
    }

    fn count(&mut self, tab: u64) {
        let e = self.engine();
        let Some(t) = self.table_tab(tab) else { return };
        if t.filter.is_empty() && t.estimate.is_some_and(|n| n >= EXACT_COUNT_UNDER) {
            return; // the estimate shows
        }
        t.count = None;
        let mut sql = format!("SELECT count(*) FROM {}", qtable(e, &t.schema, &t.name));
        if !t.filter.trim().is_empty() {
            sql += &format!(" WHERE {}", t.filter.trim());
        }
        self.ask(Lane::Meta, Req::Count { sql }, Wait::Count(tab));
    }

    /// Near the end of what's loaded: the next page.
    pub fn more_rows(&mut self) {
        let Some(id) = self.current_id() else { return };
        let Some(t) = self.table_tab(id) else { return };
        if t.more && !t.loading && t.grid.row + 30 >= t.grid.rows.len() {
            let off = t.grid.rows.len();
            self.load_page(id, off);
        }
    }

    pub fn reload_table(&mut self) {
        let Some(id) = self.current_id() else { return };
        if self.table_tab(id).is_none() {
            return;
        }
        self.load_page(id, 0);
        self.count(id);
    }

    pub fn set_filter(&mut self, tab: u64, filter: String) {
        let Some(t) = self.table_tab(tab) else { return };
        t.filter = filter;
        t.grid.row = 0;
        t.grid.top = 0;
        t.view = Some(View::Data);
        self.load_page(tab, 0);
        self.count(tab);
    }

    /// Sorts by the cursor's column: up, down, as stored.
    pub fn sort_current(&mut self) {
        let Some(id) = self.current_id() else { return };
        let Some(t) = self.table_tab(id) else { return };
        let Some(col) = t.grid.columns.get(t.grid.col).cloned() else { return };
        t.order = match &t.order {
            Some((c, false)) if *c == col => Some((col, true)),
            Some((c, true)) if *c == col => None,
            _ => Some((col, false)),
        };
        t.grid.row = 0;
        t.grid.top = 0;
        self.load_page(id, 0);
    }

    pub fn close_tab(&mut self, force: bool) {
        let Some(tab) = self.current() else { return };
        let warn = match &tab.kind {
            TabKind::Table(t) if !t.grid.pending.is_empty() => Some(format!("{} tiene cambios sin guardar: se pierden.", t.name)),
            TabKind::Query(q) if !q.editor.is_blank() => Some(format!("Se borra lo que escribiste en Consulta {}.", q.n)),
            _ => None,
        };
        if let (Some(body), false) = (warn, force) {
            self.modal = Some(Modal {
                title: format!("¿Cerrar {}?", tab.title()),
                body: vec![body],
                code: Vec::new(),
                buttons: vec![
                    Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                    Button { label: "Cerrar".into(), tone: Tone::Danger, action: Some(Box::new(|a: &mut App| a.close_tab(true))) },
                ],
                sel: 0,
                danger: true,
            });
            return;
        }
        let tab = self.tabs.remove(self.active);
        if let (TabKind::Query(q), Some(s)) = (&tab.kind, &self.sess) {
            config::drop_draft(&s.profile.id, q.n);
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.tabs.is_empty() {
            self.focus = Focus::Tree;
        } else {
            self.focus = match self.tabs[self.active].kind {
                TabKind::Table(_) => Focus::Content,
                TabKind::Query(_) => Focus::Editor,
            };
        }
    }

    pub fn switch_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
            self.focus = match self.tabs[i].kind {
                TabKind::Table(_) => Focus::Content,
                TabKind::Query(_) => Focus::Editor,
            };
        }
    }

    // ---- running SQL ------------------------------------------------------- //

    /// ctrl+e: the statement under the cursor, asking first when it's dangerous.
    pub fn run_current(&mut self, explain: bool) {
        let e = self.engine();
        let Some(id) = self.current_id() else { return };
        let Some(q) = self.query_tab(id) else {
            self.say("Abre una consulta con n para escribir SQL");
            return;
        };
        let text = q.editor.text();
        let Some(span) = sql::statement_at(&text, e, q.editor.offset()) else {
            self.say("No hay nada que ejecutar aquí");
            return;
        };
        let stmt = text[span.start..span.end].to_string();
        q.flash = Some((span.start, span.end, Instant::now()));
        q.popup = None;
        if explain {
            let prefix = if e == Engine::Demo { "EXPLAIN QUERY PLAN " } else { "EXPLAIN " };
            self.execute(id, format!("{prefix}{stmt}"));
            return;
        }
        let Some(d) = sql::danger(&stmt, e) else {
            self.execute(id, stmt);
            return;
        };
        self.confirm_danger(d, Box::new(move |a: &mut App| a.execute(id, stmt)));
    }

    /// Asks before what destroys: a modal for what can't be undone, the name typed for a whole database.
    fn confirm_danger(&mut self, d: Danger, then: Action) {
        let (title, body, yes) = match &d {
            Danger::Everything { verb, table } => {
                let (what, yes) = if verb == "DELETE" { ("borra todas las filas", "Borrar todas") } else { ("cambia todas las filas", "Cambiar todas") };
                (format!("¿Sin WHERE?"), format!("Esta sentencia {what} de «{table}»: no tiene WHERE. No se puede deshacer."), yes.to_string())
            }
            Danger::Drop { what, name } => {
                let yes = if what == "TRUNCATE" { "Vaciar" } else { "Borrar" };
                (format!("¿{what} {name}?"), format!("{what} borra «{name}» con todo lo que tiene. No se puede deshacer."), yes.to_string())
            }
            Danger::Whole { what, name } => {
                let phrase = name.clone();
                self.prompt = Some(Prompt {
                    title: format!("DROP {what} {name}"),
                    label: "Escribe el nombre para borrarla".into(),
                    hint: format!("Se borra «{name}» entera, con todas sus tablas. Solo «{name}» la borra; esc no hace nada."),
                    input: Input::default(),
                    err: None,
                    kind: PromptKind::Phrase { phrase, action: Some(then) },
                });
                return;
            }
        };
        let note = if self.tx_open { vec![String::new(), "Hay una transacción abierta: se puede deshacer con ROLLBACK.".to_string()] } else { Vec::new() };
        let mut b = vec![body];
        b.extend(note);
        self.modal = Some(Modal {
            title,
            body: b,
            code: Vec::new(),
            buttons: vec![Button { label: "Cancelar".into(), tone: Tone::Plain, action: None }, Button { label: yes, tone: Tone::Danger, action: Some(then) }],
            sel: 0,
            danger: true,
        });
    }

    pub fn execute(&mut self, tab: u64, stmt: String) {
        if self.sess.is_none() {
            return;
        }
        let started = Instant::now();
        let Some(id) = self.ask(Lane::Work, Req::Query { sql: stmt.clone(), cap: QUERY_CAP }, Wait::Query { tab, sql: stmt, started }) else { return };
        if let Some(q) = self.query_tab(tab) {
            q.running = Some(Running { id, started });
            q.error = None;
            q.error_at = None;
        }
    }

    /// F6: every statement of the tab, one after another, stopping at the first that fails.
    pub fn run_all(&mut self) {
        let e = self.engine();
        let Some(id) = self.current_id() else { return };
        let Some(q) = self.query_tab(id) else { return };
        let text = q.editor.text();
        let stmts: Vec<String> = sql::statements(&text, e).iter().map(|s| text[s.start..s.end].to_string()).collect();
        if stmts.is_empty() {
            self.say("No hay nada que ejecutar");
            return;
        }
        let dangers: Vec<Danger> = stmts.iter().filter_map(|s| sql::danger(s, e)).collect();
        let go: Action = Box::new(move |a: &mut App| {
            let started = Instant::now();
            if let Some(rid) = a.ask(Lane::Work, Req::Script { stmts, cap: QUERY_CAP }, Wait::Script { tab: id, started }) {
                if let Some(q) = a.query_tab(id) {
                    q.running = Some(Running { id: rid, started });
                    q.error = None;
                    q.error_at = None;
                }
            }
        });
        match dangers.len() {
            0 => go(self),
            1 => self.confirm_danger(dangers.into_iter().next().unwrap(), go),
            n => {
                self.modal = Some(Modal {
                    title: "¿Ejecutar todo?".into(),
                    body: vec![format!("El script tiene {n} sentencias que borran o cambian todo (DROP, TRUNCATE, o sin WHERE). No se puede deshacer.")],
                    code: Vec::new(),
                    buttons: vec![Button { label: "Cancelar".into(), tone: Tone::Plain, action: None }, Button { label: "Ejecutar todo".into(), tone: Tone::Danger, action: Some(go) }],
                    sel: 0,
                    danger: true,
                });
            }
        }
    }

    pub fn cancel(&mut self) -> bool {
        let running = self.tabs.iter().any(|t| matches!(&t.kind, TabKind::Query(q) if q.running.is_some()));
        if running {
            if let Some(s) = &self.sess {
                s.cancel();
            }
            self.say("Cancelando…");
        }
        running
    }

    fn query_done(&mut self, tab: u64, id: u64, stmt: String, started: Instant, res: Result<Out, DbErr>) {
        let conn = self.sess.as_ref().map(|s| s.profile.id.clone()).unwrap_or_default();
        let e = self.engine();
        let elapsed = started.elapsed();
        let mut hist = HistoryEntry { ts: config::now_secs(), sql: stmt.clone(), ok: res.is_ok(), ms: elapsed.as_millis() as u64, rows: None };
        match res {
            Ok(Out::Rows(rs)) => {
                hist.rows = Some(if rs.has_rows() { rs.rows.len() as u64 } else { rs.affected.unwrap_or(0) });
                match sql::transaction(&stmt, e) {
                    Tx::Opens => self.tx_open = true,
                    Tx::Closes => self.tx_open = false,
                    Tx::Nothing => {}
                }
                let changed_schema = matches!(db::verb(&stmt).as_str(), "CREATE" | "DROP" | "ALTER" | "RENAME");
                let result = result_of(rs, &stmt);
                if let Some(q) = self.query_tab(tab) {
                    if q.running.as_ref().is_some_and(|r| r.id == id) {
                        q.running = None;
                    }
                    q.result = Some(result);
                    q.error = None;
                    q.error_at = None;
                }
                if changed_schema {
                    self.reload_tree();
                }
            }
            Ok(other) => log_error("consulta", &format!("respuesta inesperada {other:?}")),
            Err(err) => {
                let at = self.error_position(tab, &stmt, &err);
                if let Some(q) = self.query_tab(tab) {
                    if q.running.as_ref().is_some_and(|r| r.id == id) {
                        q.running = None;
                    }
                    q.error = Some(err.msg.clone());
                    q.error_at = at;
                }
            }
        }
        if self.sess.as_ref().is_some_and(|s| s.engine() != Engine::Demo) {
            config::add_history(&conn, &hist);
        }
    }

    /// Where in the editor the server says the error is: its position, or (MySQL) the text after "near '".
    fn error_position(&mut self, tab: u64, stmt: &str, err: &DbErr) -> Option<(usize, usize)> {
        let q = self.query_tab(tab)?;
        let text = q.editor.text();
        let base = text.find(stmt)?;
        let off = match err.position {
            Some(chars) => stmt.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(stmt.len()),
            None => {
                let near = err.raw.split_once("near '")?.1;
                let near = near.rsplit_once("' at line").map(|x| x.0).unwrap_or(near);
                let probe: String = near.chars().take(20).collect();
                if probe.is_empty() {
                    return None;
                }
                stmt.find(&probe)?
            }
        };
        Some(q.editor.pos_of(base + off))
    }

    fn script_done(&mut self, tab: u64, id: u64, started: Instant, res: Result<Out, DbErr>) {
        let e = self.engine();
        let conn = self.sess.as_ref().map(|s| s.profile.id.clone()).unwrap_or_default();
        let out = match res {
            Ok(Out::Script(o)) => o,
            Ok(_) => return,
            Err(err) => {
                if let Some(q) = self.query_tab(tab) {
                    q.running = None;
                    q.error = Some(err.msg);
                }
                return;
            }
        };
        let mut changed_schema = false;
        for s in &out.steps {
            match sql::transaction(&s.sql, e) {
                Tx::Opens => self.tx_open = true,
                Tx::Closes => self.tx_open = false,
                Tx::Nothing => {}
            }
            changed_schema |= matches!(db::verb(&s.sql).as_str(), "CREATE" | "DROP" | "ALTER" | "RENAME");
            if e != Engine::Demo {
                config::add_history(&conn, &HistoryEntry { ts: config::now_secs(), sql: s.sql.clone(), ok: true, ms: s.ms, rows: s.rows.map(|r| r as u64).or(s.affected) });
            }
        }
        let n = out.steps.len();
        let elapsed = started.elapsed();
        let failed = out.failed.clone();
        if let Some(q) = self.query_tab(tab) {
            if q.running.as_ref().is_some_and(|r| r.id == id) {
                q.running = None;
            }
            let mut result = out.last.map(|rs| result_of(rs, "SELECT")).unwrap_or_default();
            result.summary = match &failed {
                None => format!("{} {} bien · {}", n, if n == 1 { "sentencia" } else { "sentencias" }, ms(elapsed)),
                Some((i, _)) => format!("{n} bien; la {} falló", i + 1),
            };
            if result.has_rows {
                result.summary += &format!(" · la última trajo {}", rows_word(result.grid.rows.len()));
            }
            q.result = Some(result);
            q.error = failed.map(|(i, e)| format!("Sentencia {}: {}", i + 1, e.msg));
        }
        if changed_schema {
            self.reload_tree();
        }
    }

    pub fn end_transaction(&mut self, commit: bool) {
        if !self.tx_open {
            self.say("No hay una transacción abierta");
            return;
        }
        let (sql, what) = if commit { ("COMMIT", "Transacción confirmada") } else { ("ROLLBACK", "Transacción deshecha: nada de lo que hiciste quedó") };
        self.ask(Lane::Work, Req::Query { sql: sql.into(), cap: 1 }, Wait::TxEnd(what));
    }

    pub fn use_schema(&mut self, schema: String) {
        self.ask(Lane::Work, Req::Use { schema: schema.clone() }, Wait::Use(schema.clone()));
        if !self.columns.contains_key(&schema) {
            self.ask(Lane::Meta, Req::Columns { schema: schema.clone() }, Wait::Columns(schema));
        }
    }

    pub fn ask_databases(&mut self) {
        match self.engine() {
            Engine::Postgres => {
                self.ask(Lane::Meta, Req::Databases, Wait::Databases);
            }
            Engine::Mysql => self.say("En MySQL cada base es un esquema del árbol: ábrela ahí (y m → Usar en el editor)"),
            Engine::Demo => self.say("La demo tiene una sola base"),
        }
    }

    /// PostgreSQL connects to one database at a time: another one is a new connection to it.
    pub fn switch_database(&mut self, db: String) {
        let Some(s) = &self.sess else { return };
        let mut p = s.profile.clone();
        p.database = db;
        self.save_drafts(true);
        self.sess = None;
        self.connect(p, false);
    }

    // ---- editing cells ----------------------------------------------------- //

    /// e: edits the cursor's cell, saying why when it can't be.
    pub fn edit_cell(&mut self) {
        let ro = self.read_only();
        let Some(id) = self.current_id() else { return };
        let Some(t) = self.table_tab(id) else {
            self.say("Las celdas se editan en la pestaña de una tabla (Datos)");
            return;
        };
        if t.view() != View::Data || t.grid.rows.is_empty() {
            return;
        }
        let why = if t.is_view {
            Some("Es una vista: sus filas no se editan aquí".to_string())
        } else if t.meta.as_ref().is_some_and(|m| m.primary_key().is_empty()) {
            Some(format!("{} no tiene llave primaria: tblr no sabe qué fila cambiar. Usa una consulta con WHERE", t.name))
        } else {
            None
        };
        if let Some(w) = why {
            self.say_long(w);
            return;
        }
        let (row, col) = (t.grid.row, t.grid.col);
        let column = t.grid.columns.get(col).cloned().unwrap_or_default();
        if t.meta.as_ref().is_some_and(|m| m.columns.iter().any(|c| c.name == column && c.generated)) {
            self.say_long(format!("«{column}» es una columna calculada: la base la llena sola"));
            return;
        }
        let ty = t.meta.as_ref().and_then(|m| m.columns.iter().find(|c| c.name == column)).map(|c| c.data_type.clone()).unwrap_or_default();
        let value = t.grid.value(row, col).map(String::from);
        let hint = if ro {
            "Solo lectura: el cambio se puede copiar como UPDATE para ejecutarlo donde sí se pueda".to_string()
        } else if !t.writable {
            "Tu usuario no puede cambiar esta tabla: el cambio se puede copiar como UPDATE para ejecutarlo con uno que sí".to_string()
        } else {
            "⏎ deja el cambio marcado · w guarda los cambios · esc no cambia nada".to_string()
        };
        self.prompt = Some(Prompt {
            title: format!("{column} · {ty}"),
            label: if value.is_none() { "Ahora es NULL".into() } else { String::new() },
            hint,
            input: Input::new(value.as_deref().unwrap_or("")),
            err: None,
            kind: PromptKind::Cell { tab: id, row, col },
        });
    }

    pub fn set_cell(&mut self, tab: u64, row: usize, col: usize, v: Option<String>) {
        let Some(t) = self.table_tab(tab) else { return };
        if t.grid.original(row, col).map(String::from) == v {
            t.grid.pending.remove(&(row, col));
        } else {
            t.grid.pending.insert((row, col), v);
        }
    }

    /// The UPDATEs that save the edited cells, one per row, keyed by its primary key as loaded.
    pub fn pending_sql(&self, tab: u64) -> Vec<String> {
        let e = self.engine();
        let Some(TabKind::Table(t)) = self.tabs.iter().find(|x| x.id == tab).map(|x| &x.kind) else { return Vec::new() };
        let pk = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default();
        let mut by_row: std::collections::BTreeMap<usize, Vec<(usize, Option<String>)>> = Default::default();
        for ((r, c), v) in &t.grid.pending {
            by_row.entry(*r).or_default().push((*c, v.clone()));
        }
        let val = |v: &Option<String>| v.as_deref().map(|s| db::lit(e, s)).unwrap_or_else(|| "NULL".into());
        by_row
            .into_iter()
            .map(|(r, cells)| {
                let set = cells.iter().map(|(c, v)| format!("{} = {}", qi(e, &t.grid.columns[*c]), val(v))).collect::<Vec<_>>().join(", ");
                let wher = pk
                    .iter()
                    .map(|k| {
                        let i = t.grid.columns.iter().position(|c| c == k).unwrap_or(0);
                        match t.grid.original(r, i) {
                            Some(v) => format!("{} = {}", qi(e, k), db::lit(e, v)),
                            None => format!("{} IS NULL", qi(e, k)),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                format!("UPDATE {} SET {set} WHERE {wher};", qtable(e, &t.schema, &t.name))
            })
            .collect()
    }

    /// w: shows the UPDATEs and saves them in one transaction (or, read only, copies them).
    pub fn save_edits(&mut self) {
        let ro = self.read_only();
        let Some(id) = self.current_id() else { return };
        let Some(t) = self.table_tab(id) else { return };
        let cells = t.grid.pending.len();
        let writable = t.writable;
        if cells == 0 {
            self.say("No hay cambios sin guardar");
            return;
        }
        let stmts = self.pending_sql(id);
        let code = stmts.clone();
        let joined = stmts.join("\n");
        let buttons = if ro || !writable {
            vec![
                Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                Button {
                    label: "Copiar SQL".into(),
                    tone: Tone::Accent,
                    action: Some(Box::new(move |a: &mut App| match copy_text(&joined) {
                        Ok(()) => a.say("SQL copiado: ejecútalo donde tengas permiso"),
                        Err(e) => a.fail(e),
                    })),
                },
            ]
        } else {
            vec![
                Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                Button {
                    label: "Guardar cambios".into(),
                    tone: Tone::Accent,
                    action: Some(Box::new(move |a: &mut App| {
                        a.ask(Lane::Work, Req::Exec { stmts }, Wait::Save { tab: id, cells });
                    })),
                },
            ]
        };
        let body = if ro {
            vec!["Esta conexión es de solo lectura. Copia el SQL para ejecutarlo donde sí puedas:".to_string()]
        } else if !writable {
            vec!["Tu usuario no tiene permiso para cambiar esta tabla. Copia el SQL para ejecutarlo con uno que sí:".to_string()]
        } else {
            vec![format!("Se guardan juntos, en una transacción: si uno falla, no se guarda ninguno.")]
        };
        self.modal = Some(Modal { title: format!("¿Guardar {}?", if cells == 1 { "1 cambio".to_string() } else { format!("{cells} cambios") }), body, code, buttons, sel: 1, danger: false });
    }

    pub fn undo_edit(&mut self) {
        let Some(id) = self.current_id() else { return };
        let Some(t) = self.table_tab(id) else { return };
        let key = (t.grid.row, t.grid.col);
        if t.grid.pending.remove(&key).is_some() {
            self.say("Cambio deshecho");
        } else if let Some(last) = t.grid.pending.keys().next_back().copied() {
            t.grid.pending.remove(&last);
            t.grid.row = last.0;
            t.grid.col = last.1;
            self.say("Cambio deshecho");
        } else {
            self.say("No hay cambios que deshacer");
        }
    }

    // ---- exporting --------------------------------------------------------- //

    /// The rows the export takes: the query's result, or (for a table) every row with its filter and order.
    pub fn export(&mut self, format: Format, to_file: bool) {
        let Some(tab) = self.current() else { return };
        let stem = match &tab.kind {
            TabKind::Table(t) => t.name.clone(),
            TabKind::Query(q) => format!("consulta-{}", q.n),
        };
        if to_file {
            let dir = config::home().parent().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            let path = export::free_path(&dir, &stem, format.ext());
            self.prompt = Some(Prompt {
                title: format!("Exportar {}", format.label()),
                label: "Guardar en".into(),
                hint: "⏎ guarda · esc no exporta · un archivo que ya existe no se toca".into(),
                input: Input::new(&tilde(&path.to_string_lossy())),
                err: None,
                kind: PromptKind::ExportFile { format },
            });
            return;
        }
        self.export_to(format, None);
    }

    pub fn export_to(&mut self, format: Format, file: Option<std::path::PathBuf>) {
        let e = self.engine();
        let Some(tab) = self.current() else { return };
        match &tab.kind {
            TabKind::Table(t) => {
                let sql = self.page_sql(t, 0, None);
                let table = qtable(e, &t.schema, &t.name);
                self.say("Trayendo todas las filas…");
                self.ask(Lane::Meta, Req::Query { sql, cap: EXPORT_CAP }, Wait::Export { format, file, table });
            }
            TabKind::Query(q) => {
                let Some(r) = q.result.as_ref().filter(|r| r.has_rows) else {
                    self.say("No hay filas que exportar: ejecuta una consulta primero");
                    return;
                };
                let rs = ResultSet { columns: r.grid.columns.clone(), rows: r.grid.rows.clone(), ..Default::default() };
                self.export_done(format, file, "tabla", rs);
            }
        }
    }

    fn export_done(&mut self, format: Format, file: Option<std::path::PathBuf>, table: &str, rs: ResultSet) {
        let text = export::render(format, self.engine(), table, &rs.columns, &rs.rows);
        let n = rows_word(rs.rows.len());
        match file {
            None => match copy_text(&text) {
                Ok(()) => self.say(format!("Copiado: {n} en {}", format.label())),
                Err(e) => self.fail(e),
            },
            Some(path) => {
                if path.exists() {
                    self.fail(format!("{} ya existe: no lo sobrescribo", tilde(&path.to_string_lossy())));
                    return;
                }
                match std::fs::write(&path, text) {
                    Ok(()) => self.say_long(format!("Guardado en {}: {n}", tilde(&path.to_string_lossy()))),
                    Err(err) => self.fail(format!("No pude guardar {}: {err}", path.display())),
                }
            }
        }
    }

    // ---- drafts, quitting, restarting --------------------------------------- //

    /// Keeps what's written in each query tab, at most every second (and always when leaving).
    pub fn save_drafts(&mut self, now: bool) {
        if !now && self.drafts_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.drafts_at = Instant::now();
        let Some(conn) = self.sess.as_ref().map(|s| s.profile.id.clone()) else { return };
        for t in &mut self.tabs {
            if let TabKind::Query(q) = &mut t.kind {
                if q.saved_rev != q.editor.rev {
                    config::save_draft(&conn, q.n, &q.editor.text());
                    q.saved_rev = q.editor.rev;
                }
            }
        }
    }

    /// q: asks first when something would be lost (an open transaction, unsaved cells).
    pub fn try_quit(&mut self, then: fn(&mut App)) {
        let unsaved: usize = self.tabs.iter().map(|t| if let TabKind::Table(tt) = &t.kind { tt.grid.pending.len() } else { 0 }).sum();
        if self.tx_open {
            self.modal = Some(Modal {
                title: "Hay una transacción abierta".into(),
                body: vec!["Lo que hiciste desde BEGIN aún no queda en la base. Al salir, la base lo deshace.".into()],
                code: Vec::new(),
                buttons: vec![
                    Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                    Button {
                        label: "Deshacer y salir".into(),
                        tone: Tone::Danger,
                        action: Some(Box::new(move |a: &mut App| {
                            a.tx_open = false;
                            then(a)
                        })),
                    },
                ],
                sel: 0,
                danger: true,
            });
            return;
        }
        if unsaved > 0 {
            self.modal = Some(Modal {
                title: "Hay cambios sin guardar".into(),
                body: vec![format!("{unsaved} {} sin guardar se pierden.", if unsaved == 1 { "celda editada" } else { "celdas editadas" })],
                code: Vec::new(),
                buttons: vec![
                    Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                    Button {
                        label: "Salir sin guardar".into(),
                        tone: Tone::Danger,
                        action: Some(Box::new(move |a: &mut App| {
                            for t in &mut a.tabs {
                                if let TabKind::Table(tt) = &mut t.kind {
                                    tt.grid.pending.clear();
                                }
                            }
                            then(a)
                        })),
                    },
                ],
                sel: 0,
                danger: true,
            });
            return;
        }
        then(self);
    }

    pub fn resume_state(&self) -> Resume {
        let Some(s) = &self.sess else { return Resume::default() };
        Resume {
            conn: s.profile.id.clone(),
            database: s.profile.database.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|t| match &t.kind {
                    TabKind::Table(tt) => ResumeTab { schema: tt.schema.clone(), table: tt.name.clone(), view: tt.view().index() as u8, draft: 0 },
                    TabKind::Query(q) => ResumeTab { schema: String::new(), table: String::new(), view: 0, draft: q.n },
                })
                .collect(),
            active: self.active,
            expanded: self.tree.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect(),
            focus: match self.focus {
                Focus::Tree => 0,
                Focus::Content => 1,
                Focus::Editor => 2,
                Focus::Result => 3,
            },
        }
    }

    /// After ctrl+r: the same tabs, in the same order, the same one chosen.
    fn restore(&mut self, r: Resume) {
        let drafts: Vec<Tab> = std::mem::take(&mut self.tabs);
        let mut drafts: HashMap<u32, Tab> = drafts.into_iter().filter_map(|t| if let TabKind::Query(q) = &t.kind { Some((q.n, t)) } else { None }).collect();
        for rt in &r.tabs {
            if rt.table.is_empty() {
                if let Some(t) = drafts.remove(&rt.draft) {
                    self.tabs.push(t);
                }
            } else {
                self.next_tab += 1;
                let id = self.next_tab;
                self.tabs.push(Tab {
                    id,
                    kind: TabKind::Table(TableTab { schema: rt.schema.clone(), name: rt.table.clone(), view: View::ALL.get(rt.view as usize).copied(), loading: true, writable: true, ..Default::default() }),
                });
                self.ask(Lane::Meta, Req::Table { schema: rt.schema.clone(), table: rt.table.clone() }, Wait::Table(id));
            }
        }
        let mut rest: Vec<Tab> = drafts.into_values().collect();
        rest.sort_by_key(|t| t.id);
        self.tabs.extend(rest);
        self.active = r.active.min(self.tabs.len().saturating_sub(1));
        self.focus = match r.focus {
            1 if !self.tabs.is_empty() => Focus::Content,
            2 if !self.tabs.is_empty() => Focus::Editor,
            3 if !self.tabs.is_empty() => Focus::Result,
            _ => Focus::Tree,
        };
        if let Some(TabKind::Table(t)) = self.tabs.get(self.active).map(|t| &t.kind) {
            let (s, n) = (t.schema.clone(), t.name.clone());
            self.tree.select_table(&s, &n);
        }
        self.expand_after = r.expanded;
    }

    pub fn restart(&mut self) {
        self.save_drafts(true);
        self.restart = Some(self.resume_state());
        self.quit = true;
    }

    /// Every tick: drafts, notes that ran out, the running clock.
    pub fn tick(&mut self) {
        self.save_drafts(false);
        if self.note.as_ref().is_some_and(|n| Instant::now() > n.until) {
            self.note = None;
            self.dirty = true;
        }
        if self.pending.is_some() || self.tabs.iter().any(|t| matches!(&t.kind, TabKind::Query(q) if q.running.is_some() || q.flash.is_some())) {
            self.dirty = true;
        }
        for t in &mut self.tabs {
            if let TabKind::Query(q) = &mut t.kind {
                if q.flash.is_some_and(|f| f.2.elapsed() > Duration::from_millis(500)) {
                    q.flash = None;
                }
            }
        }
    }

    /// The window came back: the connections file may have been edited by hand.
    pub fn focused(&mut self) {
        if self.screen == Screen::Conns && self.form.is_none() {
            match config::load_profiles() {
                Ok(p) => {
                    self.profiles = p;
                    self.profiles_err = None;
                    self.conn_sel = self.conn_sel.min(self.profiles.len().saturating_sub(1));
                }
                Err(e) => self.profiles_err = Some(e),
            }
        }
    }

    // ---- completion -------------------------------------------------------- //

    /// What fits where the cursor is typing: the tables after FROM, a table's columns after its name or alias
    /// and a dot, the statement's columns after SELECT or WHERE, keywords elsewhere.
    pub fn suggest(&mut self, explicit: bool) {
        let e = self.engine();
        let all_tables: Vec<(String, String)> = self
            .tree
            .schemas
            .iter()
            .flat_map(|s| s.tables.iter().flatten().map(move |t| (s.name.clone(), t.name.clone())))
            .collect();
        let schemas: Vec<String> = self.tree.schemas.iter().map(|s| s.name.clone()).collect();
        let columns = self.columns.clone();
        let Some(id) = self.current_id() else { return };
        let Some(q) = self.query_tab(id) else { return };
        let text = q.editor.text();
        let at = q.editor.offset();
        let Some(c) = sql::completion(&text, e, at) else {
            q.popup = None;
            return;
        };
        if c.prefix.is_empty() && c.qualifier.is_none() && !explicit {
            q.popup = None;
            return;
        }
        // the tables the statement names whose schema's columns haven't come yet: asked for, ready on the next key
        let unknown: Vec<String> = all_tables
            .iter()
            .filter(|(s, t)| !columns.contains_key(s) && c.tables.iter().any(|(n, _)| n == t))
            .map(|(s, _)| s.clone())
            .collect();
        let cols_of = |table: &str| -> Vec<String> {
            columns.values().flat_map(|ts| ts.iter()).filter(|(t, _)| t == table).flat_map(|(_, cs)| cs.clone()).collect()
        };
        let mut cands: Vec<Suggestion> = Vec::new();
        let mut add = |text: String, kind: &'static str| {
            if !cands.iter().any(|s: &Suggestion| s.text == text) {
                cands.push(Suggestion { text, kind });
            }
        };
        match (&c.qualifier, c.want) {
            (Some(qual), _) => {
                let table = c.tables.iter().find(|(t, a)| a.as_deref() == Some(qual.as_str()) || t == qual).map(|(t, _)| t.clone()).unwrap_or(qual.clone());
                for col in cols_of(&table) {
                    add(col, "columna");
                }
                if schemas.contains(qual) {
                    for (s, t) in &all_tables {
                        if s == qual {
                            add(t.clone(), "tabla");
                        }
                    }
                }
            }
            (None, sql::Want::Tables) => {
                for (_, t) in &all_tables {
                    add(t.clone(), "tabla");
                }
                for s in &schemas {
                    add(s.clone(), "esquema");
                }
            }
            (None, sql::Want::Columns) => {
                for (t, _) in &c.tables {
                    for col in cols_of(t) {
                        add(col, "columna");
                    }
                }
                for (t, a) in &c.tables {
                    add(a.clone().unwrap_or(t.clone()), "tabla");
                }
                for k in sql::KEYWORDS {
                    add(k.to_string(), "palabra");
                }
            }
            (None, sql::Want::Any) => {
                for k in sql::KEYWORDS {
                    add(k.to_string(), "palabra");
                }
                for (_, t) in &all_tables {
                    add(t.clone(), "tabla");
                }
            }
        }
        let p = fold(&c.prefix);
        let mut scored: Vec<(u8, Suggestion)> = cands
            .into_iter()
            .filter_map(|s| {
                let f = fold(&s.text);
                let r = if f.starts_with(&p) {
                    0
                } else if f.split('_').any(|w| w.starts_with(&p)) {
                    1
                } else if !p.is_empty() && f.contains(&p) {
                    2
                } else {
                    return None;
                };
                Some((r + if s.kind == "palabra" { 1 } else { 0 }, s))
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.text.len().cmp(&b.1.text.len())));
        let items: Vec<Suggestion> = scored.into_iter().map(|x| x.1).take(50).collect();
        if items.is_empty() || (items.len() == 1 && fold(&items[0].text) == p) {
            q.popup = None;
        } else {
            q.popup = Some(Popup { items, sel: 0, start: c.start });
        }
        for s in unknown {
            self.columns.entry(s.clone()).or_default();
            self.request_columns(&s);
        }
    }

    /// Tab: puts the chosen suggestion in place of what's typed, quoted when the name needs it.
    pub fn accept_suggestion(&mut self) -> bool {
        let e = self.engine();
        let Some(id) = self.current_id() else { return false };
        let Some(q) = self.query_tab(id) else { return false };
        let Some(p) = q.popup.take() else { return false };
        let Some(s) = p.items.get(p.sel) else { return false };
        let needs_quotes = s.kind != "palabra"
            && (!s.text.chars().all(|c| c.is_alphanumeric() || c == '_') || (e == Engine::Postgres && s.text.chars().any(|c| c.is_uppercase())) || sql::is_keyword(&s.text));
        let word = if needs_quotes { qi(e, &s.text) } else { s.text.clone() };
        let at = q.editor.offset();
        q.editor.replace(p.start, at, &word);
        true
    }
}

fn tilde(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if p.starts_with(&h) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

pub fn untilde(p: &str) -> String {
    crate::ssh::expand_home(p.trim())
}

/// A statement's result for the screen: the grid and a line that says what happened.
fn result_of(rs: ResultSet, stmt: &str) -> QResult {
    let took = ms(rs.elapsed);
    if rs.has_rows() {
        let n = rs.rows.len();
        let summary = if rs.truncated {
            format!("{} · se detuvo ahí: agrega LIMIT o un WHERE para ver otras · {took}", rows_word(n))
        } else {
            format!("{} · {took}", rows_word(n))
        };
        return QResult { grid: Grid::new(rs.columns, rs.rows), summary, has_rows: true };
    }
    let verb = db::verb(stmt);
    let n = rs.affected.unwrap_or(0);
    let summary = match verb.as_str() {
        "INSERT" => format!("{} {} · {took}", rows_word(n as usize), if n == 1 { "agregada" } else { "agregadas" }),
        "UPDATE" => format!("{} {} · {took}", rows_word(n as usize), if n == 1 { "cambiada" } else { "cambiadas" }),
        "DELETE" => format!("{} {} · {took}", rows_word(n as usize), if n == 1 { "borrada" } else { "borradas" }),
        "BEGIN" | "START" => format!("Transacción abierta: lo que hagas queda pendiente hasta COMMIT · {took}"),
        "COMMIT" | "END" => format!("Transacción confirmada · {took}"),
        "ROLLBACK" => format!("Transacción deshecha · {took}"),
        v => format!("{} listo · {took}", if v.is_empty() { "Hecho".into() } else { v }),
    };
    QResult { grid: Grid::default(), summary, has_rows: false }
}
