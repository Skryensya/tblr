//! Taking rows out: CSV (that any spreadsheet opens; what would run as a formula is written as text), JSON, INSERT
//! statements and a Markdown table. To the clipboard or to a file that doesn't exist yet: tblr never overwrites.

use crate::connection::Engine;
use crate::dump::RowWriter;
use crate::results::Row;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
    Insert,
    Markdown,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Csv, Format::Json, Format::Insert, Format::Markdown];
    pub fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Json => "JSON",
            Format::Insert => "INSERT",
            Format::Markdown => "Markdown",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
            Format::Insert => "sql",
            Format::Markdown => "md",
        }
    }
}

pub fn render(f: Format, e: Engine, table: &str, cols: &[String], rows: &[Row]) -> String {
    let mut w = RowWriter::new(f, e, table, cols.to_vec(), Vec::new());
    w.begin() + &w.rows(rows) + &w.end()
}

/// One INSERT per row.
pub fn inserts(e: Engine, table: &str, cols: &[String], rows: &[Row]) -> String {
    render(Format::Insert, e, table, cols, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> (Vec<String>, Vec<Row>) {
        (
            vec!["id".into(), "nombre".into(), "nota".into()],
            vec![vec![Some("1".into()), Some("Ana, la \"jefa\"".into()), None], vec![Some("2".into()), Some("=1+1".into()), Some("007".into())]],
        )
    }

    #[test]
    fn csv_quotes_and_keeps_formulas_as_text() {
        let (c, r) = data();
        assert_eq!(render(Format::Csv, Engine::Postgres, "t", &c, &r), "id,nombre,nota\n1,\"Ana, la \"\"jefa\"\"\",\n2,'=1+1,007\n");
    }

    #[test]
    fn inserts_and_json() {
        let (c, r) = data();
        let s = inserts(Engine::Mysql, "`t`", &c, &r);
        assert_eq!(s.lines().next().unwrap(), "INSERT INTO `t` (`id`, `nombre`, `nota`) VALUES (1, 'Ana, la \"jefa\"', NULL);");
        assert!(s.contains("'007'"), "a leading zero stays text: {s}");
        let j = render(Format::Json, Engine::Postgres, "t", &c, &r);
        assert!(j.contains("\"nota\": null"));
    }
}
