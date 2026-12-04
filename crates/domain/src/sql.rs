//! Reading SQL without running it: where each statement starts and ends (ctrl+e runs the one under the cursor),
//! what's dangerous (an UPDATE without WHERE), the colors, what to suggest while typing, and formatting.
//!
//! It knows each engine's quoting: '…' strings, "…" names, `…` names and backslash escapes in MySQL, $tag$…$tag$
//! bodies in PostgreSQL, -- and /* */ comments (and # in MySQL).

use crate::connection::Engine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyword,
    Ident,
    Quoted,
    Str,
    Number,
    Comment,
    Punct,
    Space,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tok {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

pub const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHECK",
    "COALESCE",
    "COLUMN",
    "COMMIT",
    "CONSTRAINT",
    "COUNT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "DATABASE",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DESCRIBE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "HAVING",
    "IF",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "REFERENCES",
    "RENAME",
    "REPLACE",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "SAVEPOINT",
    "SCHEMA",
    "SELECT",
    "SET",
    "SHOW",
    "START",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "TRUE",
    "TRUNCATE",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

pub fn is_keyword(w: &str) -> bool {
    let up = w.to_ascii_uppercase();
    KEYWORDS.binary_search(&up.as_str()).is_ok()
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Splits text into tokens, covering all of it.
pub fn tokens(text: &str, e: Engine) -> Vec<Tok> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let push = |out: &mut Vec<Tok>, kind, start, end| out.push(Tok { kind, start, end });
    while i < b.len() {
        let c = text[i..].chars().next().unwrap();
        let start = i;
        let rest = &text[i..];
        if c.is_whitespace() {
            while i < b.len() && text[i..].chars().next().is_some_and(char::is_whitespace) {
                i += text[i..].chars().next().unwrap().len_utf8();
            }
            push(&mut out, Kind::Space, start, i);
        } else if rest.starts_with("--") || (c == '#' && e == Engine::Mysql) {
            i = text[i..].find('\n').map(|n| i + n).unwrap_or(b.len());
            push(&mut out, Kind::Comment, start, i);
        } else if rest.starts_with("/*") {
            i = text[i + 2..].find("*/").map(|n| i + 2 + n + 2).unwrap_or(b.len());
            push(&mut out, Kind::Comment, start, i);
        } else if c == '\'' || (c == '"' && e == Engine::Mysql) {
            // MySQL takes "…" as a string too (unless ANSI_QUOTES)
            i = quoted_end(text, i, c, e == Engine::Mysql);
            push(&mut out, Kind::Str, start, i);
        } else if c == '"' || c == '`' {
            i = quoted_end(text, i, c, false);
            push(&mut out, Kind::Quoted, start, i);
        } else if c == '$' && e != Engine::Mysql && dollar_tag(rest).is_some() {
            let tag = dollar_tag(rest).unwrap();
            i = text[i + tag.len()..].find(tag).map(|n| i + tag.len() + n + tag.len()).unwrap_or(b.len());
            push(&mut out, Kind::Str, start, i);
        } else if c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|d: char| d.is_ascii_digit())) {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.') {
                i += 1;
            }
            push(&mut out, Kind::Number, start, i);
        } else if ident_char(c) {
            while i < b.len() && text[i..].chars().next().is_some_and(ident_char) {
                i += text[i..].chars().next().unwrap().len_utf8();
            }
            let kind = if is_keyword(&text[start..i]) { Kind::Keyword } else { Kind::Ident };
            push(&mut out, kind, start, i);
        } else {
            i += c.len_utf8();
            push(&mut out, Kind::Punct, start, i);
        }
    }
    out
}

