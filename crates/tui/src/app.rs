//! The terminal's state. Several connections can be open at once: each is an `Open`, the application's workspace
//! plus how it looks (the tree's cursor, the chosen tab, the focus, the editors and grids). One shows at a time; c
//! switches. What's on top (a modal, a menu, a list, a field) belongs to the screen, not to a connection.
//!
//! Keys (keys.rs) and the mouse (mouse.rs) call the actions here; ui.rs draws from this state.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use tblr_application::completion::{self, Suggestion};
use tblr_application::connections::{Connections, Passwords};
use tblr_application::dumps::Dumps;
use tblr_application::ports::{Event, SecretStore};
use tblr_application::workspace::{Catalog, Data, Effect, Notice, Stores, TabKind, Workspace};
use tblr_domain::catalog::TableRef;
use tblr_domain::changes::ChangeSet;
use tblr_domain::connection::{Engine, HostKey, Profile, Tint};
use tblr_domain::export::Format;
use tblr_domain::sql::{self, Danger};
use tblr_domain::text::{fold, matches};
use tblr_infrastructure::files::{self, Settings, log_error};

use crate::editor::Editor;
use crate::grid::GridView;
use crate::text::Input;
use crate::theme::{self, Mode};

const NOTE_FOR: Duration = Duration::from_secs(4);
const LONG_NOTE: Duration = Duration::from_secs(9);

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum View {
    #[default]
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
    pub fn index(self) -> usize {
        View::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }
    pub fn next(self, d: isize) -> View {
        View::ALL[((self.index() as isize + d).rem_euclid(4)) as usize]
    }
}

// ---- the tree's view ---------------------------------------------------- //

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRow {
    Schema(usize),
    Table(usize, usize),
    Note(usize),
}

#[derive(Debug, Default)]
pub struct TreeView {
    pub sel: usize,
    pub top: usize,
    pub filter: Input,
    pub filtering: bool,
    /// The cursor was put on the schema that opened by itself (once, when the schemas came).
    pub placed: bool,
}

/// The tree's rows: the schemas, the open ones with their tables; with a search, the tables that match (in every
/// schema) and the schemas that hold them.
pub fn tree_rows(cat: &Catalog, filter: &str) -> Vec<TreeRow> {
    let q = filter.trim();
    let mut out = Vec::new();
    for (i, s) in cat.schemas.iter().enumerate() {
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

// ---- a tab's view ------------------------------------------------------- //

#[derive(Debug, Clone)]
pub struct Popup {
    pub items: Vec<Suggestion>,
    pub sel: usize,
    pub start: usize,
}

#[derive(Debug, Default)]
pub struct TabView {
    pub view: View,
    pub grid: GridView,
    /// The scroll of Estructura, Índices and DDL.
    pub scroll: usize,
    /// A query tab's text.
    pub editor: Option<Editor>,
    pub saved_rev: u64,
    /// A diagram tab's view.
    pub diagram: crate::diagram::DiagramView,
    pub popup: Option<Popup>,
    /// The statement that just ran, tinted for a moment.
    pub flash: Option<(usize, usize, Instant)>,
}

/// An open connection: the workspace and how it looks.
pub struct Open {
    pub ws: Workspace,
    pub tree: TreeView,
    pub views: HashMap<u64, TabView>,
    pub active: usize,
    pub focus: Focus,
}

impl Open {
    pub fn active_id(&self) -> Option<u64> {
        self.ws.tabs.get(self.active).map(|t| t.id)
    }

    pub fn view(&mut self, id: u64) -> &mut TabView {
        self.views.entry(id).or_default()
    }

    pub fn tree_rows(&self) -> Vec<TreeRow> {
        tree_rows(&self.ws.catalog, &self.tree.filter.value())
    }

    pub fn tree_selected(&self) -> Option<TreeRow> {
        self.tree_rows().get(self.tree.sel).copied()
    }

    /// The table a tree row is.
    pub fn tree_table(&self, row: TreeRow) -> Option<TableRef> {
        let TreeRow::Table(s, t) = row else { return None };
        let schema = self.ws.catalog.schemas.get(s)?;
        Some(TableRef::new(&schema.name, &schema.tables.as_ref()?.get(t)?.name))
    }

    pub fn tree_schema(&self, row: TreeRow) -> Option<String> {
        match row {
            TreeRow::Schema(i) | TreeRow::Table(i, _) | TreeRow::Note(i) => self.ws.catalog.schemas.get(i).map(|s| s.name.clone()),
        }
    }

    /// The grid on screen (a table's Datos, or a query's rows): its view and its rows, and the pending changes.
    pub fn grid(&mut self) -> Option<(&mut GridView, &Data, Option<&ChangeSet>)> {
        let id = self.active_id()?;
        let view = self.views.entry(id).or_default();
        let tab = self.ws.tabs.iter().find(|t| t.id == id)?;
        let (data, changes) = match &tab.kind {
            TabKind::Table(t) if view.view == View::Data => (&t.data, Some(&t.changes)),
            TabKind::Query(q) => (q.result.as_ref()?.data.as_ref()?, None),
            _ => return None,
        };
        view.grid.sync(data);
        Some((&mut view.grid, data, changes))
    }

    /// The cursor's cell on screen and its value (with its pending change).
    pub fn cell(&mut self) -> Option<(usize, usize, String, Option<String>)> {
        let (g, d, ch) = self.grid()?;
        let (r, c) = (g.row, g.col);
        if r >= d.rows.len() {
            return None;
        }
        let col = d.columns.get(c)?.clone();
        let v = match ch.and_then(|ch| ch.get(r, c)) {
            Some(v) => v.clone(),
            None => d.rows[r].get(c).cloned().flatten(),
        };
        Some((r, c, col, v))
    }

    fn focus_for(&self, i: usize) -> Focus {
        match self.ws.tabs.get(i).map(|t| &t.kind) {
            Some(TabKind::Query(_)) => Focus::Editor,
            Some(TabKind::Table(_)) | Some(TabKind::Diagram(_)) => Focus::Content,
            None => Focus::Tree,
        }
    }

    pub fn switch_tab(&mut self, i: usize) {
        if i < self.ws.tabs.len() {
            self.active = i;
            self.focus = self.focus_for(i);
        }
    }

    /// Keeps the drafts of the query tabs whose text changed (or all of them, now).
    pub fn save_drafts(&mut self) {
        for t in &self.ws.tabs {
            if let (TabKind::Query(q), Some(v)) = (&t.kind, self.views.get_mut(&t.id)) {
                if let Some(e) = &v.editor {
                    if v.saved_rev != e.rev {
                        self.ws.save_draft(q.n, &e.text());
                        v.saved_rev = e.rev;
                    }
                }
            }
        }
    }

    /// Unsaved cell changes in every tab.
    pub fn unsaved(&self) -> usize {
        self.ws.tabs.iter().map(|t| if let TabKind::Table(tt) = &t.kind { tt.changes.len() } else { 0 }).sum()
    }
}

// ---- on top --------------------------------------------------------------- //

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
    /// SQL shown in the body, in the editor's colors.
    pub code: Vec<String>,
    pub buttons: Vec<Button>,
    pub sel: usize,
    pub danger: bool,
}

impl Modal {
    /// A red question with Cancelar chosen and one button that does it.
    pub fn danger(title: impl Into<String>, body: Vec<String>, yes: impl Into<String>, action: Action) -> Modal {
        Modal {
            title: title.into(),
            body,
            code: Vec::new(),
            buttons: vec![
                Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                Button { label: yes.into(), tone: Tone::Danger, action: Some(action) },
            ],
            sel: 0,
            danger: true,
        }
    }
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
    /// Show an open connection.
    Switch(usize),
    /// Open a saved connection, by its id.
    Open(String),
    /// The connections screen.
    Manage,
}

#[derive(Clone, Debug)]
pub struct PickItem {
    pub label: String,
    pub detail: String,
    pub key: String,
    pub section: &'static str,
    pub act: PickAct,
    /// Drawn in this connection's color.
    pub tint: Tint,
}

impl PickItem {
    pub fn new(label: impl Into<String>, detail: impl Into<String>, act: PickAct) -> PickItem {
        PickItem { label: label.into(), detail: detail.into(), key: String::new(), section: "", act, tint: Tint::None }
    }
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

    /// Filters by every typed word; the label starting with what's typed goes first, then a word starting with it,
    /// then the rest.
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
    /// A tab's rows (or this table's, from the tree) to a file, in the background.
    DumpFile { format: Format, table: Option<TableRef> },
    /// A whole database (in MySQL, this schema).
    DumpDatabase { schema: Option<String> },
    /// A .sql or .zip to read into a new query tab.
    OpenScript,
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
    pub conns: Vec<(Rect, usize)>,
    pub tabs: Vec<(Rect, usize)>,
    pub tree: Rect,
    pub tree_edge: u16,
    pub views: Vec<(Rect, View)>,
    pub grid: Rect,
    /// The area a diagram is drawn in.
    pub diagram: Rect,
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
    /// The dumps' mark on the top bar.
    pub dumps: Rect,
}

/// What a connection being made is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Probar: say what it can do, then let it go.
    Test,
    /// A new open connection.
    Open,
    /// In place of an open one (another database of the same server).
    Replace(u64),
}

