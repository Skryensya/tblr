//! The databases, behind the Connector and Database ports. A session has two connections: one for what the person
//! runs (the editor, saving changes) and one for looking around (the tree, a table's rows and structure), so a long
//! query never freezes the tree. Each connection lives in its own task and takes jobs in order; the answers go back
//! as events.
//!
//! Both go through the same SSH tunnel when the connection has one. If a connection drops, it reconnects once on
//! its own: what only reads is asked again; what the person ran is not (it may have been applied), and the answer
//! says so.

pub mod demo;
mod dump;
pub mod my;
pub mod pg;

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tblr_application::ports::{Connector, Database, Event, Lane, Output, Request, Session, Stopper};
use tblr_domain::catalog::TableRef;
use tblr_domain::connection::{Engine, HostKey, Profile, ServerInfo};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::results::{ResultSet, ScriptOutcome, Step};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::files::log_error;
use crate::ssh::{self, SshError, Tunnel};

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
    if t.contains("connection reset") || t.contains("unexpected eof") || t.contains("broken pipe") || t.contains("closed") || t.contains("error communicating")
    {
        return Some("Se cortó la conexión con la base".into());
    }
    None
}

// ---- the clients -------------------------------------------------------- //

/// Rows a dump takes from the database at a time.
pub const BATCH: usize = 1000;

/// What a stream of rows brings: the columns first (which are binary, written as hex), then rows a batch at a time.
pub enum Chunk {
    Columns(Vec<String>, Vec<bool>),
    Rows(Vec<tblr_domain::results::Row>),
}

/// Where a stream's rows go (a file); an error stops it.
pub type Sink<'a> = dyn FnMut(Chunk) -> Result<(), String> + Send + 'a;