/// Where a quoted piece ends (past the closing quote; doubled quotes are kept inside).
fn quoted_end(text: &str, start: usize, q: char, backslash: bool) -> usize {
    let b = text.as_bytes();
    let qb = q as u8;
    let mut i = start + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == qb {
            if i + 1 < b.len() && b[i + 1] == qb {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    b.len()
}

fn dollar_tag(s: &str) -> Option<&str> {
    let rest = &s[1..];
    let end = rest.find('$')?;
    let tag = &rest[..end];
    if tag.chars().all(|c| c.is_alphanumeric() || c == '_') && !tag.starts_with(|c: char| c.is_ascii_digit()) { Some(&s[..end + 2]) } else { None }
}

/// A statement's place in the text: start..end is the statement without the ;, upto includes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub upto: usize,
}

/// The statements, split at the semicolons that aren't inside quotes, comments or bodies.
pub fn statements(text: &str, e: Engine) -> Vec<Span> {
    let mut out = Vec::new();
    let mut first: Option<usize> = None;
    let mut last = 0;
    for t in tokens(text, e) {
        match t.kind {
            Kind::Space | Kind::Comment if first.is_none() => {}
            Kind::Punct if &text[t.start..t.end] == ";" => {
                if let Some(s) = first.take() {
                    out.push(Span { start: s, end: last, upto: t.end });
                }
            }
            Kind::Space | Kind::Comment => {}
            _ => {
                first.get_or_insert(t.start);
                last = t.end;
            }
        }
    }
    if let Some(s) = first {
        out.push(Span { start: s, end: last, upto: last });
    }
    out
}

/// The statement ctrl+e runs: the one the cursor is in; after a statement (on its line, or before a blank line),
/// that one; otherwise the next.
pub fn statement_at(text: &str, e: Engine, at: usize) -> Option<Span> {
    let all = statements(text, e);
    let mut prev: Option<Span> = None;
    for s in &all {
        if at >= s.start && at <= s.upto {
            return Some(*s);
        }
        if s.start > at {
            if let Some(p) = prev {
                let gap = &text[p.upto..at];
                if !gap.contains("\n\n") && !gap.contains("\n \n") {
                    return Some(p);
                }
            }
            return Some(*s);
        }
        prev = Some(*s);
    }
    prev
}

/// The words of a statement that matter, upper case, outside parentheses.
fn top_words(sql: &str, e: Engine) -> Vec<(String, Kind, usize)> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for t in tokens(sql, e) {
        let s = &sql[t.start..t.end];
        match t.kind {
            Kind::Punct if s == "(" => depth += 1,
            Kind::Punct if s == ")" => depth -= 1,
            Kind::Keyword | Kind::Ident | Kind::Quoted if depth == 0 => out.push((s.to_string(), t.kind, t.start)),
            Kind::Punct if depth == 0 && s == "." => out.push((".".into(), Kind::Punct, t.start)),
            _ => {}
        }
    }
    out
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"') || t.starts_with('`') && t.ends_with('`')) && t.len() >= 2 {
        let q = &t[..1];
        return t[1..t.len() - 1].replace(&format!("{q}{q}"), q);
    }
    t.to_string()
}

/// What a statement would destroy, to ask before running it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Danger {
    /// UPDATE or DELETE on every row.
    Everything { verb: String, table: String },
    /// DROP TABLE, DROP VIEW, TRUNCATE…: can't be undone.
    Drop { what: String, name: String },
    /// DROP DATABASE / SCHEMA: almost everything; asks to type the name.
    Whole { what: String, name: String },
}

pub fn danger(sql: &str, e: Engine) -> Option<Danger> {
    let w = top_words(sql, e);
    let up: Vec<String> = w.iter().map(|x| x.0.to_ascii_uppercase()).collect();
    let name_after = |i: usize| -> String {
        let mut j = i;
        while j < up.len() && (up[j] == "IF" || up[j] == "EXISTS" || up[j] == "ONLY" || up[j] == "TABLE" || up[j] == "FROM") {
            j += 1;
        }
        let mut name = w.get(j).map(|x| unquote(&x.0)).unwrap_or_default();
        if w.get(j + 1).is_some_and(|x| x.0 == ".") {
            name = w.get(j + 2).map(|x| unquote(&x.0)).unwrap_or(name);
        }
        name
    };
    match up.first().map(String::as_str)? {
        "UPDATE" | "DELETE" if !up.contains(&"WHERE".to_string()) => {
            let verb = up[0].clone();
            Some(Danger::Everything { table: name_after(1), verb })
        }
        "TRUNCATE" => Some(Danger::Drop { what: "TRUNCATE".into(), name: name_after(1) }),
        "DROP" => {
            let what = up.get(1).cloned().unwrap_or_default();
            let name = name_after(2);
            if what == "DATABASE" || what == "SCHEMA" { Some(Danger::Whole { what, name }) } else { Some(Danger::Drop { what: format!("DROP {what}"), name }) }
        }
        _ => None,
    }
}

