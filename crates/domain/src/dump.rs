//! A dump: rows written to a file in the background, from a table (all its rows, with its filter and order), a
//! query's result, or a whole database (its structure and data, as SQL that rebuilds it in an empty one).
//!
//! What's here is pure: what's asked for, how rows become text a batch at a time (so a table of millions never has
//! to fit in memory), the pieces of a database's script, and how far along a dump is. The infrastructure crate reads
//! the database and writes the file.

use crate::catalog::TableRef;
use crate::connection::Engine;
use crate::export::Format;
use crate::results::Row;

/// What's dumped.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Every row of a table, with the filter and order on screen.
    Table { table: TableRef, filter: String, order: Option<(String, bool)>, pk: Vec<String> },
    /// A query, run again on its own connection to bring every row. `schema`: the one the editor uses.
    Query { sql: String, schema: Option<String> },
    /// Rows already here (a query's whole result, or one that changes data and can't be run again).
    Rows { columns: Vec<String>, rows: Vec<Row> },
    /// Structure and data of these schemas (PostgreSQL), or of this database (MySQL).
    Database { name: String, schemas: Vec<String> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub source: Source,
    /// A database is always SQL.
    pub format: Format,
    pub file: String,
    /// What it is, in a few words: "clientes", "Consulta 2", "tienda".
    pub label: String,
}

impl Spec {
    pub fn what(&self) -> String {
        match &self.source {
            Source::Database { .. } => "SQL completo".into(),
            _ => self.format.label().into(),
        }
    }
}

/// How a dump goes, as the infrastructure tells it.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// A step before the rows ("contando filas…").
    Stage(String),
    Progress(Progress),
    /// Written in full. `notes`: what couldn't go in (a table without permission to read it).
    Done { rows: u64, bytes: u64, notes: Vec<String> },
    /// Nothing was left: the half-written file was removed.
    Failed(String),
    Stopped,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub rows: u64,
    pub bytes: u64,
    /// The rows there are (exact for a table, the database's estimate for a whole one), when known.
    pub total: Option<u64>,
    /// In a whole database: the table being written, its number and how many there are.
    pub table: Option<(usize, usize, String)>,
}

impl Progress {
    /// How far along, from 0 to 1, when it can be told. By rows when their total is known (it never says 100 %
    /// before the end: an estimate can fall short); otherwise by tables.
    pub fn fraction(&self) -> Option<f64> {
        if let Some(t) = self.total.filter(|t| *t > 0) {
            return Some((self.rows as f64 / t as f64).min(0.99));
        }
        if let Some((i, n, _)) = &self.table
            && *n > 0
        {
            return Some(((*i as f64 - 1.0).max(0.0) / *n as f64).min(0.99));
        }
        if self.total == Some(0) { Some(0.99) } else { None }
    }
}

// ---- rows as text, a batch at a time --------------------------------------- //

/// Writes rows in a format a batch at a time: begin, rows (as often as needed), end. Binary columns come as hex
/// (without 0x) and are written as X'…' in SQL, 0x… elsewhere.
pub struct RowWriter {
    format: Format,
    engine: Engine,
    table: String,
    columns: Vec<String>,
    binary: Vec<bool>,
    keep: Vec<bool>,
    /// Rows per INSERT: 1 as the clipboard's export, more in a database's dump (it restores much faster).
    batch: usize,
    /// INSERT … OVERRIDING SYSTEM VALUE: PostgreSQL's identity columns that only take values that way.
    overriding: bool,
    written: u64,
}

impl RowWriter {
    pub fn new(format: Format, engine: Engine, table: &str, columns: Vec<String>, binary: Vec<bool>) -> RowWriter {
        let n = columns.len();
        RowWriter {
            format,
            engine,
            table: table.into(),
            columns,
            binary: if binary.len() == n { binary } else { vec![false; n] },
            keep: vec![true; n],
            batch: 1,
            overriding: false,
            written: 0,
        }
    }

    /// Leaves out these columns (the generated ones, in an INSERT).
    pub fn skip(mut self, names: &[String]) -> RowWriter {
        self.keep = self.columns.iter().map(|c| !names.contains(c)).collect();
        self
    }

    pub fn batch(mut self, n: usize) -> RowWriter {
        self.batch = n.max(1);
        self
    }