pub struct PendingConn {
    pub token: u64,
    pub profile: Profile,
    pub purpose: Purpose,
    pub stage: String,
}

// ---- restarting in place --------------------------------------------------- //

/// Where tblr was, for ctrl+r: every open connection with its tabs, and which one showed.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Resume {
    pub open: Vec<ResumeConn>,
    pub current: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResumeConn {
    pub conn: String,
    pub database: String,
    pub tabs: Vec<ResumeTab>,
    pub active: usize,
    pub expanded: Vec<String>,
    pub focus: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumeTab {
    pub schema: String,
    pub table: String, // empty: a query tab
    pub view: u8,
    pub draft: u32,
}

pub struct App {
    pub w: u16,
    pub h: u16,
    pub screen: Screen,
    pub settings: Settings,
    pub quit: bool,
    pub restart: Option<Vec<u8>>,

    // the connections
    pub conns: Connections,
    secrets: Rc<dyn SecretStore>,
    pub profiles: Vec<Profile>,
    pub profiles_err: Option<String>,
    pub conn_sel: usize,
    pub form: Option<crate::conn::Form>,
    pub pending: Vec<PendingConn>,
    pub conn_msg: Option<(String, bool)>,
    events: Receiver<Event>,
    stores: Stores,
    resuming: HashMap<u64, ResumeConn>,
    resume_current: String,

    // the open ones
    pub open: Vec<Open>,
    pub current: usize,
    pub tree_w: u16,
    drafts_at: Instant,

    // on top
    pub modal: Option<Modal>,
    pub menu: Option<Menu>,
    pub help: Option<usize>,
    pub picker: Option<Picker>,
    pub viewer: Option<Viewer>,
    pub prompt: Option<Prompt>,
    pub note: Option<Note>,
    pub dumps_panel: Option<crate::dumps::Panel>,

    /// The dumps of this session, of every connection.
    pub dumps: Dumps,

    pub hits: Hits,
    pub last_click: (Instant, u16, u16),
    pub dragging: bool,
    /// Something changed and the screen should be drawn again.
    pub dirty: bool,
}

/// A note on one row: its lines joined with " · " (a server's message often brings a detail below it).
fn one_row(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub fn copy_text(s: &str) -> Result<(), String> {
    tblr_infrastructure::desktop::copy(s)
}

impl App {
    /// The app over its ports (main.rs and the tests put them together). `demo` opens the made-up shop; `resume`
    /// is what the previous process left when this start is a restart (ctrl+r).
    pub fn new(conns: Connections, secrets: Rc<dyn SecretStore>, stores: Stores, events: Receiver<Event>, demo: bool, resume: Option<Vec<u8>>) -> App {
        let settings = Settings::load();
        let (profiles, profiles_err) = match conns.list() {
            Ok(p) => (p, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let conn_sel = profiles.iter().position(|p| p.id == settings.last).unwrap_or(0);
        let tree_w = if settings.tree_width == 0 { 32 } else { settings.tree_width };
        let mut app = App {
            w: 0,
            h: 0,
            screen: Screen::Conns,
            settings,
            quit: false,
            restart: None,
            conns,
            secrets,
            profiles,
            profiles_err,
            conn_sel,
            form: None,
            pending: Vec::new(),
            conn_msg: None,
            events,
            stores,
            resuming: HashMap::new(),
            resume_current: String::new(),
            open: Vec::new(),
            current: 0,
            tree_w,
            drafts_at: Instant::now(),
            modal: None,
            menu: None,
            help: None,
            picker: None,
            viewer: None,
            prompt: None,
            note: None,
            dumps_panel: None,
            dumps: Dumps::default(),
            hits: Hits::default(),
            last_click: (Instant::now() - Duration::from_secs(5), 0, 0),
            dragging: false,
            dirty: true,
        };
        app.apply_theme(Tint::None);
        let resume = resume.and_then(|b| serde_json::from_slice::<Resume>(&b).ok());
        if demo {
            app.connect(Profile::demo(), Purpose::Open);
        } else if let Some(r) = resume {
            app.resume_current = r.current.clone();
            for rc in r.open {
                let found = app.profiles.iter().find(|p| p.id == rc.conn).cloned().or_else(|| (rc.conn == "demo").then(Profile::demo));
                if let Some(mut p) = found {
                    if !rc.database.is_empty() {
                        p.database = rc.database.clone();
                    }
                    let token = app.connect(p, Purpose::Open);
                    app.resuming.insert(token, rc);
                }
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

    pub fn apply_theme(&self, t: Tint) {
        theme::set(self.theme_mode(), t);
    }

    /// The theme with the color of the connection on screen.
    pub fn retheme(&self) {
        let t = match self.screen {
            Screen::Work => self.ws().map(|o| o.ws.profile().tint).unwrap_or_default(),
            Screen::Conns => Tint::None,
        };
        self.apply_theme(t);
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

    // ---- the open connection on screen ----------------------------------- //

    pub fn ws(&self) -> Option<&Open> {
        self.open.get(self.current)
    }

    pub fn ws_mut(&mut self) -> Option<&mut Open> {
        self.open.get_mut(self.current)
    }

    pub fn engine(&self) -> Engine {
        self.ws().map(|o| o.ws.engine()).unwrap_or_default()
    }

    pub fn read_only(&self) -> bool {
        self.ws().is_some_and(|o| o.ws.read_only())
    }

    pub fn focus(&self) -> Focus {
        self.ws().map(|o| o.focus).unwrap_or(Focus::Tree)
    }

    pub fn set_focus(&mut self, f: Focus) {
        if let Some(o) = self.ws_mut() {
            o.focus = f;
        }
    }

    pub fn current_id(&self) -> Option<u64> {
        self.ws().and_then(|o| o.active_id())
    }

    pub fn current_kind(&self) -> Option<&TabKind> {
        let o = self.ws()?;
        o.ws.tab(o.active_id()?).map(|t| &t.kind)
    }

    pub fn is_table_tab(&self) -> bool {
        matches!(self.current_kind(), Some(TabKind::Table(_)))
    }

    pub fn is_query_tab(&self) -> bool {
        matches!(self.current_kind(), Some(TabKind::Query(_)))
    }

    /// The view of the tab on screen.
    pub fn tab_view(&mut self) -> Option<&mut TabView> {
        let o = self.ws_mut()?;
        let id = o.active_id()?;
        Some(o.view(id))
    }

    pub fn editor(&mut self) -> Option<&mut Editor> {
        self.tab_view()?.editor.as_mut()
    }

    // ---- connecting ------------------------------------------------------- //

    /// Connects with the saved password; the token the answer will come with.
    pub fn connect(&mut self, p: Profile, purpose: Purpose) -> u64 {
        self.connect_with(p, Passwords::default(), purpose)
    }

    /// Connects with passwords typed in the form (not saved yet), or the saved ones.
    pub fn connect_with(&mut self, p: Profile, pw: Passwords, purpose: Purpose) -> u64 {
        let token = self.conns.connect(&p, &pw);
        let stage = if p.ssh.is_some() { "abriendo el túnel SSH…" } else { "conectando…" };
        self.pending.retain(|x| x.profile.id != p.id || x.purpose != purpose);
        self.pending.push(PendingConn { token, profile: p, purpose, stage: stage.into() });
        self.conn_msg = None;
        token
    }

    /// Whether the saved connection with this id is open; its index.
    pub fn open_index(&self, id: &str) -> Option<usize> {
        self.open.iter().position(|o| o.ws.profile().id == id)
    }

    pub fn has_password(&self, p: &Profile) -> bool {
        self.secrets.load(&p.password_account()).is_some()
    }

    pub fn has_ssh_password(&self, p: &Profile) -> bool {
        self.secrets.load(&p.ssh_account()).is_some()
    }

    /// Opens a saved connection, or shows it if it's open already.
    pub fn open_connection(&mut self, p: Profile) {
        match self.open_index(&p.id) {
            Some(i) => self.switch_to(i),
            None => {
                self.connect(p, Purpose::Open);
            }
        }
    }

    /// Shows another open connection.
    pub fn switch_to(&mut self, i: usize) {
        if i >= self.open.len() {
            return;
        }
        if let Some(o) = self.ws_mut() {
            o.save_drafts();
        }
        let changed = i != self.current || self.screen != Screen::Work;
        self.current = i;
        self.screen = Screen::Work;
        self.form = None;
        self.retheme();
        if changed && self.open.len() > 1 {
            let name = self.open[i].ws.profile().name.clone();
            self.say(format!("Ahora en «{name}»"));
        }
    }

    /// PostgreSQL connects to one database at a time: another one replaces this connection with one to it.
    pub fn switch_database(&mut self, db: String) {
        let Some(o) = self.ws_mut() else { return };
        o.save_drafts();
        let mut p = o.ws.profile().clone();
        let old = o.ws.id();
        p.database = db;
        self.connect(p, Purpose::Replace(old));
    }

    pub fn cycle_connection(&mut self, d: isize) {
        let n = self.open.len();
        if n > 1 {
            self.switch_to(((self.current as isize + d).rem_euclid(n as isize)) as usize);
        }
    }

    /// The quick switcher (c): the open connections first, then the saved ones, then managing them.
    pub fn switcher(&mut self) {
        let mut items = Vec::new();
        for (i, o) in self.open.iter().enumerate() {
            let p = o.ws.profile();
            let mut it = PickItem::new(format!("● {}", p.name), if i == self.current { "en pantalla".to_string() } else { p.summary() }, PickAct::Switch(i));
            it.section = "Abiertas";
            it.tint = p.tint;
            items.push(it);
        }
        for p in &self.profiles {
            if self.open_index(&p.id).is_none() {
                let mut it = PickItem::new(&p.name, p.summary(), PickAct::Open(p.id.clone()));
                it.section = "Guardadas";
                it.tint = p.tint;
                items.push(it);
            }
        }
        let mut manage = PickItem::new("Administrar conexiones…", "nueva, editar, borrar", PickAct::Manage);
        manage.section = "Conexiones";
        items.push(manage);
        let mut p = Picker::new("Conexiones", items);
        if self.open.len() > 1 {
            p.sel = (self.current + 1) % self.open.len(); // the other one, ready for ⏎
        }
        self.picker = Some(p);
    }

    /// The connections screen; esc comes back.
    pub fn manage_connections(&mut self) {
        if let Some(o) = self.ws_mut() {
            o.save_drafts();
        }
        self.screen = Screen::Conns;
        self.retheme();
        self.refresh_profiles();
    }

    pub fn refresh_profiles(&mut self) {
        match self.conns.list() {
            Ok(p) => {
                self.profiles = p;
                self.profiles_err = None;
                self.conn_sel = self.conn_sel.min(self.profiles.len().saturating_sub(1));
            }
            Err(e) => self.profiles_err = Some(e),
        }
    }

    /// Closes the open connection on screen, asking first when something would be lost.
    pub fn close_connection(&mut self) {
        let Some(o) = self.ws() else { return };
        let name = o.ws.profile().name.clone();
        let warn = if o.ws.tx_open {
            Some("Hay una transacción abierta: la base deshace lo que hiciste desde BEGIN.".to_string())
        } else if o.unsaved() > 0 {
            Some(format!("{} sin guardar se pierden.", cells(o.unsaved())))
        } else {
            None
        };
        let close: Action = Box::new(|a: &mut App| a.drop_current());
        match warn {
            Some(w) => self.modal = Some(Modal::danger(format!("¿Cerrar «{name}»?"), vec![w], "Cerrar", close)),
            None => close(self),
        }
    }

    /// Opens the connection on screen again, in its place, with the same tabs and the same tab chosen. For a
    /// connection the server dropped, or after the database changed under it. Asks first when something would be lost.
    pub fn reconnect(&mut self) {
        let Some(o) = self.ws() else { return };
        let name = o.ws.profile().name.clone();
        let warn = if o.ws.tx_open {
            Some("Hay una transacción abierta: la base deshace lo que hiciste desde BEGIN.".to_string())
        } else if o.unsaved() > 0 {
            Some(format!("{} sin guardar se pierden.", cells(o.unsaved())))
        } else {
            None
        };
        let go: Action = Box::new(|a: &mut App| a.reconnect_now());
        match warn {
            Some(w) => self.modal = Some(Modal::danger(format!("¿Reconectar «{name}»?"), vec![w], "Reconectar", go)),
            None => go(self),
        }
    }

    fn reconnect_now(&mut self) {
        let Some(o) = self.ws_mut() else { return };
        o.save_drafts();
        let rc = Self::resume_conn(o);
        let profile = o.ws.profile().clone();
        let old = o.ws.id();
        let name = profile.name.clone();
        let token = self.connect(profile, Purpose::Replace(old));
        self.resuming.insert(token, rc);
        self.say(format!("Reconectando «{name}»…"));
    }

    fn drop_current(&mut self) {
        if self.current >= self.open.len() {
            return;
        }
        let mut o = self.open.remove(self.current);
        o.save_drafts();
        let id = o.ws.profile().id.clone();
        let going = self.dumps.running().iter().filter(|j| j.conn_id == id).count();
        if going > 0 {
            self.say_long(if going == 1 { "El dump sigue en segundo plano: D muestra cómo va".into() } else { format!("Los {going} dumps siguen en segundo plano: D muestra cómo van") });
        }
        if self.open.is_empty() {
            self.current = 0;
            self.screen = Screen::Conns;
            self.refresh_profiles();
        } else {
            self.current = self.current.min(self.open.len() - 1);
        }
        self.retheme();
    }

    // ---- events from the databases ----------------------------------------- //

    /// Takes in what the databases answered; true when something came.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(ev) = self.events.try_recv() {
            any = true;
            self.event(ev);
        }
        let mut effects = Vec::new();
        for o in &mut self.open {
            effects.extend(o.ws.take_effects());
            // the cursor starts on the schema that opened by itself (public, or the connection's database)
            if o.ws.catalog.loaded && !o.tree.placed {
                o.tree.placed = true;
                let rows = o.tree_rows();
                if let Some(i) = rows.iter().position(|r| matches!(r, TreeRow::Schema(s) if o.ws.catalog.schemas[*s].expanded)) {
                    o.tree.sel = i;
                }
            }
        }
        for e in effects {
            any = true;
            self.effect(e);
        }
        if any {
            self.dirty = true;
        }
        any
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Dump { job, update } => {
                if let Some(n) = self.dumps.apply(job, update) {
                    // seen already if the list is open
                    if self.dumps_panel.is_some() {
                        self.dumps.mark_seen();
                    }
                    self.effect(Effect::Note(n));
                }
            }
            Event::Stage { token, text } => {
                if let Some(p) = self.pending.iter_mut().find(|p| p.token == token) {
                    p.stage = text;
                }
            }
            Event::Connected { token, session } => {
                let Some(i) = self.pending.iter().position(|p| p.token == token) else { return };
                let p = self.pending.remove(i);
                self.forget_test_secret(&p);
                if p.purpose == Purpose::Test {
                    let info = &session.info;
                    let what = if p.profile.read_only || info.server_read_only {
                        "solo lectura"
                    } else if info.can_write {
                        "puede cambiar datos"
                    } else {
                        "tu usuario solo puede leer"
                    };
                    let msg = format!("Funciona: {} · {} · {what}", info.version, info.user);
                    match self.form.as_mut() {
                        Some(f) => f.result = Some((msg, false)),
                        None => self.conn_msg = Some((msg, false)),
                    }
                    return; // the session goes away here: it was only a test
                }
                let resume = self.resuming.remove(&token);
                let expand = resume.as_ref().map(|r| r.expanded.clone()).unwrap_or_default();
                let ws = Workspace::open(session, self.stores.clone(), self.settings.show_system, expand);
                self.opened(ws, p.purpose, resume);
            }
            Event::Failed { token, msg, hostkey } => {
                let Some(i) = self.pending.iter().position(|p| p.token == token) else { return };
                let p = self.pending.remove(i);
                self.forget_test_secret(&p);
                self.resuming.remove(&token);
                if let Some(k) = hostkey {
                    self.ask_trust(k, p);
                    return;
                }
                if self.screen == Screen::Work && p.purpose != Purpose::Test && self.open.is_empty() {
                    self.screen = Screen::Conns;
                    self.retheme();
                }
                if let Some(i) = self.profiles.iter().position(|x| x.id == p.profile.id) {
                    self.conn_sel = i;
                }
                match (self.form.as_mut(), self.screen) {
                    (Some(f), _) => f.result = Some((msg, true)),
                    (None, Screen::Conns) => self.conn_msg = Some((msg, true)),
                    (None, Screen::Work) => self.fail(format!("{}: {msg}", p.profile.name)),
                }
            }
            Event::Reply { session, id, result } => {
                if let Some(o) = self.open.iter_mut().find(|o| o.ws.id() == session) {
                    o.ws.apply(id, result);
                }
            }
        }
    }

    /// A connection came: a new open one (shown), or in place of the one it replaces.
    fn opened(&mut self, ws: Workspace, purpose: Purpose, resume: Option<ResumeConn>) {
        let p = ws.profile().clone();
        let mut o = Open { ws, tree: TreeView::default(), views: HashMap::new(), active: 0, focus: Focus::Tree };
        // the query tabs as they were left
        let ids: Vec<(u64, u32)> = o.ws.tabs.iter().filter_map(|t| if let TabKind::Query(q) = &t.kind { Some((t.id, q.n)) } else { None }).collect();
        for (id, n) in ids {
            let editor = Editor::new(&o.ws.draft(n));
            let rev = editor.rev;
            o.views.insert(id, TabView { editor: Some(editor), saved_rev: rev, ..Default::default() });
        }
        if let Some(r) = &resume {
            restore(&mut o, r);
        }
        let info = o.ws.session.info.clone();
        let read_only = o.ws.read_only();
        let index = match purpose {
            Purpose::Replace(old) => match self.open.iter().position(|x| x.ws.id() == old) {
                Some(i) => {
                    self.open[i] = o;
                    i
                }
                None => {
                    self.open.push(o);
                    self.open.len() - 1
                }
            },
            _ => {
                self.open.push(o);
                self.open.len() - 1
            }
        };
        if p.engine != Engine::Demo {
            self.settings.last = p.id.clone();
            self.settings.save();
        }
        // a restart shows the one that showed; anything else shows what just opened
        let show = resume.is_none() || self.resume_current == p.id || self.open.len() == 1 || (matches!(purpose, Purpose::Replace(_)) && self.current == index);
        if show {
            self.current = index;
            self.screen = Screen::Work;
            self.form = None;
            self.retheme();
            if read_only {
                self.say(format!("Conectado a {} · solo lectura", p.name));
            } else if !info.can_write {
                self.say_long(format!("Conectado como {}: tu usuario solo puede leer", info.user));
            } else {
                self.say(format!("Conectado a {}", p.name));
            }
        }
    }

    /// Probar on a connection not saved yet put its SSH password among the secrets for ssh to read: it goes away
    /// with the answer.
    fn forget_test_secret(&self, p: &PendingConn) {
        if p.purpose == Purpose::Test && !self.profiles.iter().any(|x| x.id == p.profile.id) {
            self.secrets.forget(&p.profile.ssh_account());
        }
    }

    fn ask_trust(&mut self, k: HostKey, p: PendingConn) {
        let profile = p.profile.clone();
        let purpose = p.purpose;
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
                    action: Some(Box::new(move |app: &mut App| match app.conns.trust(&key) {
                        Ok(()) => {
                            let pw = app.form.as_ref().map(|f| f.passwords()).unwrap_or_default();
                            app.connect_with(profile, pw, purpose);
                        }
                        Err(e) => app.conn_msg = Some((e, true)),
                    })),
                },
            ],
            sel: 1,
            danger: false,
        });
    }

    fn effect(&mut self, e: Effect) {
        match e {
            Effect::Note(Notice::Info(t)) => self.say(t),
            Effect::Note(Notice::Long(t)) => self.say_long(t),
            Effect::Note(Notice::Error(t)) => self.fail(t),
            Effect::Databases { list, current } => {
                let items = list.into_iter().map(|d| PickItem::new(d.clone(), if d == current { "la actual" } else { "" }, PickAct::Database(d))).collect();
                self.picker = Some(Picker::new("Bases del servidor", items));
            }
            Effect::Export { format, file, text, rows } => {
                let n = rows_word(rows);
                match file {
                    None => match copy_text(&text) {
                        Ok(()) => self.say(format!("Copiado: {n} en {}", format_label(format))),
                        Err(err) => self.fail(err),
                    },
                    Some(path) => match files::write_new(std::path::Path::new(&untilde(&path)), &text) {
                        Ok(()) => self.say_long(format!("Guardado en {path}: {n}")),
                        Err(err) => self.fail(err),
                    },
                }
            }
        }
    }

    // ---- tabs ------------------------------------------------------------- //

    /// Opens a table (in a view), shown with the focus on it.
    pub fn open_table(&mut self, t: &TableRef, view: Option<View>) {
        let Some(o) = self.ws_mut() else { return };
        let reuse = o.active_id();
        let id = o.ws.open_table(t, reuse);
        let i = o.ws.index_of(id).unwrap_or(0);
        let fresh = !o.views.contains_key(&id);
        // a tab replaced in place takes a new view
        if let Some(old) = reuse {
            if o.ws.tab(old).is_none() {
                o.views.remove(&old);
            }
        }
        let v = o.view(id);
        if let Some(view) = view {
            v.view = view;
            v.scroll = 0;
        } else if fresh {
            v.view = View::Data;
        }
        o.active = i;
        o.focus = Focus::Content;
    }

    /// A new query tab, with text to start from.
    pub fn new_query(&mut self, text: &str) {
        let Some(o) = self.ws_mut() else { return };
        let id = o.ws.new_query();
        let mut editor = Editor::new(text);
        editor.goto(text.len());
        o.views.insert(id, TabView { editor: Some(editor), saved_rev: 0, ..Default::default() });
        o.active = o.ws.index_of(id).unwrap_or(0);
        o.focus = Focus::Editor;
    }

    pub fn close_tab(&mut self, force: bool) {
        let Some(o) = self.ws_mut() else { return };
        let Some(id) = o.active_id() else { return };
        let title = o.ws.tab(id).map(|t| t.title()).unwrap_or_default();
        let warn = match o.ws.tab(id).map(|t| &t.kind) {
            Some(TabKind::Table(t)) if !t.changes.is_empty() => Some(format!("{} tiene cambios sin guardar: se pierden.", t.table.name)),
            Some(TabKind::Query(q)) if o.views.get(&id).and_then(|v| v.editor.as_ref()).is_some_and(|e| !e.is_blank()) => {
                Some(format!("Se borra lo que escribiste en Consulta {}.", q.n))
            }
            _ => None,
        };
        if let (Some(body), false) = (warn, force) {
            self.modal = Some(Modal::danger(format!("¿Cerrar {title}?"), vec![body], "Cerrar", Box::new(|a: &mut App| a.close_tab(true))));
            return;
        }
        o.ws.close_tab(id);
        o.views.remove(&id);
        o.active = o.active.min(o.ws.tabs.len().saturating_sub(1));
        o.focus = o.focus_for(o.active);
    }

    pub fn switch_tab(&mut self, i: usize) {
        if let Some(o) = self.ws_mut() {
            o.switch_tab(i);
        }
    }

    // ---- running SQL ------------------------------------------------------- //

    /// ctrl+e: the statement under the cursor, asking first when it's dangerous. explain: its plan.
    pub fn run_current(&mut self, explain: bool) {
        let e = self.engine();
        let Some(id) = self.current_id() else { return };
        if !self.is_query_tab() {
            self.say("Abre una consulta con n para escribir SQL");
            return;
        }
        let Some(v) = self.tab_view() else { return };
        let Some(ed) = v.editor.as_ref() else { return };
        let text = ed.text();
        let Some(span) = sql::statement_at(&text, e, ed.offset()) else {
            self.say("No hay nada que ejecutar aquí");
            return;
        };
        let stmt = text[span.start..span.end].to_string();
        v.flash = Some((span.start, span.end, Instant::now()));
        v.popup = None;
        let base = span.start;
        if explain {
            let prefix = e.explain();
            self.run_in(id, format!("{prefix}{stmt}"), base.saturating_sub(prefix.len()));
            return;
        }
        match sql::danger(&stmt, e) {
            None => self.run_in(id, stmt, base),
            Some(d) => self.confirm_danger(d, Box::new(move |a: &mut App| a.run_in(id, stmt, base))),
        }
    }

    fn run_in(&mut self, tab: u64, stmt: String, base: usize) {
        if let Some(o) = self.ws_mut() {
            o.ws.run(tab, stmt, base);
        }
    }

    /// Asks before what destroys: a modal for what can't be undone, the name typed for a whole database.
    fn confirm_danger(&mut self, d: Danger, then: Action) {
        let (title, body, yes) = match &d {
            Danger::Everything { verb, table } => {
                let (what, yes) = if verb == "DELETE" { ("borra todas las filas", "Borrar todas") } else { ("cambia todas las filas", "Cambiar todas") };
                ("¿Sin WHERE?".to_string(), format!("Esta sentencia {what} de «{table}»: no tiene WHERE. No se puede deshacer."), yes.to_string())
            }
            Danger::Drop { what, name } => {
                let yes = if what == "TRUNCATE" { "Vaciar" } else { "Borrar" };
                (format!("¿{what} {name}?"), format!("{what} borra «{name}» con todo lo que tiene. No se puede deshacer."), yes.to_string())
            }
            Danger::Whole { what, name } => {
                self.prompt = Some(Prompt {
                    title: format!("DROP {what} {name}"),
                    label: "Escribe el nombre para borrarla".into(),
                    hint: format!("Se borra «{name}» entera, con todas sus tablas. Solo «{name}» la borra; esc no hace nada."),
                    input: Input::default(),
                    err: None,
                    kind: PromptKind::Phrase { phrase: name.clone(), action: Some(then) },
                });
                return;
            }
        };
        let mut b = vec![body];
        if self.ws().is_some_and(|o| o.ws.tx_open) {
            b.extend([String::new(), "Hay una transacción abierta: se puede deshacer con ROLLBACK.".to_string()]);
        }
        self.modal = Some(Modal::danger(title, b, yes, then));
    }

    /// F6: every statement of the tab, one after another, stopping at the first that fails.
    pub fn run_all(&mut self) {
        let e = self.engine();
        let Some(id) = self.current_id() else { return };
        let Some(text) = self.editor().map(|ed| ed.text()) else { return };
        let stmts: Vec<String> = sql::statements(&text, e).iter().map(|s| text[s.start..s.end].to_string()).collect();
        if stmts.is_empty() {
            self.say("No hay nada que ejecutar");
            return;
        }
        let dangers: Vec<Danger> = stmts.iter().filter_map(|s| sql::danger(s, e)).collect();
        let go: Action = Box::new(move |a: &mut App| {
            if let Some(o) = a.ws_mut() {
                o.ws.run_script(id, stmts);
            }
        });
        match dangers.len() {
            0 => go(self),
            1 => self.confirm_danger(dangers.into_iter().next().unwrap(), go),
            n => {
                self.modal = Some(Modal::danger(
                    "¿Ejecutar todo?",
                    vec![format!("El script tiene {n} sentencias que borran o cambian todo (DROP, TRUNCATE, o sin WHERE). No se puede deshacer.")],
                    "Ejecutar todo",
                    go,
                ));
            }
        }
    }

    pub fn cancel(&mut self) -> bool {
        let Some(o) = self.ws_mut() else { return false };
        let running = o.ws.cancel();
        if running {
            self.say("Cancelando…");
        }
        running
    }

    // ---- editing cells ----------------------------------------------------- //

    /// e: edits the cursor's cell, saying why when it can't be.
    pub fn edit_cell(&mut self) {
        let ro = self.read_only();
        let Some(id) = self.current_id() else { return };
        if !self.is_table_tab() {
            self.say("Las celdas se editan en la pestaña de una tabla (Datos)");
            return;
        }
        let Some(o) = self.ws_mut() else { return };
        if o.view(id).view != View::Data {
            return;
        }
        let Some((row, col, column, value)) = o.cell() else { return };
        if let Some(why) = o.ws.edit_refusal(id, &column) {
            self.say_long(why);
            return;
        }
        let t = o.ws.table(id).unwrap();
        let ty = t.meta.as_ref().and_then(|m| m.column(&column)).map(|c| c.data_type.clone()).unwrap_or_default();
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
        if let Some(o) = self.ws_mut() {
            o.ws.stage(tab, row, col, v);
        }
    }

    /// w: shows the UPDATEs and saves them in one transaction (or, without permission, copies them).
    pub fn save_edits(&mut self) {
        let ro = self.read_only();
        let Some(id) = self.current_id() else { return };
        let Some(o) = self.ws() else { return };
        let Some(t) = o.ws.table(id) else { return };
        let n = t.changes.len();
        let writable = t.writable;
        if n == 0 {
            self.say("No hay cambios sin guardar");
            return;
        }
        let stmts = o.ws.pending_sql(id);
        let joined = stmts.join("\n");
        let (body, buttons) = if ro || !writable {
            let body = if ro {
                "Esta conexión es de solo lectura. Copia el SQL para ejecutarlo donde sí puedas:"
            } else {
                "Tu usuario no tiene permiso para cambiar esta tabla. Copia el SQL para ejecutarlo con uno que sí:"
            };
            let copy: Action = Box::new(move |a: &mut App| match copy_text(&joined) {
                Ok(()) => a.say("SQL copiado: ejecútalo donde tengas permiso"),
                Err(e) => a.fail(e),
            });
            (
                body,
                vec![
                    Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                    Button { label: "Copiar SQL".into(), tone: Tone::Accent, action: Some(copy) },
                ],
            )
        } else {
            let save: Action = Box::new(move |a: &mut App| {
                if let Some(o) = a.ws_mut() {
                    o.ws.save_changes(id);
                }
            });
            (
                "Se guardan juntos, en una transacción: si uno falla, no se guarda ninguno.",
                vec![
                    Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                    Button { label: "Guardar cambios".into(), tone: Tone::Accent, action: Some(save) },
                ],
            )
        };
        let title = format!("¿Guardar {}?", if n == 1 { "1 cambio".to_string() } else { format!("{n} cambios") });
        self.modal = Some(Modal { title, body: vec![body.into()], code: stmts, buttons, sel: 1, danger: false });
    }

    pub fn undo_edit(&mut self) {
        let Some(id) = self.current_id() else { return };
        let Some(o) = self.ws_mut() else { return };
        let Some((r, c, _, _)) = o.cell() else { return };
        match o.ws.unstage(id, r, c) {
            Some((r, c)) => {
                if let Some((g, _, _)) = o.grid() {
                    g.row = r;
                    g.col = c;
                }
                self.say("Cambio deshecho");
            }
            None => self.say("No hay cambios que deshacer"),
        }
    }

    // ---- exporting --------------------------------------------------------- //

    /// To the clipboard right away, or to a file in the background (a dump).
    pub fn export(&mut self, format: Format, to_file: bool) {
        if to_file {
            return self.ask_dump_file(format, None);
        }
        self.export_to(format, None);
    }

    pub fn export_to(&mut self, format: Format, file: Option<String>) {
        let Some(o) = self.ws_mut() else { return };
        let Some(id) = o.active_id() else { return };
        o.ws.export(id, format, file);
    }

    // ---- drafts, quitting, restarting --------------------------------------- //

    /// Keeps what's written in each query tab, at most every second (and always when leaving).
    pub fn save_drafts(&mut self, now: bool) {
        if !now && self.drafts_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.drafts_at = Instant::now();
        for o in &mut self.open {
            o.save_drafts();
        }
    }

    /// q: asks first when something would be lost in any open connection.
    pub fn try_quit(&mut self, then: fn(&mut App)) {
        if self.guard_dumps(Box::new(move |a: &mut App| a.try_quit(then))) {
            return;
        }
        let tx: Vec<String> = self.open.iter().filter(|o| o.ws.tx_open).map(|o| o.ws.profile().name.clone()).collect();
        let unsaved: usize = self.open.iter().map(Open::unsaved).sum();
        if !tx.is_empty() {
            let body = format!("En {} lo que hiciste desde BEGIN aún no queda en la base. Al salir, la base lo deshace.", tx.join(", "));
            self.modal = Some(Modal::danger("Hay una transacción abierta", vec![body], "Deshacer y salir", Box::new(move |a: &mut App| then(a))));
            return;
        }
        if unsaved > 0 {
            self.modal = Some(Modal::danger(
                "Hay cambios sin guardar",
                vec![format!("{} sin guardar se pierden.", cells(unsaved))],
                "Salir sin guardar",
                Box::new(move |a: &mut App| then(a)),
            ));
            return;
        }
        then(self);
    }

    fn resume_conn(o: &Open) -> ResumeConn {
        ResumeConn {
            conn: o.ws.profile().id.clone(),
            database: o.ws.profile().database.clone(),
            tabs: o
                .ws
                .tabs
                .iter()
                .map(|t| match &t.kind {
                    TabKind::Table(tt) => {
                        let view = o.views.get(&t.id).map(|v| v.view.index()).unwrap_or(0) as u8;
                        ResumeTab { schema: tt.table.schema.clone(), table: tt.table.name.clone(), view, draft: 0 }
                    }
                    TabKind::Query(q) => ResumeTab { schema: String::new(), table: String::new(), view: 0, draft: q.n },
                    // a diagram has a schema and no table
                    TabKind::Diagram(d) => ResumeTab { schema: d.schema.clone(), table: String::new(), view: 0, draft: 0 },
                })
                .collect(),
            active: o.active,
            expanded: o.ws.catalog.schemas.iter().filter(|s| s.expanded).map(|s| s.name.clone()).collect(),
            focus: match o.focus {
                Focus::Tree => 0,
                Focus::Content => 1,
                Focus::Editor => 2,
                Focus::Result => 3,
            },
        }
    }

    pub fn resume_state(&self) -> Resume {
        let open = self.open.iter().map(Self::resume_conn).collect();
        Resume { open, current: self.ws().map(|o| o.ws.profile().id.clone()).unwrap_or_default() }
    }

    pub fn restart(&mut self) {
        if self.guard_dumps(Box::new(|a: &mut App| a.restart())) {
            return;
        }
        self.save_drafts(true);
        self.restart = serde_json::to_vec(&self.resume_state()).ok();
        self.quit = true;
    }

    /// Every tick: drafts, notes that ran out, the running clock.
    pub fn tick(&mut self) {
        self.save_drafts(false);
        if self.note.as_ref().is_some_and(|n| Instant::now() > n.until) {
            self.note = None;
            self.dirty = true;
        }
        if !self.pending.is_empty() || self.open.iter().any(|o| o.ws.running()) || !self.dumps.running().is_empty() {
            self.dirty = true;
        }
        for o in &mut self.open {
            for v in o.views.values_mut() {
                if v.flash.is_some_and(|f| f.2.elapsed() > Duration::from_millis(500)) {
                    v.flash = None;
                    self.dirty = true;
                }
            }
        }
    }

    /// The window came back: the connections file may have been edited by hand.
    pub fn focused(&mut self) {
        if self.screen == Screen::Conns && self.form.is_none() {
            self.refresh_profiles();
        }
    }

    // ---- suggestions ------------------------------------------------------- //

    /// What fits where the cursor is typing (application/completion.rs); the schemas whose columns are missing
    /// are asked for, ready on the next key.
    pub fn suggest(&mut self, explicit: bool) {
        let e = self.engine();
        let Some(o) = self.ws_mut() else { return };
        let Some(id) = o.active_id() else { return };
        let (text, at) = match o.views.get(&id).and_then(|v| v.editor.as_ref()) {
            Some(ed) => (ed.text(), ed.offset()),
            None => return,
        };
        let s = completion::suggest(&o.ws.catalog, e, &text, at, explicit);
        let v = o.view(id);
        v.popup = s.as_ref().filter(|s| !s.items.is_empty()).map(|s| Popup { items: s.items.clone(), sel: 0, start: s.start });
        for schema in s.map(|s| s.missing).unwrap_or_default() {
            o.ws.request_columns(&schema);
        }
    }

    /// Tab: puts the chosen suggestion in place of what's typed, quoted when the name needs it.
    pub fn accept_suggestion(&mut self) -> bool {
        let e = self.engine();
        let Some(v) = self.tab_view() else { return false };
        let Some(p) = v.popup.take() else { return false };
        let Some(s) = p.items.get(p.sel) else { return false };
        let word = completion::insertion(e, s);
        let Some(ed) = v.editor.as_mut() else { return false };
        let at = ed.offset();
        ed.replace(p.start, at, &word);
        true
    }
}

/// After ctrl+r: the same tabs, in the same order, the same one chosen.
fn restore(o: &mut Open, r: &ResumeConn) {
    let drafts: HashMap<u32, u64> = o.ws.tabs.iter().filter_map(|t| if let TabKind::Query(q) = &t.kind { Some((q.n, t.id)) } else { None }).collect();
    let mut order = Vec::new();
    for rt in &r.tabs {
        if rt.table.is_empty() && !rt.schema.is_empty() {
            order.push(o.ws.open_diagram(&rt.schema));
        } else if rt.table.is_empty() {
            if let Some(id) = drafts.get(&rt.draft) {
                order.push(*id);
            }
        } else {
            let id = o.ws.open_table(&TableRef::new(&rt.schema, &rt.table), None);
            o.view(id).view = View::ALL.get(rt.view as usize).copied().unwrap_or_default();
            order.push(id);
        }
    }
    o.ws.reorder(&order);
    o.active = r.active.min(o.ws.tabs.len().saturating_sub(1));
    o.focus = match r.focus {
        1 if !o.ws.tabs.is_empty() => Focus::Content,
        2 if !o.ws.tabs.is_empty() => Focus::Editor,
        3 if !o.ws.tabs.is_empty() => Focus::Result,
        _ => Focus::Tree,
    };
}

pub fn tilde(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if p.starts_with(&h) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

pub fn untilde(p: &str) -> String {
    tblr_infrastructure::ssh::expand_home(p.trim())
}

pub fn format_label(f: Format) -> &'static str {
    f.label()
}

/// Thousands with a dot, as in Spanish: 12.345.
pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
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

pub fn rows_word(n: usize) -> String {
    if n == 1 { "1 fila".into() } else { format!("{} filas", thousands(n as i64)) }
}

fn cells(n: usize) -> String {
    if n == 1 { "1 celda editada".into() } else { format!("{n} celdas editadas") }
}
