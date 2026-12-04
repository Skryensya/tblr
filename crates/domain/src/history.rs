//! What was run, and the queries kept with a name.

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    /// When, in seconds since 1970.
    pub ts: i64,
    pub sql: String,
    pub ok: bool,
    pub ms: u64,
    /// Rows brought or changed.
    pub rows: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedQuery {
    pub name: String,
    pub sql: String,
    /// The connection it belongs to; empty: every connection.
    pub conn: String,
}
