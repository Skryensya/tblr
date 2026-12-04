//! What a database holds, as tblr shows it: schemas with their tables and views, and each table's columns,
//! indexes, foreign keys and the statement that creates it.

/// A table or view by its schema and name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

impl TableRef {
    pub fn new(schema: &str, name: &str) -> TableRef {
        TableRef { schema: schema.into(), name: name.into() }
    }
}

/// A table or view in a schema's list.
#[derive(Clone, Debug, PartialEq)]
pub struct TableItem {
    pub name: String,
    pub view: bool,
    /// The user may change its rows.
    pub writable: bool,
    /// How many rows the database thinks it has, when it says.
    pub estimate: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub pk: bool,
    /// The table(column) it points to.
    pub fk: Option<String>,
    pub comment: Option<String>,
    /// The database fills it (a generated column): it can't be edited.
    pub generated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: String,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FkInfo {
    pub name: String,
    pub columns: String,
    pub target: String,
    pub on_delete: String,
}

/// Everything about one table.
#[derive(Clone, Debug, Default)]
pub struct TableMeta {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub fks: Vec<FkInfo>,
    pub ddl: String,
}

impl TableMeta {
    pub fn primary_key(&self) -> Vec<String> {
        self.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect()
    }

    pub fn column(&self, name: &str) -> Option<&ColumnInfo> {
        self.columns.iter().find(|c| c.name == name)
    }
}
