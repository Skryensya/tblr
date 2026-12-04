//! How each engine writes names and values: "name" in PostgreSQL and SQLite, `name` in MySQL, which also takes
//! backslashes as escapes inside strings.

use crate::catalog::TableRef;
use crate::connection::Engine;

impl Engine {
    /// A name as SQL.
    pub fn quote(self, name: &str) -> String {
        match self {
            Engine::Mysql => format!("`{}`", name.replace('`', "``")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// A text value as SQL, safe whatever the server's settings. A backslash is the risky character: it escapes
    /// the next one or not depending on PostgreSQL's standard_conforming_strings and MySQL's NO_BACKSLASH_ESCAPES,
    /// so a value with one (say, a primary key someone stored to break out of the quotes) is written in a form
    /// that means the same either way: E'…' in PostgreSQL, a hex literal in MySQL.
    pub fn literal(self, s: &str) -> String {
        let quoted = || format!("'{}'", s.replace('\'', "''"));
        match self {
            Engine::Mysql if s.contains('\\') => {
                let hex: String = s.bytes().map(|b| format!("{b:02X}")).collect();
                format!("_utf8mb4 X'{hex}'")
            }
            Engine::Postgres if s.contains('\\') => format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''")),
            _ => quoted(),
        }
    }

    /// schema.table as SQL (SQLite has only main, which goes unsaid).
    pub fn table(self, t: &TableRef) -> String {
        if self == Engine::Demo || t.schema.is_empty() {
            return self.quote(&t.name);
        }
        format!("{}.{}", self.quote(&t.schema), self.quote(&t.name))
    }

    /// What goes before a statement to see its plan.
    pub fn explain(self) -> &'static str {
        if self == Engine::Demo { "EXPLAIN QUERY PLAN " } else { "EXPLAIN " }
    }
}

/// How to read a table's rows: its filter, its order (or its primary key's), and a page of them.
pub fn select_rows(e: Engine, t: &TableRef, filter: &str, order: Option<(&str, bool)>, pk: &[String], page: Option<(usize, usize)>) -> String {
    let mut s = format!("SELECT * FROM {}", e.table(t));
    if !filter.trim().is_empty() {
        s += &format!(" WHERE {}", filter.trim());
    }
    match order {
        Some((c, desc)) => s += &format!(" ORDER BY {}{}", e.quote(c), if desc { " DESC" } else { "" }),
        None if !pk.is_empty() => s += &format!(" ORDER BY {}", pk.iter().map(|c| e.quote(c)).collect::<Vec<_>>().join(", ")),
        None => {}
    }
    if let Some((limit, offset)) = page {
        s += &format!(" LIMIT {limit} OFFSET {offset}");
    }
    s
}

pub fn count_rows(e: Engine, t: &TableRef, filter: &str) -> String {
    let mut s = format!("SELECT count(*) FROM {}", e.table(t));
    if !filter.trim().is_empty() {
        s += &format!(" WHERE {}", filter.trim());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value crafted to end the string early must stay one value, whatever the server's settings.
    #[test]
    fn a_backslash_cannot_break_out_of_the_quotes() {
        let evil = "x\\' OR 1=1 --";
        assert_eq!(Engine::Postgres.literal(evil), "E'x\\\\'' OR 1=1 --'");
        assert_eq!(Engine::Mysql.literal(evil), "_utf8mb4 X'785C27204F5220313D31202D2D'");
        assert_eq!(Engine::Demo.literal(evil), "'x\\'' OR 1=1 --'", "SQLite has no backslash escapes");
    }

    #[test]
    fn names_and_values() {
        assert_eq!(Engine::Postgres.quote("Clientes VIP"), "\"Clientes VIP\"");
        assert_eq!(Engine::Mysql.quote("a`b"), "`a``b`");
        assert_eq!(Engine::Mysql.literal("it's ok"), "'it''s ok'");
        assert_eq!(Engine::Postgres.literal("it's ok"), "'it''s ok'");
        assert_eq!(Engine::Demo.table(&TableRef::new("main", "t")), "\"t\"");
        let t = TableRef::new("ventas", "pedidos");
        assert_eq!(
            select_rows(Engine::Postgres, &t, "estado = 'x'", None, &["id".into()], Some((300, 600))),
            "SELECT * FROM \"ventas\".\"pedidos\" WHERE estado = 'x' ORDER BY \"id\" LIMIT 300 OFFSET 600"
        );
        assert_eq!(select_rows(Engine::Mysql, &t, "", Some(("total", true)), &[], None), "SELECT * FROM `ventas`.`pedidos` ORDER BY `total` DESC");
    }
}