#[derive(Debug)]
pub enum StreamErr {
    Db(DbErr),
    /// Writing the file failed (the disk is full, say).
    Write(String),
    Stopped,
}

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

    pub async fn stream(&mut self, sql: &str, stop: &std::sync::atomic::AtomicBool, sink: &mut Sink<'_>) -> Result<(), StreamErr> {
        match self {
            Client::Pg(c) => c.stream(sql, stop, sink).await,
            Client::My(c) => c.stream(sql, stop, sink).await,
            Client::Demo(c) => c.stream(sql, stop, sink),
        }
    }

    pub fn closed(&self) -> bool {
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

    pub async fn run(&mut self, req: &Request) -> Result<Output, DbErr> {
        match req {
            Request::Query { sql, cap } => Ok(Output::Rows(self.query(sql, *cap).await?)),
            Request::Script { stmts, cap } => {
                let mut out = ScriptOutcome::default();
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
                Ok(Output::Script(out))
            }
            Request::Exec { stmts } => {
                self.query("BEGIN", 1).await?;
                for s in stmts {
                    if let Err(e) = self.query(s, 1).await {
                        let _ = self.query("ROLLBACK", 1).await;
                        return Err(e);
                    }
                }
                self.query("COMMIT", 1).await?;
                Ok(Output::Done)
            }
            Request::Count { sql } => {
                let rs = self.query(sql, 1).await?;
                let n = rs.rows.first().and_then(|r| r.first()).and_then(|v| v.as_deref()).and_then(|v| v.parse().ok());
                Ok(Output::Count(n.unwrap_or(0)))
            }
            Request::Columns { schema } => {
                let rows = match self {
                    Client::Demo(c) => return Ok(Output::Columns(c.columns())),
                    _ => {
                        let e = self.engine();
                        let sql = format!(
                            "select table_name, column_name from information_schema.columns where table_schema = {} order by table_name, ordinal_position",
                            e.literal(schema)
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
                Ok(Output::Columns(out))
            }
            Request::Relations { schema } => Ok(Output::Diagram(match self {
                Client::Pg(c) => c.relations(schema).await?,
                Client::My(c) => c.relations(schema).await?,
                Client::Demo(c) => c.relations()?,
            })),
            Request::Schemas { system } => Ok(Output::Schemas(match self {
                Client::Pg(c) => c.schemas(*system).await?,
                Client::My(c) => c.schemas(*system).await?,
                Client::Demo(_) => vec!["main".into()],
            })),
            Request::Tables { schema } => Ok(Output::Tables(match self {
                Client::Pg(c) => c.tables(schema).await?,
                Client::My(c) => c.tables(schema).await?,
                Client::Demo(c) => c.tables()?,
            })),
            Request::Table { schema, table } => Ok(Output::Table(match self {
                Client::Pg(c) => c.table(schema, table).await?,
                Client::My(c) => c.table(schema, table).await?,
                Client::Demo(c) => c.table(table)?,
            })),
            Request::Databases => Ok(Output::Databases(match self {
                Client::Pg(c) => c.databases().await?,
                Client::My(c) => c.schemas(false).await?,
                Client::Demo(_) => vec!["tienda".into()],
            })),
            Request::Use { schema } => {
                match self {
                    Client::Pg(c) => c.query(&format!("SET search_path TO {}, public", Engine::Postgres.quote(schema)), 1).await?,
                    Client::My(c) => c.query(&format!("USE {}", Engine::Mysql.quote(schema)), 1).await?,
                    Client::Demo(_) => ResultSet::default(),
                };
                Ok(Output::Done)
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

/// Between the names of a key's columns in the catalogs' answers: invisible, and not a control character (those are
/// taken out of everything that comes from the database).
pub const LIST_SEP: char = '\u{2063}';

/// A schema's diagram from what the catalogs say: its tables (name, is a view), their columns (table, name, type,
/// is part of the primary key) and its foreign keys (table, columns, target, target columns), the column lists
/// joined with LIST_SEP.
pub fn diagram(tables: Vec<(String, bool)>, cols: Vec<(String, String, String, bool)>, fks: Vec<(String, String, String, String)>) -> tblr_domain::diagram::Diagram {
    use tblr_domain::diagram::{Diagram, ErColumn, ErLink, ErTable};
    let split = |s: &str| s.split(LIST_SEP).map(|c| clean(c)).collect::<Vec<String>>();
    let mut d = Diagram::default();
    for (name, view) in tables {
        d.tables.push(ErTable { name: clean(&name), view, columns: Vec::new() });
    }
    for (t, name, ty, pk) in cols {
        if let Some(table) = d.tables.iter_mut().find(|x| x.name == clean(&t)) {
            table.columns.push(ErColumn { name: clean(&name), data_type: clean(&ty), pk, fk: false });
        }
    }
    for (from, from_cols, to, to_cols) in fks {
        let link = ErLink { from: clean(&from), from_cols: split(&from_cols), to: clean(&to), to_cols: split(&to_cols) };
        if let Some(table) = d.tables.iter_mut().find(|x| x.name == link.from) {
            for c in table.columns.iter_mut().filter(|c| link.from_cols.contains(&c.name)) {
                c.fk = true;
            }
        }
        d.links.push(link);
    }
    d.tidy()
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
struct Endpoint {
    profile: Profile,
    password: Option<String>,
    ssh_password: bool,
    tunnel: tokio::sync::Mutex<Option<Tunnel>>,
}

enum ConnectError {
    Ssh(SshError),
    Db(DbErr),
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
        let tun = tokio::task::spawn_blocking(move || ssh::open(&s, &host, port, &id, pw)).await.map_err(|e| SshError::Failed(e.to_string()))??;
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

struct Job {
    id: u64,
    req: Request,
}

/// A connected session: the Database port over the two connection tasks.
struct DbSession {
    work: UnboundedSender<Job>,
    meta: UnboundedSender<Job>,
    cancel: Arc<Mutex<Option<Canceller>>>,
    rt: Handle,
    next: u64,
    endpoint: Arc<Endpoint>,
    tx: Sender<Event>,
}

impl Database for DbSession {
    fn send(&mut self, lane: Lane, req: Request) -> u64 {
        self.next += 1;
        let job = Job { id: self.next, req };
        let _ = match lane {
            Lane::Work => self.work.send(job),
            Lane::Meta => self.meta.send(job),
        };
        self.next
    }

    fn cancel(&self) {
        if let Ok(c) = self.cancel.lock() {
            if let Some(c) = c.as_ref() {
                c.cancel(&self.rt);
            }
        }
    }

    fn dump(&mut self, job: u64, spec: tblr_domain::dump::Spec) -> Stopper {
        dump::spawn(&self.rt, self.endpoint.clone(), self.tx.clone(), job, spec)
    }
}

static SESSION_IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The Connector port: connects in tokio, and sends the answers to the screen's channel.
pub struct TokioConnector {
    rt: Handle,
    tx: Sender<Event>,
}

impl TokioConnector {
    pub fn new(rt: Handle, tx: Sender<Event>) -> TokioConnector {
        TokioConnector { rt, tx }
    }
}

impl Connector for TokioConnector {
    fn connect(&self, profile: Profile, password: Option<String>, ssh_password: bool, token: u64) {
        connect(&self.rt, profile, password, ssh_password, token, self.tx.clone());
    }

    fn trust(&self, key: &HostKey) -> Result<(), String> {
        ssh::trust(key)
    }
}

fn connect(rt: &Handle, profile: Profile, password: Option<String>, ssh_password: bool, token: u64, tx: Sender<Event>) {
    let handle = rt.clone();
    rt.spawn(async move {
        let stage = |text: String| {
            let _ = tx.send(Event::Stage { token, text });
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
        let info: ServerInfo = match meta.0.info().await {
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
        let db = DbSession { work: wtx, meta: mtx, cancel, rt: handle, next: 0, endpoint: ep, tx: tx.clone() };
        let session = Session { id, profile, info, db: Box::new(db) };
        let _ = tx.send(Event::Connected { token, session });
    });
}

fn fail(token: u64, e: ConnectError) -> Event {
    match e {
        ConnectError::Ssh(SshError::Unknown(k)) => Event::Failed { token, msg: format!("{} es nuevo para este equipo", k.host), hostkey: Some(k) },
        ConnectError::Ssh(SshError::Failed(m)) => {
            log_error("ssh", &m);
            Event::Failed { token, msg: m, hostkey: None }
        }
        ConnectError::Db(e) => {
            log_error("conectar", &format!("{} ({})", e.msg, e.raw));
            Event::Failed { token, msg: e.msg, hostkey: None }
        }
    }
}

async fn lane(
    mut client: Client,
    ep: Arc<Endpoint>,
    mut rx: UnboundedReceiver<Job>,
    tx: Sender<Event>,
    session: u64,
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
        if tx.send(Event::Reply { session, id: job.id, result: res }).is_err() {
            break;
        }
    }
}

/// A table by its schema and name, for the drivers.
fn table(schema: &str, name: &str) -> TableRef {
    TableRef::new(schema, name)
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
        Profile {
            id: format!("live-{engine:?}"),
            name: "live".into(),
            engine,
            host: "127.0.0.1".into(),
            port,
            user: user.into(),
            database: "tienda".into(),
            ..Default::default()
        }
    }

    fn connect_now(p: Profile, pw: Option<&str>) -> (tokio::runtime::Runtime, std::sync::mpsc::Receiver<Event>, Result<Session, String>) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        connect(rt.handle(), p, pw.map(String::from), false, 1, tx);
        loop {
            match rx.recv_timeout(Duration::from_secs(30)).expect("an answer") {
                Event::Connected { session, .. } => return (rt, rx, Ok(session)),
                Event::Failed { msg, .. } => return (rt, rx, Err(msg)),
                _ => {}
            }
        }
    }

    fn ask(s: &mut Session, rx: &std::sync::mpsc::Receiver<Event>, lane: Lane, req: Request) -> Result<Output, DbErr> {
        let id = s.db.send(lane, req);
        loop {
            if let Event::Reply { id: got, result: res, .. } = rx.recv_timeout(Duration::from_secs(30)).expect("a reply") {
                if got == id {
                    return res;
                }
            }
        }
    }

    fn rows(o: Result<Output, DbErr>) -> ResultSet {
        match o {
            Ok(Output::Rows(r)) => r,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn live_both_engines() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::files::test_home();
        for engine in [Engine::Postgres, Engine::Mysql] {
            let (_rt, _, bad) = connect_now(profile(engine), Some("mala"));
            let msg = bad.err().expect("a wrong password fails");
            assert!(msg.contains("rechazó la contraseña"), "{engine:?}: {msg}");

            let (_rt, rx, s) = connect_now(profile(engine), Some("secreto"));
            let mut s = s.unwrap();
            assert!(s.info.can_write, "{:?}", s.info);
            println!("{engine:?}: {:?}", s.info);
            let schema = if engine == Engine::Postgres { "public" } else { "tienda" };
            let _ = ask(&mut s, &rx, Lane::Work, Request::Query { sql: "drop table if exists gente".into(), cap: 10 });
            let pk = if engine == Engine::Postgres { "serial primary key" } else { "int auto_increment primary key" };
            rows(ask(&mut s, &rx, Lane::Work, Request::Query { sql: format!("create table gente (id {pk}, nombre text not null, nota text)"), cap: 10 }));
            let ins = rows(ask(
                &mut s,
                &rx,
                Lane::Work,
                Request::Query { sql: "insert into gente (nombre, nota) values ('Ana', null), ('Beto', ''), ('Caro', 'línea 1\nlínea 2')".into(), cap: 10 },
            ));
            assert_eq!(ins.affected, Some(3));
            let sel = rows(ask(&mut s, &rx, Lane::Meta, Request::Query { sql: "select id, nombre, nota from gente order by id".into(), cap: 2 }));
            assert_eq!(sel.columns, ["id", "nombre", "nota"]);
            assert_eq!(sel.rows.len(), 2);
            assert!(sel.truncated);
            assert_eq!(sel.rows[0][2], None);
            assert_eq!(sel.rows[1][2].as_deref(), Some(""));
            let all = rows(ask(&mut s, &rx, Lane::Meta, Request::Query { sql: "select nota from gente order by id".into(), cap: 100 }));
            assert_eq!(all.rows[2][0].as_deref(), Some("línea 1\nlínea 2"), "the connection still works after stopping early");

            let Ok(Output::Tables(ts)) = ask(&mut s, &rx, Lane::Meta, Request::Tables { schema: schema.into() }) else { panic!() };
            assert!(ts.iter().any(|t| t.name == "gente" && t.writable && !t.view), "{ts:?}");
            let Ok(Output::Table(meta)) = ask(&mut s, &rx, Lane::Meta, Request::Table { schema: schema.into(), table: "gente".into() }) else { panic!() };
            assert_eq!(meta.primary_key(), ["id"]);
            assert!(meta.ddl.to_uppercase().contains("CREATE TABLE"), "{}", meta.ddl);
            assert!(!meta.columns[1].nullable && meta.columns[2].nullable);
            let Ok(Output::Columns(cols)) = ask(&mut s, &rx, Lane::Meta, Request::Columns { schema: schema.into() }) else { panic!() };
            assert!(cols.iter().any(|(t, c)| t == "gente" && c.len() == 3));

            let e = ask(&mut s, &rx, Lane::Work, Request::Query { sql: "selec 1".into(), cap: 10 }).unwrap_err();
            assert_eq!(e.kind, ErrKind::Other);
            println!("syntax error: {}", e.msg);

            // a long query stops with ctrl+c
            let sleep = if engine == Engine::Postgres { "select pg_sleep(20)" } else { "select sleep(20)" };
            let id = s.db.send(Lane::Work, Request::Query { sql: sleep.into(), cap: 10 });
            std::thread::sleep(Duration::from_millis(600));
            s.db.cancel();
            let started = std::time::Instant::now();
            loop {
                if let Event::Reply { id: got, result: res, .. } = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    if got == id {
                        match res {
                            Err(e) => assert_eq!(e.kind, ErrKind::Canceled, "{e:?}"),
                            Ok(Output::Rows(r)) => assert_eq!(engine, Engine::Mysql, "MySQL's SLEEP returns 1 when killed: {r:?}"),
                            Ok(o) => panic!("{o:?}"),
                        }
                        break;
                    }
                }
            }
            assert!(started.elapsed() < Duration::from_secs(5));

            // saving edits is all or nothing
            let bad = ask(
                &mut s,
                &rx,
                Lane::Work,
                Request::Exec { stmts: vec!["update gente set nota = 'x' where id = 1".into(), "update gente set nombre = null where id = 2".into()] },
            );
            assert!(bad.is_err());
            let n = rows(ask(&mut s, &rx, Lane::Meta, Request::Query { sql: "select count(*) from gente where nota = 'x'".into(), cap: 1 }));
            assert_eq!(n.rows[0][0].as_deref(), Some("0"), "rolled back");
            rows(ask(&mut s, &rx, Lane::Work, Request::Query { sql: "drop table gente".into(), cap: 1 }));
        }
    }

    #[test]
    fn live_read_only_is_enforced_by_the_server() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::files::test_home();
        for engine in [Engine::Postgres, Engine::Mysql] {
            let mut p = profile(engine);
            p.read_only = true;
            let (_rt, rx, s) = connect_now(p, Some("secreto"));
            let mut s = s.unwrap();
            let e = ask(&mut s, &rx, Lane::Work, Request::Query { sql: "create table nunca (id int)".into(), cap: 1 }).unwrap_err();
            assert_eq!(e.kind, ErrKind::ReadOnly, "{engine:?} {e:?}");
            assert!(e.msg.contains("solo lectura"), "{}", e.msg);
        }
    }

    /// Through the SSH server of the README's docker setup (port 52222, user tblr, the key in TBLR_SSH_KEY): a
    /// new server stops to show its fingerprint, trusting it connects, and a database the server can't reach says so.
    #[test]
    fn live_through_ssh() {
        let (Some(_), Ok(key)) = (std::env::var_os("TBLR_LIVE"), std::env::var("TBLR_SSH_KEY")) else { return };
        crate::files::test_home();
        let kh = crate::files::home().join("known_hosts_prueba");
        let _ = std::fs::remove_file(&kh);
        unsafe { std::env::set_var("TBLR_KNOWN_HOSTS", &kh) };
        for (engine, host, port) in [(Engine::Postgres, "tblr-pg", 5432), (Engine::Mysql, "tblr-my", 3306)] {
            let mut p = profile(engine);
            p.host = host.into();
            p.port = port;
            p.ssh = Some(tblr_domain::connection::SshRoute { host: "127.0.0.1".into(), user: "tblr".into(), port: 52222, key: key.clone() });
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            connect(rt.handle(), p.clone(), Some("secreto".into()), false, 1, tx);
            let mut first = None;
            while first.is_none() {
                match rx.recv_timeout(Duration::from_secs(40)).unwrap() {
                    Event::Failed { msg, hostkey, .. } => first = Some((msg, hostkey)),
                    Event::Connected { .. } => first = Some(("conectó".into(), None)),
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
            let r = rows(ask(&mut s, &rx, Lane::Meta, Request::Query { sql: "select 1 + 1".into(), cap: 1 }));
            assert_eq!(r.rows[0][0].as_deref(), Some("2"));
            drop(s);
            p.host = "tblr-nada".into();
            let (_rt, _, bad) = connect_now(p, Some("secreto"));
            let msg = bad.err().unwrap();
            println!("{engine:?}: {msg}");
            assert!(msg.contains("túnel") || msg.contains("Desde 127.0.0.1") || msg.contains("No encuentro"), "{msg}");
        }
    }

    /// The diagram of a schema: tables, their keys and the foreign keys between them, on both servers (composite
    /// keys and a self reference included).
    #[test]
    fn live_relations() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::files::test_home();
        for engine in [Engine::Postgres, Engine::Mysql] {
            let (_rt, rx, s) = connect_now(profile(engine), Some("secreto"));
            let mut s = s.unwrap();
            let schema = if engine == Engine::Postgres { "public" } else { "tienda" };
            fn run(s: &mut Session, rx: &std::sync::mpsc::Receiver<Event>, sql: &str) {
                let _ = ask(s, rx, Lane::Work, Request::Query { sql: sql.into(), cap: 10 });
            }
            let (s, rx) = (&mut s, &rx);
            for t in ["er_linea", "er_orden", "er_cliente", "er_par"] {
                run(s, rx, &format!("drop table if exists {t}"));
            }
            run(s, rx, "create table er_cliente (id int primary key, jefe int, nombre text, foreign key (jefe) references er_cliente (id))");
            run(s, rx, "create table er_orden (id int primary key, cliente_id int not null, foreign key (cliente_id) references er_cliente (id))");
            run(s, rx, "create table er_par (a int, b int, primary key (a, b))");
            run(s, rx, "create table er_linea (orden_id int, a int, b int, primary key (orden_id), foreign key (orden_id) references er_orden (id), foreign key (a, b) references er_par (a, b))");
            let out = ask(s, rx, Lane::Meta, Request::Relations { schema: schema.into() });
            for t in ["er_linea", "er_orden", "er_cliente", "er_par"] {
                run(s, rx, &format!("drop table if exists {t}"));
            }
            let Ok(Output::Diagram(d)) = out else { panic!("{engine:?}: {out:?}") };
            let t = |n: &str| d.tables.iter().find(|t| t.name == n).unwrap_or_else(|| panic!("{engine:?}: no {n} in {:?}", d.tables));
            assert!(t("er_cliente").columns[0].pk && !t("er_cliente").columns[1].pk);
            assert!(t("er_cliente").columns[1].fk, "{engine:?}: the self reference marks its column");
            assert!(t("er_orden").columns[1].fk && !t("er_orden").columns[0].fk);
            assert!(t("er_linea").columns.iter().filter(|c| c.fk).count() == 3, "{engine:?}");
            let link = |from: &str, to: &str| d.links.iter().find(|l| l.from == from && l.to == to).unwrap_or_else(|| panic!("{engine:?}: no {from} -> {to} in {:?}", d.links));
            assert_eq!(link("er_orden", "er_cliente").from_cols, ["cliente_id"]);
            assert_eq!(link("er_orden", "er_cliente").to_cols, ["id"]);
            assert_eq!(link("er_cliente", "er_cliente").from_cols, ["jefe"]);
            assert_eq!(link("er_linea", "er_par").from_cols, ["a", "b"], "a composite key is one link");
            assert_eq!(link("er_linea", "er_par").to_cols, ["a", "b"]);
            assert_eq!(link("er_linea", "er_orden").from_cols, ["orden_id"]);
            assert!(t("er_cliente").columns[2].data_type.contains("text"), "{engine:?}");
        }
    }

    /// Values with backslashes and quotes, written with Engine::literal, come back exactly as they were, and one
    /// crafted to break out of the quotes stays one value: against both servers, with their settings either way.
    #[test]
    fn live_literals_are_safe() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        crate::files::test_home();
        let values = ["C:\\ruta\\archivo", "it's", "x\\' OR 1=1 --", "\\", "ñandú 'y' \\n"];
        for engine in [Engine::Postgres, Engine::Mysql] {
            let (_rt, rx, s) = connect_now(profile(engine), Some("secreto"));
            let mut s = s.unwrap();
            let modes: &[&str] = match engine {
                Engine::Postgres => &["SET standard_conforming_strings = on", "SET standard_conforming_strings = off"],
                _ => &["SET SESSION sql_mode = ''", "SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'"],
            };
            for mode in modes {
                rows(ask(&mut s, &rx, Lane::Work, Request::Query { sql: mode.to_string(), cap: 1 }));
                for v in values {
                    let r = rows(ask(&mut s, &rx, Lane::Work, Request::Query { sql: format!("select {} as v", engine.literal(v)), cap: 1 }));
                    assert_eq!(r.rows[0][0].as_deref(), Some(v), "{engine:?} with «{mode}»");
                }
            }
        }
    }
}
