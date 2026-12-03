//! Taking rows out: CSV (that any spreadsheet opens; what would run as a formula is written as text), JSON, INSERT
//! statements and a Markdown table. To the clipboard or to a file that doesn't exist yet: tblr never overwrites.

use crate::config::Engine;
use crate::db::{Row, lit, qi};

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
    match f {
        Format::Csv => csv(cols, rows),
        Format::Json => json(cols, rows),
        Format::Insert => inserts(e, table, cols, rows),
        Format::Markdown => markdown(cols, rows),
    }
}

fn csv_cell(s: &str) -> String {
    // a spreadsheet would run =, +, -, @ as a formula: a quote in front keeps it text
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) && s.parse::<f64>().is_err() { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn csv(cols: &[String], rows: &[Row]) -> String {
    let mut out = cols.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(",");
    out.push('\n');
    for r in rows {
        out += &r.iter().map(|v| v.as_deref().map(csv_cell).unwrap_or_default()).collect::<Vec<_>>().join(",");
        out.push('\n');
    }
    out
}

fn json(cols: &[String], rows: &[Row]) -> String {
    let arr: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            let mut m = serde_json::Map::new();
            for (c, v) in cols.iter().zip(r) {
                m.insert(c.clone(), v.as_ref().map(|s| serde_json::Value::String(s.clone())).unwrap_or(serde_json::Value::Null));
            }
            serde_json::Value::Object(m)
        })
        .collect();
    serde_json::to_string_pretty(&arr).unwrap_or_default() + "\n"
}

/// One INSERT per row. Numbers go as numbers, everything else quoted (the database turns it into its type).
pub fn inserts(e: Engine, table: &str, cols: &[String], rows: &[Row]) -> String {
    let names = cols.iter().map(|c| qi(e, c)).collect::<Vec<_>>().join(", ");
    let mut out = String::new();
    for r in rows {
        let vals = r
            .iter()
            .map(|v| match v {
                None => "NULL".to_string(),
                Some(s) if s.parse::<f64>().is_ok() && !s.starts_with('0') || s == "0" => s.clone(),
                Some(s) => lit(e, s),
            })
            .collect::<Vec<_>>()
            .join(", ");
        out += &format!("INSERT INTO {table} ({names}) VALUES ({vals});\n");
    }
    out
}

fn markdown(cols: &[String], rows: &[Row]) -> String {
    let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
    let mut out = format!("| {} |\n|{}|\n", cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | "), cols.iter().map(|_| "---").collect::<Vec<_>>().join("|"));
    for r in rows {
        out += &format!("| {} |\n", r.iter().map(|v| v.as_deref().map(cell).unwrap_or_else(|| "NULL".into())).collect::<Vec<_>>().join(" | "));
    }
    out
}

/// A file name that isn't taken yet in that folder: clientes.csv, clientes-2.csv…
pub fn free_path(dir: &std::path::Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let stem: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem}-{n}.{ext}"))).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> (Vec<String>, Vec<Row>) {
        (vec!["id".into(), "nombre".into(), "nota".into()], vec![vec![Some("1".into()), Some("Ana, la \"jefa\"".into()), None], vec![Some("2".into()), Some("=1+1".into()), Some("007".into())]])
    }

    #[test]
    fn csv_quotes_and_keeps_formulas_as_text() {
        let (c, r) = data();
        assert_eq!(csv(&c, &r), "id,nombre,nota\n1,\"Ana, la \"\"jefa\"\"\",\n2,'=1+1,007\n");
    }

    #[test]
    fn inserts_and_json() {
        let (c, r) = data();
        let s = inserts(Engine::Mysql, "`t`", &c, &r);
        assert_eq!(s.lines().next().unwrap(), "INSERT INTO `t` (`id`, `nombre`, `nota`) VALUES (1, 'Ana, la \"jefa\"', NULL);");
        assert!(s.contains("'007'"), "a leading zero stays text: {s}");
        let j = json(&c, &r);
        assert!(j.contains("\"nota\": null"));
    }
}