/// Whether a statement would take a read-only session back to writing: SET … READ WRITE, changing
/// default_transaction_read_only, RESET ALL, DISCARD ALL. A read-only connection refuses these, so its protection
/// can't be switched off from the editor by accident.
pub fn undoes_read_only(sql: &str, e: Engine) -> bool {
    let words: Vec<String> = tokens(sql, e)
        .into_iter()
        .filter(|t| matches!(t.kind, Kind::Keyword | Kind::Ident))
        .map(|t| sql[t.start..t.end].to_ascii_uppercase())
        .collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    let pair = |a: &str, b: &str| words.windows(2).any(|p| p[0] == a && p[1] == b);
    pair("READ", "WRITE")
        || has("DEFAULT_TRANSACTION_READ_ONLY")
        || has("TRANSACTION_READ_ONLY")
        || has("TX_READ_ONLY")
        || (words.first().is_some_and(|w| w == "RESET" || w == "DISCARD") && (has("ALL") || has("SESSION")))
}

/// Statements that carry a password (CREATE USER … PASSWORD, ALTER USER … IDENTIFIED BY): kept out of the history.
pub fn mentions_password(sql: &str) -> bool {
    let up = sql.to_ascii_uppercase();
    up.contains("PASSWORD") || up.contains("IDENTIFIED")
}

/// What a statement does to a transaction you opened yourself.
#[derive(Debug, PartialEq, Eq)]
pub enum Tx {
    Opens,
    Closes,
    Nothing,
}

pub fn transaction(sql: &str, e: Engine) -> Tx {
    let w = top_words(sql, e);
    let up: Vec<String> = w.iter().take(3).map(|x| x.0.to_ascii_uppercase()).collect();
    match up.first().map(String::as_str) {
        Some("BEGIN") if up.get(1).is_none_or(|x| x == "TRANSACTION" || x == "WORK") => Tx::Opens,
        Some("START") if up.get(1).is_some_and(|x| x == "TRANSACTION") => Tx::Opens,
        Some("COMMIT") | Some("END") => Tx::Closes,
        Some("ROLLBACK") if !up.contains(&"TO".to_string()) => Tx::Closes,
        _ => Tx::Nothing,
    }
}

// ---- completion --------------------------------------------------------- //

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Tables,
    Columns,
    Any,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// What's typed of the word, and where it starts.
    pub prefix: String,
    pub start: usize,
    /// The name before the dot: a table, an alias or a schema.
    pub qualifier: Option<String>,
    pub want: Want,
    /// The tables the statement names, with their aliases.
    pub tables: Vec<(String, Option<String>)>,
}

const TABLE_WORDS: [&str; 6] = ["FROM", "JOIN", "UPDATE", "INTO", "TABLE", "DESCRIBE"];

/// What the cursor at `at` is typing and what fits there.
pub fn completion(text: &str, e: Engine, at: usize) -> Option<Completion> {
    let span = statement_at(text, e, at).unwrap_or(Span { start: 0, end: text.len(), upto: text.len() });
    let from = span.start.min(at);
    let sql = &text[from..at.max(from)];
    let toks = tokens(sql, e);
    // inside a string or a comment: nothing to suggest
    if let Some(t) = toks.last() {
        if matches!(t.kind, Kind::Str | Kind::Comment) && t.end == sql.len() {
            return None;
        }
    }
    let mut k = toks.len();
    let mut prefix_start = sql.len();
    if k > 0 && matches!(toks[k - 1].kind, Kind::Ident | Kind::Keyword) && toks[k - 1].end == sql.len() {
        k -= 1;
        prefix_start = toks[k].start;
    }
    let prefix = sql[prefix_start..].to_string();
    let mut qualifier = None;
    if k > 0 && &sql[toks[k - 1].start..toks[k - 1].end] == "." {
        if k > 1 && matches!(toks[k - 2].kind, Kind::Ident | Kind::Quoted | Kind::Keyword) {
            qualifier = Some(unquote(&sql[toks[k - 2].start..toks[k - 2].end]));
        }
        k = k.saturating_sub(2);
    }
    let prev = toks[..k].iter().rev().find(|t| !matches!(t.kind, Kind::Space | Kind::Comment)).map(|t| sql[t.start..t.end].to_ascii_uppercase());
    let want = if qualifier.is_some() {
        Want::Columns
    } else {
        match prev.as_deref() {
            Some(w) if TABLE_WORDS.contains(&w) => Want::Tables,
            Some("SELECT" | "WHERE" | "AND" | "OR" | "ON" | "BY" | "SET" | "HAVING" | "," | "(" | "=" | "<" | ">" | "NOT") => Want::Columns,
            _ => Want::Any,
        }
    };
    let whole = &text[span.start..span.upto.max(span.start)];
    Some(Completion { prefix, start: from + prefix_start, qualifier, want, tables: named_tables(whole, e) })
}

