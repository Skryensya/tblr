//! The use cases with the world replaced by doubles in memory: a database that answers what it's told to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use tblr_domain::catalog::{ColumnInfo, TableItem, TableMeta, TableRef};
use tblr_domain::connection::{Engine, HostKey, Profile, ServerInfo};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::history::{HistoryEntry, SavedQuery};
use tblr_domain::results::ResultSet;

use crate::connections::{Connections, Passwords};
use crate::ports::*;
use crate::workspace::*;

#[derive(Clone, Default)]
struct FakeDb {
    sent: Arc<Mutex<Vec<(u64, Lane, Request)>>>,
    dumps: Arc<Mutex<Vec<tblr_domain::dump::Spec>>>,
    next: Arc<Mutex<u64>>,
}

impl Database for FakeDb {
    fn send(&mut self, lane: Lane, req: Request) -> u64 {
        let mut n = self.next.lock().unwrap();
        *n += 1;
        self.sent.lock().unwrap().push((*n, lane, req));
        *n
    }
    fn cancel(&self) {}
    fn dump(&mut self, _job: u64, spec: tblr_domain::dump::Spec) -> Stopper {
        self.dumps.lock().unwrap().push(spec);
        Stopper::default()
    }
}

impl FakeDb {
    /// The last job sent, to answer it.
    fn last(&self) -> (u64, Lane, Request) {
        self.sent.lock().unwrap().last().cloned().unwrap()
    }
    fn find(&self, f: impl Fn(&Request) -> bool) -> (u64, Request) {
        self.sent.lock().unwrap().iter().rev().find(|x| f(&x.2)).map(|x| (x.0, x.2.clone())).unwrap()
    }
}

#[derive(Default)]
struct Mem {
    history: RefCell<HashMap<String, Vec<HistoryEntry>>>,
    drafts: RefCell<HashMap<(String, u32), String>>,
    saved: RefCell<Vec<SavedQuery>>,
    secrets: RefCell<HashMap<String, String>>,
    profiles: RefCell<Vec<Profile>>,
}

impl HistoryStore for Mem {
    fn add(&self, conn: &str, e: &HistoryEntry) {
        self.history.borrow_mut().entry(conn.into()).or_default().push(e.clone());
    }
    fn load(&self, conn: &str) -> Vec<HistoryEntry> {
        self.history.borrow().get(conn).cloned().unwrap_or_default()
    }
}
impl DraftStore for Mem {
    fn load(&self, conn: &str) -> Vec<(u32, String)> {
        let mut v: Vec<(u32, String)> = self.drafts.borrow().iter().filter(|((c, _), _)| c == conn).map(|((_, n), t)| (*n, t.clone())).collect();
        v.sort();
        v
    }
    fn save(&self, conn: &str, n: u32, text: &str) {
        self.drafts.borrow_mut().insert((conn.into(), n), text.into());
    }
    fn remove(&self, conn: &str, n: u32) {
        self.drafts.borrow_mut().remove(&(conn.into(), n));
    }
}
impl SavedStore for Mem {
    fn load(&self) -> Vec<SavedQuery> {
        self.saved.borrow().clone()
    }
    fn store(&self, all: &[SavedQuery]) -> Result<(), String> {
        *self.saved.borrow_mut() = all.to_vec();
        Ok(())
    }
}
impl ErrorLog for Mem {
    fn error(&self, _: &str, _: &str) {}
}
impl SecretStore for Mem {
    fn load(&self, a: &str) -> Option<String> {
        self.secrets.borrow().get(a).cloned()
    }
    fn save(&self, a: &str, s: &str) -> Result<(), String> {
        self.secrets.borrow_mut().insert(a.into(), s.into());
        Ok(())
    }
    fn forget(&self, a: &str) {
        self.secrets.borrow_mut().remove(a);
    }
}
impl ProfileStore for Rc<Mem> {
    fn load(&self) -> Result<Vec<Profile>, String> {
        Ok(self.profiles.borrow().clone())
    }
    fn save(&self, p: &[Profile]) -> Result<(), String> {
        *self.profiles.borrow_mut() = p.to_vec();
        Ok(())
    }
}

#[derive(Default)]
struct FakeConnector {
    calls: RefCell<Vec<(Profile, Option<String>, bool)>>,
}
impl Connector for FakeConnector {
    fn connect(&self, p: Profile, pw: Option<String>, ssh: bool, _: u64) {
        self.calls.borrow_mut().push((p, pw, ssh));
    }
    fn trust(&self, _: &HostKey) -> Result<(), String> {
        Ok(())
    }
}

fn workspace(mem: &Rc<Mem>) -> (Workspace, FakeDb) {
    let db = FakeDb::default();
    let profile =
        Profile { id: "p".into(), name: "Prueba".into(), engine: Engine::Postgres, host: "h".into(), port: 5432, user: "u".into(), ..Default::default() };
    let info = ServerInfo { version: "PostgreSQL 16".into(), user: "u".into(), database: "d".into(), can_write: true, server_read_only: false };
    let session = Session { id: 7, profile, info, db: Box::new(db.clone()) };
    let stores = Stores { history: mem.clone(), drafts: mem.clone(), saved: mem.clone(), log: mem.clone() };
    (Workspace::open(session, stores, false, Vec::new()), db)
}

