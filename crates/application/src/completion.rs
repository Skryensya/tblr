//! What fits where the cursor is typing: the tables after FROM, a table's columns after its name or alias and a
//! dot, the statement's columns after SELECT or WHERE, keywords elsewhere. Ordered by how well they match what's
//! typed: starting with it, then a word starting with it, then containing it.

use tblr_domain::connection::Engine;
use tblr_domain::sql::{self, Want};
use tblr_domain::text::fold;

use crate::workspace::Catalog;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub text: String,
    /// tabla, columna, esquema, palabra.
    pub kind: &'static str,
}

#[derive(Clone, Debug)]
pub struct Suggestions {
    pub items: Vec<Suggestion>,
    /// Where what's typed of the word starts (a byte offset of the text).
    pub start: usize,
    /// Schemas whose columns haven't come yet, for tables the statement names: to ask for.
    pub missing: Vec<String>,
}

/// Suggestions for the cursor at `at`; explicit: asked for (tab), so even an empty word gets them.
pub fn suggest(cat: &Catalog, e: Engine, text: &str, at: usize, explicit: bool) -> Option<Suggestions> {
    let c = sql::completion(text, e, at)?;
    if c.prefix.is_empty() && c.qualifier.is_none() && !explicit {
        return None;
    }
    let tables: Vec<(&str, &str)> = cat.schemas.iter().flat_map(|s| s.tables.iter().flatten().map(move |t| (s.name.as_str(), t.name.as_str()))).collect();
    let schemas: Vec<&str> = cat.schemas.iter().map(|s| s.name.as_str()).collect();
    let missing: Vec<String> =
        tables.iter().filter(|(s, t)| !cat.columns.contains_key(*s) && c.tables.iter().any(|(n, _)| n == t)).map(|(s, _)| s.to_string()).collect();
    let cols_of =
        |table: &str| -> Vec<String> { cat.columns.values().flat_map(|ts| ts.iter()).filter(|(t, _)| t == table).flat_map(|(_, cs)| cs.clone()).collect() };
    let mut cands: Vec<Suggestion> = Vec::new();
    let mut add = |text: String, kind: &'static str| {
        if !cands.iter().any(|s| s.text == text) {
            cands.push(Suggestion { text, kind });
        }
    };
    match (&c.qualifier, c.want) {
        (Some(q), _) => {
            let table = c.tables.iter().find(|(t, a)| a.as_deref() == Some(q.as_str()) || t == q).map(|(t, _)| t.clone()).unwrap_or(q.clone());
            for col in cols_of(&table) {
                add(col, "columna");
            }
            if schemas.contains(&q.as_str()) {
                for (s, t) in &tables {
                    if s == q {
                        add(t.to_string(), "tabla");
                    }
                }
            }
        }
        (None, Want::Tables) => {
            for (_, t) in &tables {
                add(t.to_string(), "tabla");
            }
            for s in &schemas {
                add(s.to_string(), "esquema");
            }
        }
        (None, Want::Columns) => {
            for (t, _) in &c.tables {
                for col in cols_of(t) {
                    add(col, "columna");
                }
            }
            for (t, a) in &c.tables {
                add(a.clone().unwrap_or(t.clone()), "tabla");
            }
            for k in sql::KEYWORDS {
                add(k.to_string(), "palabra");
            }
        }
        (None, Want::Any) => {
            for k in sql::KEYWORDS {
                add(k.to_string(), "palabra");
            }
            for (_, t) in &tables {
                add(t.to_string(), "tabla");
            }
        }
    }
    let p = fold(&c.prefix);
    let mut scored: Vec<(u8, Suggestion)> = cands
        .into_iter()
        .filter_map(|s| {
            let f = fold(&s.text);
            let r = if f.starts_with(&p) {
                0
            } else if f.split('_').any(|w| w.starts_with(&p)) {
                1
            } else if !p.is_empty() && f.contains(&p) {
                2
            } else {
                return None;
            };
            Some((r + u8::from(s.kind == "palabra"), s))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.text.len().cmp(&b.1.text.len())));
    let mut items: Vec<Suggestion> = scored.into_iter().map(|x| x.1).take(50).collect();
    if items.len() == 1 && fold(&items[0].text) == p {
        items.clear(); // what's typed is already it
    }
    Some(Suggestions { items, start: c.start, missing })
}

/// What goes in the text for a suggestion: quoted when the name needs it.
pub fn insertion(e: Engine, s: &Suggestion) -> String {
    let needs = s.kind != "palabra"
        && (!s.text.chars().all(|c| c.is_alphanumeric() || c == '_')
            || (e == Engine::Postgres && s.text.chars().any(|c| c.is_uppercase()))
            || sql::is_keyword(&s.text));
    if needs { e.quote(&s.text) } else { s.text.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::SchemaNode;
    use tblr_domain::catalog::TableItem;

    fn cat() -> Catalog {
        let t = |n: &str| TableItem { name: n.into(), view: false, writable: true, estimate: None };
        let mut c = Catalog { loaded: true, ..Default::default() };
        c.schemas.push(SchemaNode { name: "public".into(), expanded: true, tables: Some(vec![t("clientes"), t("Clientes VIP")]) });
        c.schemas.push(SchemaNode { name: "ventas".into(), expanded: false, tables: Some(vec![t("pedidos")]) });
        c.columns.insert("public".into(), vec![("clientes".into(), vec!["id".into(), "nombre".into(), "ciudad_id".into()])]);
        c
    }

    #[test]
    fn tables_columns_and_aliases() {
        let c = cat();
        let s = suggest(&c, Engine::Postgres, "select * from cli", 17, false).unwrap();
        assert_eq!(s.items[0].text, "clientes");
        assert_eq!(insertion(Engine::Postgres, &s.items[1]), "\"Clientes VIP\"");
        let t = "select c.ciu from clientes c";
        let s = suggest(&c, Engine::Postgres, t, 12, false).unwrap();
        assert_eq!(s.items[0].text, "ciudad_id");
        let t = "select * from ventas.pedidos p where p.";
        let s = suggest(&c, Engine::Postgres, t, t.len(), false).unwrap();
        assert_eq!(s.missing, vec!["ventas"], "the columns of ventas are to be asked for");
    }
}