/// The tables a statement names after FROM, JOIN, UPDATE, INTO, with their aliases.
pub fn named_tables(sql: &str, e: Engine) -> Vec<(String, Option<String>)> {
    let w = top_words(sql, e);
    let mut out = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let up = w[i].0.to_ascii_uppercase();
        if TABLE_WORDS.contains(&up.as_str()) && i + 1 < w.len() && w[i + 1].1 != Kind::Keyword {
            let mut j = i + 1;
            let mut name = unquote(&w[j].0);
            if w.get(j + 1).is_some_and(|x| x.0 == ".") && j + 2 < w.len() {
                name = unquote(&w[j + 2].0);
                j += 2;
            }
            let mut alias = None;
            let mut a = j + 1;
            if w.get(a).is_some_and(|x| x.0.eq_ignore_ascii_case("AS")) {
                a += 1;
            }
            if let Some(x) = w.get(a) {
                if x.1 != Kind::Keyword && x.0 != "." {
                    alias = Some(unquote(&x.0));
                }
            }
            out.push((name, alias));
            i = j;
        }
        i += 1;
    }
    out
}

// ---- formatting --------------------------------------------------------- //

const BREAK_BEFORE: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "VALUES",
    "SET",
    "RETURNING",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "FULL",
    "CROSS",
    "WINDOW",
];

/// Lays SQL out: keywords in capitals, each clause on its own line, AND/OR and the selected columns indented.
/// Strings, quoted names and comments stay as they were.
pub fn format(text: &str, e: Engine) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    let mut clause = String::new();
    let mut prev_word = String::new();
    let mut pending_space = false;
    let push_space = |out: &mut String, pending: &mut bool| {
        if *pending && !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') && !out.ends_with('(') {
            out.push(' ');
        }
        *pending = false;
    };
    for t in tokens(text, e) {
        let s = &text[t.start..t.end];
        match t.kind {
            Kind::Space => {
                pending_space = true;
                continue;
            }
            Kind::Comment => {
                push_space(&mut out, &mut pending_space);
                out.push_str(s);
                if s.starts_with("--") || s.starts_with('#') {
                    out.push('\n');
                }
                continue;
            }
            Kind::Keyword => {
                let up = s.to_ascii_uppercase();
                let joins_prev = matches!(prev_word.as_str(), "LEFT" | "RIGHT" | "INNER" | "FULL" | "CROSS" | "OUTER" | "NATURAL")
                    || (up == "BY" && matches!(prev_word.as_str(), "GROUP" | "ORDER" | "PARTITION"));
                if depth == 0 && BREAK_BEFORE.contains(&up.as_str()) && !joins_prev && !out.is_empty() {
                    trim_end_spaces(&mut out);
                    out.push('\n');
                    pending_space = false;
                } else if depth == 0 && (up == "AND" || up == "OR") && clause != "BETWEEN" {
                    trim_end_spaces(&mut out);
                    out.push_str("\n  ");
                    pending_space = false;
                } else {
                    push_space(&mut out, &mut pending_space);
                }
                out.push_str(&up);
                if depth == 0 && matches!(up.as_str(), "SELECT" | "FROM" | "WHERE" | "SET" | "VALUES" | "GROUP" | "ORDER" | "HAVING") {
                    clause = up.clone();
                }
                if up == "BETWEEN" {
                    clause = "BETWEEN".into();
                } else if clause == "BETWEEN" && up == "AND" {
                    clause = "WHERE".into();
                }
                prev_word = up;
                continue;
            }
            Kind::Punct => match s {
                "," => {
                    out.push(',');
                    if depth == 0 && (clause == "SELECT" || clause == "SET") {
                        out.push_str("\n ");
                    }
                    pending_space = true;
                }
                "(" => {
                    push_space(&mut out, &mut pending_space);
                    depth += 1;
                    out.push('(');
                }
                ")" => {
                    depth -= 1;
                    trim_end_spaces(&mut out);
                    out.push(')');
                }
                ";" => {
                    trim_end_spaces(&mut out);
                    out.push_str(";\n\n");
                    depth = 0;
                    clause.clear();
                    pending_space = false;
                }
                "." => {
                    trim_end_spaces(&mut out);
                    out.push('.');
                    pending_space = false;
                }
                _ => {
                    push_space(&mut out, &mut pending_space);
                    out.push_str(s);
                }
            },
            _ => {
                if !out.ends_with('.') {
                    push_space(&mut out, &mut pending_space);
                }
                out.push_str(s);
            }
        }
        prev_word.clear();
    }
    let mut r = out.trim_end().to_string();
    r.push('\n');
    // SELECT's first column goes on its own line when there are several
    r.replace("SELECT ", "SELECT\n  ").replace(",\n ", ",\n  ").replace("\n\n\n", "\n\n").trim_start().to_string()
}