fn rows(cols: &[&str], data: Vec<Vec<Option<&str>>>) -> Output {
    Output::Rows(ResultSet {
        columns: cols.iter().map(|s| s.to_string()).collect(),
        rows: data.into_iter().map(|r| r.into_iter().map(|v| v.map(String::from)).collect()).collect(),
        ..Default::default()
    })
}

#[test]
fn a_table_opens_with_its_rows_and_saves_its_changes() {
    let mem = Rc::new(Mem::default());
    let (mut ws, db) = workspace(&mem);
    let (id, req) = db.find(|r| matches!(r, Request::Schemas { .. }));
    assert!(matches!(req, Request::Schemas { system: false }));
    ws.apply(id, Ok(Output::Schemas(vec!["public".into(), "ventas".into()])));
    assert!(ws.catalog.schemas[0].expanded, "public opens");
    let (id, _) = db.find(|r| matches!(r, Request::Tables { .. }));
    ws.apply(id, Ok(Output::Tables(vec![TableItem { name: "gente".into(), view: false, writable: true, estimate: Some(3) }])));

    let tab = ws.open_table(&TableRef::new("public", "gente"), None);
    let (id, _, _) = db.last();
    let meta = TableMeta {
        columns: vec![ColumnInfo { name: "id".into(), pk: true, ..Default::default() }, ColumnInfo { name: "nombre".into(), ..Default::default() }],
        ..Default::default()
    };
    ws.apply(id, Ok(Output::Table(meta)));
    let (page, req) = db.find(|r| matches!(r, Request::Query { .. }));
    match req {
        Request::Query { sql, .. } => assert_eq!(sql, "SELECT * FROM \"public\".\"gente\" ORDER BY \"id\" LIMIT 300 OFFSET 0"),
        _ => unreachable!(),
    }
    ws.apply(page, Ok(rows(&["id", "nombre"], vec![vec![Some("1"), Some("Ana")], vec![Some("2"), None]])));
    assert_eq!(ws.table(tab).unwrap().data.rows.len(), 2);

    assert_eq!(ws.edit_refusal(tab, "nombre"), None);
    ws.stage(tab, 1, 1, Some("Beto".into()));
    assert_eq!(ws.table(tab).unwrap().value(1, 1), Some("Beto"));
    assert_eq!(ws.pending_sql(tab), vec!["UPDATE \"public\".\"gente\" SET \"nombre\" = 'Beto' WHERE \"id\" = '2';"]);
    ws.save_changes(tab);
    let (id, lane, req) = db.last();
    assert_eq!(lane, Lane::Work);
    assert!(matches!(req, Request::Exec { .. }));
    ws.apply(id, Ok(Output::Done));
    assert!(ws.table(tab).unwrap().changes.is_empty());
    assert!(ws.take_effects().iter().any(|e| matches!(e, Effect::Note(Notice::Info(m)) if m == "Guardado: 1 celda")));
}

#[test]
fn queries_track_transactions_history_and_errors() {
    let mem = Rc::new(Mem::default());
    let (mut ws, db) = workspace(&mem);
    let tab = ws.new_query();
    ws.run(tab, "begin".into(), 0);
    let (id, _, _) = db.last();
    ws.apply(id, Ok(Output::Rows(ResultSet::default())));
    assert!(ws.tx_open);
    ws.run(tab, "select * form t".into(), 10);
    let (id, _, _) = db.last();
    let mut err = DbErr::new(ErrKind::Other, "syntax error at or near \"form\"", "");
    err.position = Some(9);
    ws.apply(id, Err(err));
    let q = ws.query(tab).unwrap();
    assert_eq!(q.error_at, Some(19), "where the error is, in the tab's text");
    assert!(q.running.is_none());
    let h = mem.history.borrow();
    assert_eq!(h["p"].len(), 2);
    assert!(!h["p"][1].ok);
}

#[test]
fn drafts_come_back_and_go_with_their_tab() {
    let mem = Rc::new(Mem::default());
    mem.drafts.borrow_mut().insert(("p".into(), 3), "select 1".into());
    let (mut ws, _) = workspace(&mem);
    let id = ws.tabs[0].id;
    assert_eq!(ws.query(id).unwrap().n, 3);
    assert_eq!(ws.draft(3), "select 1");
    let new = ws.new_query();
    assert_eq!(ws.query(new).unwrap().n, 4);
    ws.close_tab(id);
    assert!(mem.drafts.borrow().is_empty());
}

#[test]
fn connections_keep_passwords_apart() {
    let mem = Rc::new(Mem::default());
    let connector = Rc::new(FakeConnector::default());
    let mut c = Connections::new(Box::new(mem.clone()), mem.clone(), connector.clone());
    let p = Profile { id: "x".into(), name: "X".into(), engine: Engine::Mysql, host: "h".into(), port: 3306, user: "u".into(), ..Default::default() };
    c.save(&p, &Passwords { database: Some("secreto".into()), ssh: None }).unwrap();
    assert_eq!(mem.secrets.borrow().get("x").map(String::as_str), Some("secreto"));
    c.connect(&p, &Passwords::default());
    assert_eq!(connector.calls.borrow()[0].1.as_deref(), Some("secreto"), "the saved password");
    c.connect(&p, &Passwords { database: Some("otra".into()), ssh: None });
    assert_eq!(connector.calls.borrow()[1].1.as_deref(), Some("otra"), "a typed one wins");
    c.delete("x").unwrap();
    assert!(mem.secrets.borrow().is_empty() && mem.profiles.borrow().is_empty());
}