    pub fn overriding(mut self, yes: bool) -> RowWriter {
        self.overriding = yes;
        self
    }

    fn kept<'a, T>(&'a self, xs: &'a [T]) -> impl Iterator<Item = (usize, &'a T)> + 'a {
        xs.iter().enumerate().filter(|(i, _)| self.keep.get(*i).copied().unwrap_or(true))
    }

    pub fn begin(&self) -> String {
        let cols: Vec<&String> = self.kept(&self.columns).map(|x| x.1).collect();
        match self.format {
            Format::Csv => cols.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",") + "\n",
            Format::Json => "[".into(),
            Format::Insert => String::new(),
            Format::Markdown => {
                let cell = |s: &str| md_cell(s);
                format!("| {} |\n|{}|\n", cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | "), cols.iter().map(|_| "---").collect::<Vec<_>>().join("|"))
            }
        }
    }

    pub fn rows(&mut self, rows: &[Row]) -> String {
        let mut out = String::new();
        match self.format {
            Format::Csv => {
                for r in rows {
                    out += &self.kept(r).map(|(i, v)| v.as_deref().map(|s| csv_cell(&self.shown(i, s))).unwrap_or_default()).collect::<Vec<_>>().join(",");
                    out.push('\n');
                }
            }
            Format::Json => {
                // written by hand so the keys keep the columns' order
                let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
                for r in rows {
                    let fields: Vec<String> = self
                        .kept(r)
                        .map(|(i, v)| format!("    {}: {}", q(self.columns.get(i).map(String::as_str).unwrap_or("")), v.as_deref().map(|s| q(&self.shown(i, s))).unwrap_or_else(|| "null".into())))
                        .collect();
                    out += if self.written == 0 && out.is_empty() { "\n  " } else { ",\n  " };
                    out += &format!("{{\n{}\n  }}", fields.join(",\n"));
                    self.written += 1;
                }
                return out;
            }
            Format::Insert => {
                let names = self.kept(&self.columns).map(|(_, c)| self.engine.quote(c)).collect::<Vec<_>>().join(", ");
                let over = if self.overriding { " OVERRIDING SYSTEM VALUE" } else { "" };
                for chunk in rows.chunks(self.batch) {
                    let vals: Vec<String> = chunk.iter().map(|r| format!("({})", self.kept(r).map(|(i, v)| self.sql_value(i, v)).collect::<Vec<_>>().join(", "))).collect();
                    if self.batch == 1 {
                        out += &format!("INSERT INTO {} ({names}){over} VALUES {};\n", self.table, vals[0]);
                    } else {
                        out += &format!("INSERT INTO {} ({names}){over} VALUES\n  {};\n", self.table, vals.join(",\n  "));
                    }
                }
            }
            Format::Markdown => {
                for r in rows {
                    out += &format!("| {} |\n", self.kept(r).map(|(i, v)| v.as_deref().map(|s| md_cell(&self.shown(i, s))).unwrap_or_else(|| "NULL".into())).collect::<Vec<_>>().join(" | "));
                }
            }
        }
        self.written += rows.len() as u64;
        out
    }

    pub fn end(&self) -> String {
        match self.format {
            Format::Json if self.written == 0 => "]\n".into(),
            Format::Json => "\n]\n".into(),
            _ => String::new(),
        }
    }

    fn binary(&self, i: usize) -> bool {
        self.binary.get(i).copied().unwrap_or(false)
    }

    fn shown(&self, i: usize, s: &str) -> String {
        if self.binary(i) { format!("0x{s}") } else { s.to_string() }
    }

    /// A value in an INSERT. Whole numbers in their plain form go as numbers; everything else quoted, which every
    /// engine turns into the column's type. (A number-looking text such as 1e5, 007 or NaN must stay as it is.)
    fn sql_value(&self, i: usize, v: &Option<String>) -> String {
        match v {
            None => "NULL".into(),
            Some(s) if self.binary(i) => format!("X'{s}'"),
            Some(s) if plain_integer(s) => s.clone(),
            Some(s) => self.engine.literal(s),
        }
    }
}

/// -?[1-9][0-9]* or 0, short enough for any integer column: written the same way it reads back.
pub fn plain_integer(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    if d.is_empty() || d.len() > 18 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    d == "0" && !s.starts_with('-') || !d.starts_with('0')
}

