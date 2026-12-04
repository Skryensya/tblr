//! A database failure in words.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrKind {
    /// Reaching or staying connected to the database.
    Connection,
    /// The user isn't allowed.
    Permission,
    /// The connection or the server only reads.
    ReadOnly,
    /// The person stopped it.
    Canceled,
    Other,
}

/// msg says what happened and what to do; raw is what the server said, for the log.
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

    /// The character the server pointed at, as a byte offset of the statement. MySQL doesn't give a position,
    /// only the text from there ("near 'FORM x' at line 1"): that text is looked for.
    pub fn offset_in(&self, stmt: &str) -> Option<usize> {
        match self.position {
            Some(chars) => Some(stmt.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(stmt.len())),
            None => {
                let near = self.raw.split_once("near '")?.1;
                let near = near.rsplit_once("' at line").map(|x| x.0).unwrap_or(near);
                let probe: String = near.chars().take(20).collect();
                if probe.is_empty() { None } else { stmt.find(&probe) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_error_is() {
        let mut e = DbErr::new(ErrKind::Other, "x", "");
        e.position = Some(9);
        assert_eq!(e.offset_in("select * form t"), Some(9));
        let m = DbErr::new(ErrKind::Other, "x", "You have an error … near 'form t' at line 1");
        assert_eq!(m.offset_in("select * form t"), Some(9));
    }
}
