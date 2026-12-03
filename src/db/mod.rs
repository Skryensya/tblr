//! Talking to the databases. A session has two connections: one for what you run (the editor, saving edits) and one
//! for looking around (the tree, a table's rows and structure), so a long query never freezes the tree. Each
//! connection lives in its own task and takes jobs in order; the answers come back to the screen as events.
//!
//! Both go through the same SSH tunnel when the connection has one. If a connection drops, it reconnects once on
//! its own: what only reads is asked again; what you ran is not (it may have been applied), and the screen says so.

pub mod demo;
pub mod my;
pub mod pg;

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::config::{Engine, Profile, log_error};
use crate::ssh::{self, HostKey, SshError, Tunnel};

pub type Row = Vec<Option<String>>;

/// What a statement brought back.
#[derive(Clone, Debug, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    /// Rows changed (or selected, as the server counts them).
    pub affected: Option<u64>,
    /// It had more rows than were kept: the query was stopped there.
    pub truncated: bool,
    pub elapsed: Duration,
}

impl ResultSet {
    pub fn has_rows(&self) -> bool {
        !self.columns.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableItem {
    pub name: String,
    pub view: bool,
    pub writable: bool,
    pub estimate: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub pk: bool,
    pub fk: Option<String>,
    pub comment: Option<String>,
    /// The database fills it (a generated column): it can't be edited.
    pub generated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: String,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FkInfo {
    pub name: String,
    pub columns: String,
    pub target: String,
    pub on_delete: String,
}

#[derive(Clone, Debug, Default)]
pub struct TableMeta {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub fks: Vec<FkInfo>,
    pub ddl: String,
}

impl TableMeta {
    pub fn primary_key(&self) -> Vec<String> {
        self.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct ServerInfo {
    pub version: String,
    pub user: String,
    pub database: String,
    /// The user may change data somewhere.
    pub can_write: bool,
    /// The server itself only reads (a replica, read_only on).
    pub server_read_only: bool,
}

#[derive(Clone, Debug)]
pub enum Req {
    Query { sql: String, cap: usize },
    Script { stmts: Vec<String>, cap: usize },
    /// Statements in one transaction: all or nothing (saving edited cells).
    Exec { stmts: Vec<String> },
    Schemas { system: bool },
    Tables { schema: String },
    Table { schema: String, table: String },
    Columns { schema: String },
    Databases,
    Count { sql: String },
    Use { schema: String },
}

impl Req {
    /// Asking again after reconnecting can't change anything.
    fn reads_only(&self) -> bool {
        !matches!(self, Req::Query { .. } | Req::Script { .. } | Req::Exec { .. })
    }
}

#[derive(Clone, Debug)]
pub enum Out {
    Rows(ResultSet),
    Script(ScriptOut),
    Done,
    Schemas(Vec<String>),
    Tables(Vec<TableItem>),
    Table(TableMeta),
    Columns(Vec<(String, Vec<String>)>),
    Databases(Vec<String>),
    Count(i64),
}

#[derive(Clone, Debug, Default)]
pub struct ScriptOut {
    pub steps: Vec<Step>,
    pub last: Option<ResultSet>,
    pub failed: Option<(usize, DbErr)>,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub sql: String,
    pub rows: Option<usize>,
    pub affected: Option<u64>,
    pub ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrKind {
    Connection,
    Permission,
    ReadOnly,
    Canceled,
    Other,
}

/// A failure in words: msg says what happened and what to do; raw is what the server said, for the log.
#[derive(Clone, Debug)]
pub struct DbErr {
    pub msg: String,
    pub raw: String,
    pub kind: ErrKind,
    /// Where in the statement, in characters from its start, when the server says.
    pub position: Option<usize>,
}

impl DbErr {
    pub fn new(kind: ErrKind, msg: impl Into<String>, raw: impl Into<String>) -> DbErr {
        DbErr { msg: msg.into(), raw: raw.into(), kind, position: None }
    }
}

/// How to reach the database, for the sentences that explain a failure.
#[derive(Clone, Debug)]
pub struct Ctx {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub ssh: Option<String>,
    pub read_only: bool,
}

/// Connection-level failures in words (both drivers say them alike).
pub fn explain_io(text: &str, c: &Ctx) -> Option<String> {
    let t = text.to_lowercase();
    let at = format!("{}:{}", c.host, c.port);
    if t.contains("connection refused") {
        return Some(match &c.ssh {
            Some(s) => format!("Desde {s} nada escucha en {at}: ¿está corriendo la base? ¿es el host visto desde el servidor SSH?"),
            None => format!("Nada escucha en {at}: ¿está corriendo la base? ¿es el puerto correcto?"),
        });
    }
    if t.contains("failed to lookup") || t.contains("nodename nor servname") || t.contains("name or service not known") || t.contains("no such host") {
        return Some(format!("No encuentro el servidor «{}»: revisa el nombre", c.host));
    }
    if t.contains("timed out") || t.contains("timeout") || t.contains("deadline") {
        return Some(match &c.ssh {
            Some(_) => format!("{at} no contesta a través del túnel"),
            None => format!("{} no contesta: puede ser un firewall, o que la base solo se alcance por SSH", c.host),
        });
    }
    if t.contains("connection reset") || t.contains("unexpected eof") || t.contains("broken pipe") || t.contains("closed") || t.contains("error communicating") {
        return Some("Se cortó la conexión con la base".into());
    }
    None
}

// ---- the clients -------------------------------------------------------- //

pub enum Client {
    Pg(pg::Pg),
    My(my::My),
    Demo(demo::Demo),
}

/// Stops the query running on the work connection, from outside it.
pub enum Canceller {
    Pg(tokio_postgres::CancelToken, postgres_native_tls::MakeTlsConnector),
    My(mysql_async::Opts, u32),
    Sqlite(rusqlite::InterruptHandle),
}

impl Canceller {
    pub fn cancel(&self, rt: &Handle) {
        match self {
            Canceller::Pg(tok, tls) => {
                let (tok, tls) = (tok.clone(), tls.clone());
                rt.spawn(async move {
                    if let Err(e) = tok.cancel_query(tls).await {
                        log_error("cancelar", &e.to_string());
                    }
                });
            }
            Canceller::My(opts, id) => {
                let (opts, id) = (opts.clone(), *id);
                rt.spawn(async move { my::kill_query(opts, id).await });
            }
            Canceller::Sqlite(h) => h.interrupt(),
        }
    }
}

impl Client {
    pub async fn query(&mut self, sql: &str, cap: usize) -> Result<ResultSet, DbErr> {
        match self {
            Client::Pg(c) => c.query(sql, cap).await,
            Client::My(c) => c.query(sql, cap).await,
            Client::Demo(c) => c.query(sql, cap),
        }
    }

    fn closed(&self) -> bool {
        match self {
            Client::Pg(c) => c.closed(),
            Client::My(_) | Client::Demo(_) => false,
        }
    }

    pub async fn info(&mut self) -> Result<ServerInfo, DbErr> {
        match self {
            Client::Pg(c) => c.info().await,
            Client::My(c) => c.info().await,
            Client::Demo(c) => c.info(),
        }
    }

    pub async fn run(&mut self, req: &Req) -> Result<Out, DbErr> {
        match req {
            Req::Query { sql, cap } => Ok(Out::Rows(self.query(sql, *cap).await?)),
            Req::Script { stmts, cap } => {
                let mut out = ScriptOut::default();
                for (i, s) in stmts.iter().enumerate() {
                    match self.query(s, *cap).await {
                        Ok(rs) => {
                            out.steps.push(Step {
                                sql: s.clone(),
                                rows: rs.has_rows().then_some(rs.rows.len()),
                                affected: rs.affected,
                                ms: rs.elapsed.as_millis() as u64,
                            });
                            if rs.has_rows() {
                                out.last = Some(rs);
                            }
                        }
                        Err(e) => {
                            out.failed = Some((i, e));
                            break;
                        }
                    }
                }
                Ok(Out::Script(out))
            }
            Req::Exec { stmts } => {
                self.query("BEGIN", 1).await?;
                for s in stmts {
                    if let Err(e) = self.query(s, 1).await {
                        let _ = self.query("ROLLBACK", 1).await;
                        return Err(e);
                    }
                }
                self.query("COMMIT", 1).await?;
                Ok(Out::Done)
            }
            Req::Count { sql } => {
                let rs = self.query(sql, 1).await?;
                let n = rs.rows.first().and_then(|r| r.first()).and_then(|v| v.as_deref()).and_then(|v| v.parse().ok());
                Ok(Out::Count(n.unwrap_or(0)))
            }
            Req::Columns { schema } => {
                let rows = match self {
                    Client::Demo(c) => return Ok(Out::Columns(c.columns())),
                    _ => {
                        let e = self.engine();
                        let sql = format!(
                            "select table_name, column_name from information_schema.columns where table_schema = {} order by table_name, ordinal_position",
                            lit(e, schema)
                        );
                        self.query(&sql, 200_000).await?.rows
                    }
                };
                let mut out: Vec<(String, Vec<String>)> = Vec::new();
                for r in rows {
                    let (Some(t), Some(c)) = (r.first().cloned().flatten(), r.get(1).cloned().flatten()) else { continue };
                    match out.last_mut() {
                        Some((last, cols)) if *last == t => cols.push(c),
                        _ => out.push((t, vec![c])),
                    }
                }
                Ok(Out::Columns(out))
            }
            Req::Schemas { system } => Ok(Out::Schemas(match self {
                Client::Pg(c) => c.schemas(*system).await?,
                Client::My(c) => c.schemas(*system).await?,
                Client::Demo(_) => vec!["main".into()],
            })),
            Req::Tables { schema } => Ok(Out::Tables(match self {
                Client::Pg(c) => c.tables(schema).await?,
                Client::My(c) => c.tables(schema).await?,
                Client::Demo(c) => c.tables()?,
            })),
            Req::Table { schema, table } => Ok(Out::Table(match self {
                Client::Pg(c) => c.table(schema, table).await?,
                Client::My(c) => c.table(schema, table).await?,
                Client::Demo(c) => c.table(table)?,
            })),
            Req::Databases => Ok(Out::Databases(match self {
                Client::Pg(c) => c.databases().await?,
                Client::My(c) => c.schemas(false).await?,
                Client::Demo(_) => vec!["tienda".into()],
            })),
            Req::Use { schema } => {
                match self {
                    Client::Pg(c) => c.query(&format!("SET search_path TO {}, public", qi(Engine::Postgres, schema)), 1).await?,
                    Client::My(c) => c.query(&format!("USE {}", qi(Engine::Mysql, schema)), 1).await?,
                    Client::Demo(_) => ResultSet::default(),
                };
                Ok(Out::Done)
            }
        }
    }

    fn engine(&self) -> Engine {
        match self {
            Client::Pg(_) => Engine::Postgres,
            Client::My(_) => Engine::Mysql,
            Client::Demo(_) => Engine::Demo,
        }
    }
}

/// A name as SQL: "name" (PostgreSQL, SQLite) or `name` (MySQL).
pub fn qi(e: Engine, name: &str) -> String {
    match e {
        Engine::Mysql => format!("`{}`", name.replace('`', "``")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A text value as SQL. MySQL also takes backslashes as escapes.
pub fn lit(e: Engine, s: &str) -> String {
    match e {
        Engine::Mysql => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
        _ => format!("'{}'", s.replace('\'', "''")),
    }
}

/// schema.table as SQL (SQLite has only main, which goes unsaid).
pub fn qtable(e: Engine, schema: &str, table: &str) -> String {
    if e == Engine::Demo || schema.is_empty() {
        return qi(e, table);
    }
    format!("{}.{}", qi(e, schema), qi(e, table))
}

/// Text from the database, safe to draw: no control characters (line breaks and tabs stay, the grid flattens them).
pub fn clean(s: &str) -> String {
    if !s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return s.to_string();
    }
    s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect()
}

// ---- sessions ----------------------------------------------------------- //

/// Where the drivers connect: the database itself, or the tunnel's local end. Shared by both connections; the
/// tunnel opens again if it closed (say, after the Mac slept).
pub struct Endpoint {
    pub profile: Profile,
    password: Option<String>,
    ssh_password: bool,
    tunnel: tokio::sync::Mutex<Option<Tunnel>>,
}

impl Endpoint {
    async fn target(&self) -> Result<(String, u16), SshError> {
        let Some(s) = self.profile.ssh.clone() else {
            return Ok((self.profile.host.clone(), self.profile.port));
        };
        let mut t = self.tunnel.lock().await;
        if let Some(tun) = t.as_mut() {
            if tun.alive() {
                return Ok(("127.0.0.1".into(), tun.port));
            }
        }
        *t = None;
        let (host, port, id, pw) = (self.profile.host.clone(), self.profile.port, self.profile.id.clone(), self.ssh_password);
        let tun = tokio::task::spawn_blocking(move || ssh::open(&s, &host, port, &id, pw))
            .await
            .map_err(|e| SshError::Failed(e.to_string()))??;
        let port = tun.port;
        *t = Some(tun);
        Ok(("127.0.0.1".into(), port))
    }

    fn ctx(&self) -> Ctx {
        Ctx {
            host: self.profile.host.clone(),
            port: self.profile.port,
            user: self.profile.user.clone(),
            database: self.profile.database.clone(),
            ssh: self.profile.ssh.as_ref().map(|s| s.host.clone()),
            read_only: self.profile.read_only,
        }
    }

    async fn connect(&self) -> Result<(Client, Option<Canceller>), ConnectError> {
        let (host, port) = self.target().await.map_err(ConnectError::Ssh)?;
        let ctx = self.ctx();
        let res = match self.profile.engine {
            Engine::Postgres => pg::Pg::connect(&self.profile, self.password.as_deref(), &host, port, ctx).await.map(|(c, k)| (Client::Pg(c), Some(k))),
            Engine::Mysql => my::My::connect(&self.profile, self.password.as_deref(), &host, port, ctx).await.map(|(c, k)| (Client::My(c), Some(k))),
            Engine::Demo => demo::Demo::connect().map(|(c, k)| (Client::Demo(c), Some(k))),
        };
        match res {
            Ok(c) => Ok(c),
            Err(mut e) => {
                // through a tunnel, a refused connection shows up as a closed one: ssh says what happened
                if e.kind == ErrKind::Connection && self.profile.ssh.is_some() {
                    tokio::time::sleep(Duration::from_millis(200)).await; // ssh's last words
                    let t = self.tunnel.lock().await;
                    if let Some(line) = t.as_ref().and_then(|t| t.channel_failure()) {
                        let server = t.as_ref().map(|t| t.server().to_string()).unwrap_or_default();
                        e.msg = format!(
                            "El túnel SSH funciona, pero desde {server} no se llega a {}:{} ({line}). ¿Es el host de la base visto desde el servidor SSH?",
                            self.profile.host, self.profile.port
                        );
                    }
                }
                Err(ConnectError::Db(e))
            }
        }
    }
}

pub enum ConnectError {
    Ssh(SshError),
    Db(DbErr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Work,
    Meta,
}

struct Job {
    id: u64,
    req: Req,
}

pub enum DbEvent {
    Stage { token: u64, text: String },
    Connected { token: u64, session: Session },
    Failed { token: u64, msg: String, hostkey: Option<HostKey> },
    Reply { sess: u64, id: u64, res: Result<Out, DbErr> },
}

pub struct Session {
    pub id: u64,
    pub profile: Profile,
    pub info: ServerInfo,
    work: UnboundedSender<Job>,
    meta: UnboundedSender<Job>,
    cancel: Arc<Mutex<Option<Canceller>>>,
    rt: Handle,
    next: u64,
    _endpoint: Arc<Endpoint>,
}

impl Session {
    pub fn engine(&self) -> Engine {
        self.profile.engine
    }

    /// Sends a job; its answer comes back as a Reply with this id.
    pub fn send(&mut self, lane: Lane, req: Req) -> u64 {
        self.next += 1;
        let job = Job { id: self.next, req };
        let _ = match lane {
            Lane::Work => self.work.send(job),
            Lane::Meta => self.meta.send(job),
        };
        self.next
    }

    /// Stops what's running on the work connection.
    pub fn cancel(&self) {
        if let Ok(c) = self.cancel.lock() {
            if let Some(c) = c.as_ref() {
                c.cancel(&self.rt);
            }
        }
    }
}

static SESSION_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Connects in the background; the answer comes as Connected or Failed with this token, after Stage notes.
pub fn connect(rt: &Handle, profile: Profile, password: Option<String>, ssh_password: bool, token: u64, tx: Sender<DbEvent>) {
    let handle = rt.clone();
    rt.spawn(async move {
        let stage = |text: String| {
            let _ = tx.send(DbEvent::Stage { token, text });
        };
        if let Some(s) = &profile.ssh {
            stage(format!("abriendo el túnel SSH a {}…", s.host));
        }
        let ep = Arc::new(Endpoint { profile: profile.clone(), password, ssh_password, tunnel: tokio::sync::Mutex::new(None) });
        if ep.profile.ssh.is_some() {
            if let Err(e) = ep.target().await {
                let _ = tx.send(fail(token, ConnectError::Ssh(e)));
                return;
            }
        }
        stage(format!("conectando a {}…", profile.engine.label()));
        let (work, meta) = tokio::join!(ep.connect(), ep.connect());
        let (mut work, mut meta) = match (work, meta) {
            (Ok(w), Ok(m)) => (w, m),
            (Err(e), _) | (_, Err(e)) => {
                let _ = tx.send(fail(token, e));
                return;
            }
        };
        let info = match meta.0.info().await {
            Ok(i) => i,
            Err(e) => {
                let _ = tx.send(fail(token, ConnectError::Db(e)));
                return;
            }
        };
        let id = SESSION_IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(Mutex::new(work.1.take()));
        let (wtx, wrx) = unbounded_channel();
        let (mtx, mrx) = unbounded_channel();
        meta.1 = None;
        tokio::spawn(lane(work.0, ep.clone(), wrx, tx.clone(), id, Some(cancel.clone())));
        tokio::spawn(lane(meta.0, ep.clone(), mrx, tx.clone(), id, None));
        let session = Session { id, profile, info, work: wtx, meta: mtx, cancel, rt: handle, next: 0, _endpoint: ep };
        let _ = tx.send(DbEvent::Connected { token, session });
    });
}

fn fail(token: u64, e: ConnectError) -> DbEvent {
    match e {
        ConnectError::Ssh(SshError::Unknown(k)) => {
            DbEvent::Failed { token, msg: format!("{} es nuevo para este equipo", k.host), hostkey: Some(k) }
        }
        ConnectError::Ssh(SshError::Failed(m)) => {
            log_error("ssh", &m);
            DbEvent::Failed { token, msg: m, hostkey: None }
        }
        ConnectError::Db(e) => {
            log_error("conectar", &format!("{} ({})", e.msg, e.raw));
            DbEvent::Failed { token, msg: e.msg, hostkey: None }
        }
    }
}

async fn lane(
    mut client: Client,
    ep: Arc<Endpoint>,
    mut rx: UnboundedReceiver<Job>,
    tx: Sender<DbEvent>,
    sess: u64,
    cancel: Option<Arc<Mutex<Option<Canceller>>>>,
) {
    while let Some(job) = rx.recv().await {
        let mut res = client.run(&job.req).await;
        let lost = matches!(&res, Err(e) if e.kind == ErrKind::Connection) || client.closed();
        if lost {
            match ep.connect().await {
                Ok((c, k)) => {
                    client = c;
                    if let Some(slot) = &cancel {
                        if let Ok(mut s) = slot.lock() {
                            *s = k;
                        }
                    }
                    if job.req.reads_only() {
                        res = client.run(&job.req).await;
                    } else if res.is_err() {
                        res = Err(DbErr::new(
                            ErrKind::Connection,
                            "Se cortó la conexión antes de terminar; ya reconecté. Ejecútala otra vez si hace falta (revisa si alcanzó a aplicarse)",
                            res.err().map(|e| e.raw).unwrap_or_default(),
                        ));
                    }
                }
                Err(ConnectError::Ssh(e)) => res = Err(DbErr::new(ErrKind::Connection, e.message(), "")),
                Err(ConnectError::Db(e)) => res = Err(e),
            }
        }
        if let Err(e) = &res {
            if e.kind != ErrKind::Canceled {
                log_error("consulta", &format!("{} ({})", e.msg, e.raw));
            }
        }
        if tx.send(DbEvent::Reply { sess, id: job.id, res }).is_err() {
            break;
        }
    }
}

/// The first word of a statement, upper case, past comments and parentheses: SELECT, UPDATE, WITH…
pub fn verb(sql: &str) -> String {
    let mut s = sql.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map(|x| x.1).unwrap_or("").trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map(|x| x.1).unwrap_or("").trim_start();
        } else if let Some(r) = s.strip_prefix('(') {
            s = r.trim_start();
        } else {
            break;
        }
    }
    s.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_uppercase()
}

/// Against real servers: TBLR_LIVE=1 cargo test live -- --nocapture, with PostgreSQL on 55432 and MySQL on 53306
/// (password "secreto", database "tienda"), as the docker containers in the README.
#[cfg(test)]
mod live {
    use super::*;
    use std::time::Duration;

    fn profile(engine: Engine) -> Profile {
        let (port, user) = match engine {
            Engine::Postgres => (55432, "postgres"),
            _ => (53306, "root"),
        };
        Profile { id: format!("live-{engine:?}"), name: "live".into(), engine, host: "127.0.0.1".into(), port, user: user.into(), database: "tienda".into(), ..Default::default() }
    }

    fn connect_now(p: Profile, pw: Option<&str>) -> (tokio::runtime::Runtime, std::sync::mpsc::Receiver<DbEvent>, Result<Session, String>) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        connect(rt.handle(), p, pw.map(String::from), false, 1, tx);
        loop {
            match rx.recv_timeout(Duration::from_secs(30)).expect("an answer") {
                DbEvent::Connected { session, .. } => return (rt, rx, Ok(session)),
                DbEvent::Failed { msg, .. } => return (rt, rx, Err(msg)),
                _ => {}
            }
        }
    }

    fn ask(s: &mut Session, rx: &std::sync::mpsc::Receiver<DbEvent>, lane: Lane, req: Req) -> Result<Out, DbErr> {
        let id = s.send(lane, req);
        loop {
            if let DbEvent::Reply { id: got, res, .. } = rx.recv_timeout(Duration::from_secs(30)).expect("a reply") {
                if got == id {
                    return res;
                }
            }
        }
    }

    fn rows(o: Result<Out, DbErr>) -> ResultSet {
        match o {
            Ok(Out::Rows(r)) => r,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn live_both_engines() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::config::test_home();
        for engine in [Engine::Postgres, Engine::Mysql] {
            let (_rt, _, bad) = connect_now(profile(engine), Some("mala"));
            let msg = bad.err().expect("a wrong password fails");
            assert!(msg.contains("rechazó la contraseña"), "{engine:?}: {msg}");

            let (_rt, rx, s) = connect_now(profile(engine), Some("secreto"));
            let mut s = s.unwrap();
            assert!(s.info.can_write, "{:?}", s.info);
            println!("{engine:?}: {:?}", s.info);
            let schema = if engine == Engine::Postgres { "public" } else { "tienda" };
            let _ = ask(&mut s, &rx, Lane::Work, Req::Query { sql: "drop table if exists gente".into(), cap: 10 });
            let pk = if engine == Engine::Postgres { "serial primary key" } else { "int auto_increment primary key" };
            rows(ask(&mut s, &rx, Lane::Work, Req::Query { sql: format!("create table gente (id {pk}, nombre text not null, nota text)"), cap: 10 }));
            let ins = rows(ask(&mut s, &rx, Lane::Work, Req::Query { sql: "insert into gente (nombre, nota) values ('Ana', null), ('Beto', ''), ('Caro', 'línea 1\nlínea 2')".into(), cap: 10 }));
            assert_eq!(ins.affected, Some(3));
            let sel = rows(ask(&mut s, &rx, Lane::Meta, Req::Query { sql: "select id, nombre, nota from gente order by id".into(), cap: 2 }));
            assert_eq!(sel.columns, ["id", "nombre", "nota"]);
            assert_eq!(sel.rows.len(), 2);
            assert!(sel.truncated);
            assert_eq!(sel.rows[0][2], None);
            assert_eq!(sel.rows[1][2].as_deref(), Some(""));
            let all = rows(ask(&mut s, &rx, Lane::Meta, Req::Query { sql: "select nota from gente order by id".into(), cap: 100 }));
            assert_eq!(all.rows[2][0].as_deref(), Some("línea 1\nlínea 2"), "the connection still works after stopping early");

            let Ok(Out::Tables(ts)) = ask(&mut s, &rx, Lane::Meta, Req::Tables { schema: schema.into() }) else { panic!() };
            assert!(ts.iter().any(|t| t.name == "gente" && t.writable && !t.view), "{ts:?}");
            let Ok(Out::Table(meta)) = ask(&mut s, &rx, Lane::Meta, Req::Table { schema: schema.into(), table: "gente".into() }) else { panic!() };
            assert_eq!(meta.primary_key(), ["id"]);
            assert!(meta.ddl.to_uppercase().contains("CREATE TABLE"), "{}", meta.ddl);
            assert!(!meta.columns[1].nullable && meta.columns[2].nullable);
            let Ok(Out::Columns(cols)) = ask(&mut s, &rx, Lane::Meta, Req::Columns { schema: schema.into() }) else { panic!() };
            assert!(cols.iter().any(|(t, c)| t == "gente" && c.len() == 3));

            let e = ask(&mut s, &rx, Lane::Work, Req::Query { sql: "selec 1".into(), cap: 10 }).unwrap_err();
            assert_eq!(e.kind, ErrKind::Other);
            println!("syntax error: {}", e.msg);

            // a long query stops with ctrl+c
            let sleep = if engine == Engine::Postgres { "select pg_sleep(20)" } else { "select sleep(20)" };
            let id = s.send(Lane::Work, Req::Query { sql: sleep.into(), cap: 10 });
            std::thread::sleep(Duration::from_millis(600));
            s.cancel();
            let started = std::time::Instant::now();
            loop {
                if let DbEvent::Reply { id: got, res, .. } = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    if got == id {
                        match res {
                            Err(e) => assert_eq!(e.kind, ErrKind::Canceled, "{e:?}"),
                            Ok(Out::Rows(r)) => assert_eq!(engine, Engine::Mysql, "MySQL's SLEEP returns 1 when killed: {r:?}"),
                            Ok(o) => panic!("{o:?}"),
                        }
                        break;
                    }
                }
            }
            assert!(started.elapsed() < Duration::from_secs(5));

            // saving edits is all or nothing
            let bad = ask(&mut s, &rx, Lane::Work, Req::Exec { stmts: vec!["update gente set nota = 'x' where id = 1".into(), "update gente set nombre = null where id = 2".into()] });
            assert!(bad.is_err());
            let n = rows(ask(&mut s, &rx, Lane::Meta, Req::Query { sql: "select count(*) from gente where nota = 'x'".into(), cap: 1 }));
            assert_eq!(n.rows[0][0].as_deref(), Some("0"), "rolled back");
            rows(ask(&mut s, &rx, Lane::Work, Req::Query { sql: "drop table gente".into(), cap: 1 }));
        }
    }

    #[test]
    fn live_read_only_is_enforced_by_the_server() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::config::test_home();
        for engine in [Engine::Postgres, Engine::Mysql] {
            let mut p = profile(engine);
            p.read_only = true;
            let (_rt, rx, s) = connect_now(p, Some("secreto"));
            let mut s = s.unwrap();
            let e = ask(&mut s, &rx, Lane::Work, Req::Query { sql: "create table nunca (id int)".into(), cap: 1 }).unwrap_err();
            assert_eq!(e.kind, ErrKind::ReadOnly, "{engine:?} {e:?}");
            assert!(e.msg.contains("solo lectura"), "{}", e.msg);
        }
    }

    /// Through the SSH server of the README's docker setup (port 52222, user tblr, the key in TBLR_SSH_KEY): a
    /// new server stops to show its fingerprint, trusting it connects, and a database the server can't reach says so.
    #[test]
    fn live_through_ssh() {
        let (Some(_), Ok(key)) = (std::env::var_os("TBLR_LIVE"), std::env::var("TBLR_SSH_KEY")) else { return };
        crate::config::test_home();
        let kh = crate::config::home().join("known_hosts_prueba");
        let _ = std::fs::remove_file(&kh);
        unsafe { std::env::set_var("TBLR_KNOWN_HOSTS", &kh) };
        for (engine, host, port) in [(Engine::Postgres, "tblr-pg", 5432), (Engine::Mysql, "tblr-my", 3306)] {
            let mut p = profile(engine);
            p.host = host.into();
            p.port = port;
            p.ssh = Some(crate::config::Ssh { host: "127.0.0.1".into(), user: "tblr".into(), port: 52222, key: key.clone() });
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            connect(rt.handle(), p.clone(), Some("secreto".into()), false, 1, tx);
            let mut first = None;
            while first.is_none() {
                match rx.recv_timeout(Duration::from_secs(40)).unwrap() {
                    DbEvent::Failed { msg, hostkey, .. } => first = Some((msg, hostkey)),
                    DbEvent::Connected { .. } => first = Some(("conectó".into(), None)),
                    _ => {}
                }
            }
            if let Some((_, Some(k))) = &first {
                assert!(k.fingerprint.starts_with("SHA256:"), "{k:?}");
                crate::ssh::trust(k).unwrap();
            } else {
                assert!(engine == Engine::Mysql, "only the first server is new: {first:?}");
            }
            let (_rt, rx, s) = connect_now(p.clone(), Some("secreto"));
            let mut s = s.unwrap_or_else(|e| panic!("{engine:?} through ssh: {e}"));
            let r = rows(ask(&mut s, &rx, Lane::Meta, Req::Query { sql: "select 1 + 1".into(), cap: 1 }));
            assert_eq!(r.rows[0][0].as_deref(), Some("2"));
            drop(s);
            p.host = "tblr-nada".into();
            let (_rt, _, bad) = connect_now(p, Some("secreto"));
            let msg = bad.err().unwrap();
            println!("{engine:?}: {msg}");
            assert!(msg.contains("túnel") || msg.contains("Desde 127.0.0.1") || msg.contains("No encuentro"), "{msg}");
        }
    }
}
