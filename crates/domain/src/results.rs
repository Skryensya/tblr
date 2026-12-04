//! What statements bring back.

use std::time::Duration;

pub type Row = Vec<Option<String>>;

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
    /// It brought rows (a SELECT), even if none: not a change.
    pub fn has_rows(&self) -> bool {
        !self.columns.is_empty()
    }
}

/// A script run statement after statement, up to the first that failed.
#[derive(Clone, Debug, Default)]
pub struct ScriptOutcome {
    pub steps: Vec<Step>,
    pub last: Option<ResultSet>,
    pub failed: Option<(usize, crate::error::DbErr)>,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub sql: String,
    pub rows: Option<usize>,
    pub affected: Option<u64>,
    pub ms: u64,
}