pub fn csv_cell(s: &str) -> String {
    // a spreadsheet would run =, +, -, @ as a formula: a quote in front keeps it text
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) && s.parse::<f64>().is_err() { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

// ---- a whole database as SQL ----------------------------------------------- //

/// The table's name in the script. In MySQL without the database, so it restores into whichever one is in use.
pub fn script_name(e: Engine, t: &TableRef) -> String {
    match e {
        Engine::Postgres => e.table(t),
        _ => e.quote(&t.name),
    }
}

/// The script's first lines: what it is and the settings it needs to read back the same.
pub fn preamble(e: Engine, name: &str, when: &str, tables: usize) -> String {
    let mut s = format!(
        "-- Dump de {name} hecho por tblr el {when}\n\
         -- {tables} tablas y vistas con su estructura y sus datos. Se restaura en una base vacía.\n\
         -- No incluye funciones, procedimientos, triggers ni permisos.\n\n"
    );
    match e {
        Engine::Postgres => s += "SET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\nSET check_function_bodies = false;\n\n",
        Engine::Mysql => s += "SET NAMES utf8mb4;\nSET FOREIGN_KEY_CHECKS = 0;\nSET UNIQUE_CHECKS = 0;\nSET SQL_MODE = 'NO_AUTO_VALUE_ON_ZERO';\n\n",
        Engine::Demo => s += "PRAGMA foreign_keys = OFF;\nBEGIN;\n\n",
    }
    s
}

pub fn epilogue(e: Engine) -> String {
    match e {
        Engine::Postgres => String::new(),
        Engine::Mysql => "SET FOREIGN_KEY_CHECKS = 1;\nSET UNIQUE_CHECKS = 1;\n".into(),
        Engine::Demo => "COMMIT;\nPRAGMA foreign_keys = ON;\n".into(),
    }
}

pub fn section(title: &str) -> String {
    format!("\n-- {}\n-- {title}\n\n", "-".repeat(60))
}

/// A CREATE as a statement: ends in exactly one ;.
pub fn statement(ddl: &str) -> String {
    let t = ddl.trim().trim_end_matches(';').trim_end();
    format!("{t};\n")
}

/// PostgreSQL's CREATE TABLE without its foreign keys, and those apart: they're added once every table and its rows
/// are in, so the order of the tables doesn't matter (as pg_dump does).
pub fn split_foreign_keys(ddl: &str) -> (String, Vec<String>) {
    let mut fks = Vec::new();
    let mut lines: Vec<&str> = Vec::new();
    for l in ddl.lines() {
        let t = l.trim();
        if t.starts_with("CONSTRAINT ") && t.contains(" FOREIGN KEY ") {
            fks.push(t.trim_end_matches(',').to_string());
        } else {
            lines.push(l);
        }
    }
    // the line before ");" may have kept a comma that now has nothing after it
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    for i in 0..out.len() {
        if out[i].trim_start().starts_with(')') && i > 0 {
            let prev = out[i - 1].trim_end().to_string();
            if let Some(p) = prev.strip_suffix(',') {
                out[i - 1] = p.to_string();
            }
        }
    }
    (out.join("\n"), fks)
}

/// MySQL's CREATE VIEW without DEFINER=…: restoring it as another user would need SUPER.
pub fn without_definer(ddl: &str) -> String {
    let Some(at) = ddl.find("DEFINER=") else { return ddl.to_string() };
    let rest = &ddl[at + "DEFINER=".len()..];
    // DEFINER=`user`@`host` — two quoted names and an @
    let mut quotes = 0;
    let mut end = rest.len();
    for (i, c) in rest.char_indices() {
        if c == '`' {
            quotes += 1;
            if quotes == 4 {
                end = i + 1;
                break;
            }
        } else if quotes % 2 == 0 && c == ' ' {
            end = i;
            break;
        }
    }
    let after = rest[end..].trim_start();
    format!("{}{}", &ddl[..at], after)
}

/// Views in an order where each comes after the views it reads from (by their names in its text); those that read
/// from each other in a circle stay in their order, at the end.
pub fn order_views(views: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut left = views;
    let mut out: Vec<(String, String)> = Vec::new();
    while !left.is_empty() {
        let names: Vec<String> = left.iter().map(|v| v.0.clone()).collect();
        let ready: Vec<usize> = (0..left.len()).filter(|&i| !names.iter().enumerate().any(|(j, n)| j != i && mentions(&left[i].1, n))).collect();
        if ready.is_empty() {
            out.append(&mut left);
            break;
        }
        let mut taken: Vec<(String, String)> = ready.iter().rev().map(|&i| left.remove(i)).collect();
        taken.reverse();
        out.append(&mut taken);
    }
    out
}

/// The text names this view (as a whole word, quoted or not, after the definition starts).
fn mentions(ddl: &str, name: &str) -> bool {
    let body = ddl.find(" AS").map(|i| &ddl[i..]).unwrap_or(ddl);
    let lower = body.to_lowercase();
    let n = name.to_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(&n) {
        let a = from + i;
        let b = a + n.len();
        let before = lower[..a].chars().next_back();
        let after = lower[b..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if edge(before) && edge(after) {
            return true;
        }
        from = b;
    }
    false
}

/// How a table's rows go in an INSERT: without the columns the database computes (they take no value), and with
/// OVERRIDING SYSTEM VALUE when an identity column only takes values that way (PostgreSQL).
pub fn insert_shape(columns: &[crate::catalog::ColumnInfo]) -> (Vec<String>, bool) {
    let skip = columns.iter().filter(|c| c.generated && !c.data_type.contains("AS IDENTITY")).map(|c| c.name.clone()).collect();
    let overriding = columns.iter().any(|c| c.data_type.contains("GENERATED ALWAYS AS IDENTITY"));
    (skip, overriding)
}

// ---- words ------------------------------------------------------------------ //

/// 3,2 MB; 812 KB; 640 B.
pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    let (v, unit) = if b >= 1e9 {
        (b / 1e9, "GB")
    } else if b >= 1e6 {
        (b / 1e6, "MB")
    } else if b >= 1e3 {
        (b / 1e3, "KB")
    } else {
        return format!("{bytes} B");
    };
    let s = if v < 10.0 { format!("{v:.1}") } else { format!("{v:.0}") };
    format!("{} {unit}", s.replace('.', ","))
}

/// 45 s; 3 min 20 s; 1 h 5 min.
pub fn duration(secs: u64) -> String {
    match secs {
        0 => "menos de 1 s".into(),
        1..60 => format!("{secs} s"),
        60..3600 if secs.is_multiple_of(60) => format!("{} min", secs / 60),
        60..3600 => format!("{} min {} s", secs / 60, secs % 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

/// How long is left, from what's done and how long it took: only once it can be told with some sense.
pub fn remaining(fraction: f64, elapsed_secs: f64) -> Option<u64> {
    if fraction < 0.02 || elapsed_secs < 2.0 {
        return None;
    }
    Some((elapsed_secs * (1.0 - fraction) / fraction).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> (Vec<String>, Vec<Row>) {
        (
            vec!["id".into(), "nombre".into(), "nota".into()],
            vec![vec![Some("1".into()), Some("Ana, la \"jefa\"".into()), None], vec![Some("2".into()), Some("=1+1".into()), Some("1e5".into())]],
        )
    }

    fn all(w: &mut RowWriter, r: &[Row]) -> String {
        let mut s = w.begin();
        for one in r.chunks(1) {
            s += &w.rows(one); // a batch at a time ends the same as all at once
        }
        s + &w.end()
    }

    #[test]
    fn formats_a_batch_at_a_time() {
        let (c, r) = rows();
        let csv = all(&mut RowWriter::new(Format::Csv, Engine::Postgres, "t", c.clone(), vec![]), &r);
        assert_eq!(csv, "id,nombre,nota\n1,\"Ana, la \"\"jefa\"\"\",\n2,'=1+1,1e5\n");
        let json = all(&mut RowWriter::new(Format::Json, Engine::Postgres, "t", c.clone(), vec![]), &r);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v[1]["nota"], "1e5");
        assert_eq!(v[0]["nota"], serde_json::Value::Null);
        let zeta = all(&mut RowWriter::new(Format::Json, Engine::Postgres, "t", vec!["z".into(), "a".into()], vec![]), &[vec![Some("1".into()), None]]);
        assert!(zeta.find("\"z\"").unwrap() < zeta.find("\"a\"").unwrap(), "the columns' order, not the alphabet's: {zeta}");
        let empty = all(&mut RowWriter::new(Format::Json, Engine::Postgres, "t", c.clone(), vec![]), &[]);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty).unwrap(), serde_json::json!([]));
        let md = all(&mut RowWriter::new(Format::Markdown, Engine::Postgres, "t", c.clone(), vec![]), &r);
        assert_eq!(md.lines().count(), 4);
    }

    #[test]
    fn inserts_keep_every_value_as_it_was() {
        let (c, r) = rows();
        let one = all(&mut RowWriter::new(Format::Insert, Engine::Mysql, "`t`", c.clone(), vec![]), &r);
        assert_eq!(one.lines().next().unwrap(), "INSERT INTO `t` (`id`, `nombre`, `nota`) VALUES (1, 'Ana, la \"jefa\"', NULL);");
        assert!(one.contains("'1e5'"), "a number-looking text stays text: {one}");
        let mut w = RowWriter::new(Format::Insert, Engine::Postgres, "t", c.clone(), vec![]).batch(100).skip(&["nota".into()]).overriding(true);
        let many = w.rows(&r);
        assert_eq!(many, "INSERT INTO t (\"id\", \"nombre\") OVERRIDING SYSTEM VALUE VALUES\n  (1, 'Ana, la \"jefa\"'),\n  (2, '=1+1');\n");
        let mut b = RowWriter::new(Format::Insert, Engine::Mysql, "`b`", vec!["x".into()], vec![true]);
        assert_eq!(b.rows(&[vec![Some("00FF".into())]]), "INSERT INTO `b` (`x`) VALUES (X'00FF');\n");
        for (s, plain) in [("0", true), ("-12", true), ("007", false), ("-0", false), ("1e5", false), ("NaN", false), ("inf", false), ("1.5", false), ("", false)] {
            assert_eq!(plain_integer(s), plain, "{s}");
        }
    }

    #[test]
    fn script_pieces() {
        let ddl = "CREATE TABLE \"public\".\"pedidos\" (\n  \"id\" integer NOT NULL,\n  \"cliente_id\" integer,\n  CONSTRAINT \"pedidos_pkey\" PRIMARY KEY (id),\n  CONSTRAINT \"pedidos_cliente_fk\" FOREIGN KEY (cliente_id) REFERENCES clientes(id)\n);";
        let (t, fks) = split_foreign_keys(ddl);
        assert!(t.ends_with("PRIMARY KEY (id)\n);"), "{t}");
        assert_eq!(fks, ["CONSTRAINT \"pedidos_cliente_fk\" FOREIGN KEY (cliente_id) REFERENCES clientes(id)"]);
        let v = "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS select 1";
        assert_eq!(without_definer(v), "CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW `v` AS select 1");
        let views = vec![
            ("resumen".to_string(), "CREATE VIEW resumen AS select * from activos".to_string()),
            ("activos".to_string(), "CREATE VIEW activos AS select * from clientes".to_string()),
        ];
        let order: Vec<String> = order_views(views).into_iter().map(|v| v.0).collect();
        assert_eq!(order, ["activos", "resumen"]);
        assert_eq!(statement("CREATE VIEW v AS select 1;\n"), "CREATE VIEW v AS select 1;\n");
        assert_eq!(script_name(Engine::Mysql, &TableRef::new("tienda", "t")), "`t`");
    }

    #[test]
    fn progress_and_words() {
        let p = Progress { rows: 50, total: Some(100), ..Default::default() };
        assert_eq!(p.fraction(), Some(0.5));
        let p = Progress { rows: 500, total: Some(100), ..Default::default() };
        assert_eq!(p.fraction(), Some(0.99), "an estimate that fell short never says it's done");
        let p = Progress { table: Some((3, 4, "x".into())), ..Default::default() };
        assert_eq!(p.fraction(), Some(0.5));
        assert_eq!(Progress::default().fraction(), None);
        assert_eq!(size(3_240_000), "3,2 MB");
        assert_eq!(size(640), "640 B");
        assert_eq!(duration(200), "3 min 20 s");
        assert_eq!(remaining(0.5, 10.0), Some(10));
        assert_eq!(remaining(0.01, 10.0), None);
    }
}