fn trim_end_spaces(s: &mut String) {
    while s.ends_with(' ') {
        s.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: Engine = Engine::Postgres;
    const M: Engine = Engine::Mysql;


    #[test]
    fn what_can_run_again() {
        assert!(rerunnable("select * from t where a = 'insert'", P));
        assert!(rerunnable("-- hola\nWITH x AS (select 1) select * from x", P));
        assert!(!rerunnable("with x as (delete from t returning *) select * from x", P));
        assert!(!rerunnable("select * into copia from t", P));
        assert!(!rerunnable("update t set a = 1 returning *", P));
        assert!(!rerunnable("select 1; delete from t", P));
    }

    #[test]
    fn keywords_are_sorted() {
        let mut k = KEYWORDS.to_vec();
        k.sort();
        assert_eq!(k, KEYWORDS);
    }

    #[test]
    fn splits_at_real_semicolons() {
        let t = "select ';' as a; -- uno; dos\nselect $$ ; $$; select \"x;y\" from t";
        let s: Vec<&str> = statements(t, P).iter().map(|s| &t[s.start..s.end]).collect();
        assert_eq!(s, ["select ';' as a", "select $$ ; $$", "select \"x;y\" from t"]);
        let m = "select 'it\\'s; fine'; select `a;b`";
        let s: Vec<&str> = statements(m, M).iter().map(|s| &m[s.start..s.end]).collect();
        assert_eq!(s, ["select 'it\\'s; fine'", "select `a;b`"]);
    }

    #[test]
    fn the_statement_under_the_cursor() {
        let t = "select 1;\nselect 2;\n\n\nselect 3";
        let at = |i: usize| statement_at(t, P, i).map(|s| &t[s.start..s.end]);
        assert_eq!(at(3), Some("select 1"));
        assert_eq!(at(9), Some("select 1"), "just after the semicolon");
        assert_eq!(at(14), Some("select 2"));
        assert_eq!(at(21), Some("select 3"), "after a blank line, the next one");
        assert_eq!(at(t.len()), Some("select 3"));
    }

    #[test]
    fn what_is_dangerous() {
        assert_eq!(danger("update clientes set nombre = 'x'", P), Some(Danger::Everything { verb: "UPDATE".into(), table: "clientes".into() }));
        assert_eq!(danger("DELETE FROM public.\"Pedidos\"", P), Some(Danger::Everything { verb: "DELETE".into(), table: "Pedidos".into() }));
        assert_eq!(danger("delete from t where id in (select id from u)", P), None);
        assert_eq!(
            danger("update t set a = (select 1 where true)", P),
            Some(Danger::Everything { verb: "UPDATE".into(), table: "t".into() }),
            "a WHERE inside parentheses doesn't count"
        );
        assert_eq!(danger("drop table if exists t", P), Some(Danger::Drop { what: "DROP TABLE".into(), name: "t".into() }));
        assert_eq!(danger("drop database tienda", M), Some(Danger::Whole { what: "DATABASE".into(), name: "tienda".into() }));
        assert_eq!(danger("truncate table t", M), Some(Danger::Drop { what: "TRUNCATE".into(), name: "t".into() }));
        assert_eq!(danger("select * from t", P), None);
    }

    #[test]
    fn what_would_undo_read_only() {
        assert!(undoes_read_only("SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE", P));
        assert!(undoes_read_only("set default_transaction_read_only = off", P));
        assert!(undoes_read_only("BEGIN READ WRITE", P));
        assert!(undoes_read_only("reset all", P));
        assert!(undoes_read_only("SET SESSION TRANSACTION READ WRITE", M));
        assert!(undoes_read_only("set session tx_read_only = 0", M));
        assert!(!undoes_read_only("select 'read write' as texto", P), "inside a string it's text");
        assert!(!undoes_read_only("select * from t where read = 1", P));
        assert!(mentions_password("ALTER USER app IDENTIFIED BY 'x'") && mentions_password("create role r password 'x'"));
    }

    #[test]
    fn transactions_you_open() {
        assert_eq!(transaction("begin", P), Tx::Opens);
        assert_eq!(transaction("START TRANSACTION", M), Tx::Opens);
        assert_eq!(transaction("commit", P), Tx::Closes);
        assert_eq!(transaction("rollback to savepoint a", P), Tx::Nothing);
        assert_eq!(transaction("rollback", P), Tx::Closes);
    }

    #[test]
    fn what_to_suggest() {
        let t = "select * from cli";
        let c = completion(t, P, t.len()).unwrap();
        assert_eq!((c.prefix.as_str(), c.want), ("cli", Want::Tables));
        let t = "select p. from pedidos p join clientes c on c.id = p.cliente_id";
        let c = completion(t, P, 9).unwrap();
        assert_eq!((c.prefix.as_str(), c.qualifier.as_deref(), c.want), ("", Some("p"), Want::Columns));
        assert_eq!(c.tables, vec![("pedidos".into(), Some("p".into())), ("clientes".into(), Some("c".into()))]);
        let t = "select nom from clientes where ";
        let c = completion(t, P, 10).unwrap();
        assert_eq!((c.prefix.as_str(), c.want), ("nom", Want::Columns));
        assert!(completion("select 'abc", P, 11).is_none(), "nothing inside a string");
    }

    #[test]
    fn formats_clauses_on_their_lines() {
        let f = format(
            "select id, nombre from clientes c left join pedidos p on p.cliente_id = c.id where c.ciudad = 'Lima' and p.total > 10 order by nombre limit 5",
            P,
        );
        assert_eq!(
            f,
            "SELECT\n  id,\n  nombre\nFROM clientes c\nLEFT JOIN pedidos p ON p.cliente_id = c.id\nWHERE c.ciudad = 'Lima'\n  AND p.total > 10\nORDER BY nombre\nLIMIT 5\n"
        );
        assert_eq!(format("select count(*) from t where a between 1 and 2", P), "SELECT\n  COUNT(*)\nFROM t\nWHERE a BETWEEN 1 AND 2\n");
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

/// Running it again only reads: a SELECT (or SHOW, VALUES, TABLE) with nothing that writes inside, as an
/// INSERT in a WITH or a SELECT … INTO a new table.
pub fn rerunnable(sql: &str, e: Engine) -> bool {
    if !matches!(verb(sql).as_str(), "SELECT" | "WITH" | "SHOW" | "VALUES" | "TABLE" | "DESCRIBE" | "DESC") {
        return false;
    }
    if statements(sql, e).len() > 1 {
        return false;
    }
    !tokens(sql, e).iter().any(|t| {
        matches!(t.kind, Kind::Keyword | Kind::Ident)
            && matches!(sql[t.start..t.end].to_uppercase().as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "INTO" | "CALL" | "LOCK" | "TRUNCATE")
    })
}

/// Statements that change the shape of the database (the tree reloads after them).
pub fn changes_schema(sql: &str) -> bool {
    matches!(verb(sql).as_str(), "CREATE" | "DROP" | "ALTER" | "RENAME")
}
