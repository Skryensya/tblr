//! Edited cells waiting to be saved, and the UPDATEs that save them: one per row, keyed by the row's primary key
//! as it was loaded (not as edited), so the right row changes even if the key itself was edited.

use std::collections::BTreeMap;

use crate::catalog::TableRef;
use crate::connection::Engine;
use crate::results::Row;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSet {
    /// (row, column) → the new value (None is NULL).
    cells: BTreeMap<(usize, usize), Option<String>>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn get(&self, row: usize, col: usize) -> Option<&Option<String>> {
        self.cells.get(&(row, col))
    }

    pub fn contains(&self, row: usize, col: usize) -> bool {
        self.cells.contains_key(&(row, col))
    }

    /// Marks a cell's new value; putting back what it had unmarks it.
    pub fn set(&mut self, row: usize, col: usize, original: Option<&str>, value: Option<String>) {
        if original.map(String::from) == value {
            self.cells.remove(&(row, col));
        } else {
            self.cells.insert((row, col), value);
        }
    }

    pub fn remove(&mut self, row: usize, col: usize) -> bool {
        self.cells.remove(&(row, col)).is_some()
    }

    /// The last marked cell (to undo when the cursor isn't on one).
    pub fn last(&self) -> Option<(usize, usize)> {
        self.cells.keys().next_back().copied()
    }

    pub fn clear(&mut self) {
        self.cells.clear();
    }

    /// The statements that save the changes.
    pub fn updates(&self, e: Engine, table: &TableRef, columns: &[String], rows: &[Row], pk: &[String]) -> Vec<String> {
        let mut by_row: BTreeMap<usize, Vec<(usize, &Option<String>)>> = BTreeMap::new();
        for ((r, c), v) in &self.cells {
            by_row.entry(*r).or_default().push((*c, v));
        }
        let value = |v: &Option<String>| v.as_deref().map(|s| e.literal(s)).unwrap_or_else(|| "NULL".into());
        by_row
            .into_iter()
            .map(|(r, cells)| {
                let set = cells.iter().map(|(c, v)| format!("{} = {}", e.quote(&columns[*c]), value(v))).collect::<Vec<_>>().join(", ");
                let wher = pk
                    .iter()
                    .map(|k| {
                        let i = columns.iter().position(|c| c == k).unwrap_or(0);
                        match rows.get(r).and_then(|row| row.get(i)).and_then(|v| v.as_deref()) {
                            Some(v) => format!("{} = {}", e.quote(k), e.literal(v)),
                            None => format!("{} IS NULL", e.quote(k)),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" AND ");
                format!("UPDATE {} SET {set} WHERE {wher};", e.table(table))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_update_per_row_keyed_by_the_loaded_key() {
        let cols: Vec<String> = vec!["id".into(), "nombre".into(), "nota".into()];
        let rows = vec![vec![Some("1".into()), Some("Ana".into()), None], vec![Some("2".into()), Some("Beto".into()), Some("x".into())]];
        let mut c = ChangeSet::default();
        c.set(0, 1, Some("Ana"), Some("Ana María".into()));
        c.set(0, 0, Some("1"), Some("10".into()));
        c.set(1, 2, Some("x"), None);
        c.set(1, 1, Some("Beto"), Some("Beto".into())); // the same value: nothing
        let u = c.updates(Engine::Postgres, &TableRef::new("public", "gente"), &cols, &rows, &["id".into()]);
        assert_eq!(
            u,
            vec![
                "UPDATE \"public\".\"gente\" SET \"id\" = '10', \"nombre\" = 'Ana María' WHERE \"id\" = '1';",
                "UPDATE \"public\".\"gente\" SET \"nota\" = NULL WHERE \"id\" = '2';",
            ]
        );
        assert_eq!(c.len(), 3);
    }
}
