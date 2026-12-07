//! What the use cases need from the outside world, as traits. The infrastructure crate implements them (the
//! Keychain, files in ~/.tblr, the database drivers); the tests implement them in memory.

use tblr_domain::catalog::{TableItem, TableMeta};
use tblr_domain::diagram::Diagram;
use tblr_domain::connection::{HostKey, Profile, ServerInfo};
use tblr_domain::dump::{Spec, Update};
use tblr_domain::error::DbErr;
use tblr_domain::history::{HistoryEntry, SavedQuery};
use tblr_domain::results::{ResultSet, ScriptOutcome};

/// The saved connections.
pub trait ProfileStore {
    fn load(&self) -> Result<Vec<Profile>, String>;
    fn save(&self, profiles: &[Profile]) -> Result<(), String>;
}

/// Passwords, kept apart from the connections (the Keychain on macOS).
pub trait SecretStore {
    fn load(&self, account: &str) -> Option<String>;
    fn save(&self, account: &str, secret: &str) -> Result<(), String>;
    fn forget(&self, account: &str);
}

/// What was run on each connection.
pub trait HistoryStore {
    fn add(&self, conn: &str, entry: &HistoryEntry);
    /// Oldest first.
    fn load(&self, conn: &str) -> Vec<HistoryEntry>;
}

pub trait SavedStore {
    fn load(&self) -> Vec<SavedQuery>;
    fn store(&self, all: &[SavedQuery]) -> Result<(), String>;
}

/// What was being written in each query tab of a connection, by the tab's number.
pub trait DraftStore {
    fn load(&self, conn: &str) -> Vec<(u32, String)>;
    fn save(&self, conn: &str, n: u32, text: &str);
    fn remove(&self, conn: &str, n: u32);
}

/// Where failures are written down, to look at later.
pub trait ErrorLog {
    fn error(&self, place: &str, msg: &str);
}

// ---- the databases ------------------------------------------------------- //

/// A session has two connections: one for what the person runs, one for looking around, so a long query never
/// freezes the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Work,
    Meta,
}

#[derive(Clone, Debug)]
pub enum Request {
    Query {
        sql: String,
        cap: usize,
    },
    Script {
        stmts: Vec<String>,
        cap: usize,
    },
    /// Statements in one transaction: all or nothing.
    Exec {
        stmts: Vec<String>,
    },
    Schemas {
        system: bool,
    },
    Tables {
        schema: String,
    },
    Table {
        schema: String,
        table: String,
    },
    /// Every table's columns of a schema, for suggestions.
    Columns {
        schema: String,
    },
    /// Every table of a schema with its keys, and the foreign keys between them, for the diagram.
    Relations {
        schema: String,
    },
    Databases,
    Count {
        sql: String,
    },
    Use {
        schema: String,
    },
}

impl Request {
    /// Asking again after reconnecting can't change anything.
    pub fn reads_only(&self) -> bool {
        !matches!(self, Request::Query { .. } | Request::Script { .. } | Request::Exec { .. })
    }
}

#[derive(Clone, Debug)]
pub enum Output {
    Rows(ResultSet),
    Script(ScriptOutcome),
    Done,
    Schemas(Vec<String>),
    Tables(Vec<TableItem>),
    Table(TableMeta),
    Columns(Vec<(String, Vec<String>)>),
    Diagram(Diagram),
    Databases(Vec<String>),
    Count(i64),
}

/// A connected database: jobs go in, their answers come back as Event::Reply with the id send returned.
pub trait Database: Send {
    fn send(&mut self, lane: Lane, req: Request) -> u64;
    /// Stops what's running on the work connection.
    fn cancel(&self);
    /// Starts a dump on a connection of its own (the session keeps working, and it goes on if the session is
    /// closed): its updates come back as Event::Dump with this job number. Setting the flag stops it.
    fn dump(&mut self, job: u64, spec: Spec) -> Stopper;
}

/// Set to stop a dump: it stops at the next batch of rows and removes what it had written.
pub type Stopper = std::sync::Arc<std::sync::atomic::AtomicBool>;

pub struct Session {
    pub id: u64,
    pub profile: Profile,
    pub info: ServerInfo,
    pub db: Box<dyn Database>,
}

/// What comes back from connecting and from the jobs, in the order it happens.
pub enum Event {
    /// A step of connecting ("abriendo el túnel SSH…").
    Stage {
        token: u64,
        text: String,
    },
    Connected {
        token: u64,
        session: Session,
    },
    /// hostkey: the SSH server is new and asks to be trusted first.
    Failed {
        token: u64,
        msg: String,
        hostkey: Option<HostKey>,
    },
    Reply {
        session: u64,
        id: u64,
        result: Result<Output, DbErr>,
    },
    Dump {
        job: u64,
        update: Update,
    },
}

/// Opens sessions; the answer comes later as an Event with the same token.
pub trait Connector {
    fn connect(&self, profile: Profile, password: Option<String>, ssh_password: bool, token: u64);
    /// Adds a new SSH server the person trusts to known_hosts.
    fn trust(&self, key: &HostKey) -> Result<(), String>;
}
