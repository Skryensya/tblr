//! MySQL (and MariaDB) through mysql_async's text protocol: values come as text, as the mysql client shows them.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mysql_async::consts::ColumnType;
use mysql_async::prelude::Queryable;
use mysql_async::{Conn, Opts, OptsBuilder, SslOpts, Value};
use tblr_domain::catalog::{ColumnInfo, FkInfo, IndexInfo, TableItem, TableMeta};
use tblr_domain::connection::{Engine, Profile, ServerInfo, Tls};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::results::{ResultSet, Row};

use super::{BATCH, Canceller, Chunk, Ctx, Sink, StreamErr, clean, explain_io};
use crate::files::log_error;

const E: Engine = Engine::Mysql;
const SYSTEM: [&str; 4] = ["information_schema", "mysql", "performance_schema", "sys"];
const WRITE_PRIVS: &str = "('INSERT','UPDATE','DELETE')";
/// The current user as the privilege tables name it: 'user'@'host'.
const GRANTEE: &str = "concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''')";

pub struct My {
    conn: Conn,
    opts: Opts,
    ctx: Ctx,
}

fn opts(p: &Profile, password: Option<&str>, host: &str, port: u16, tls: bool) -> Opts {
    let mut b = OptsBuilder::default()
        .ip_or_hostname(host)
        .tcp_port(port)
        .user(Some(p.user.clone()))
        .pass(password.map(String::from))
        .prefer_socket(false)
        .db_name((!p.database.is_empty()).then(|| p.database.clone()));
    if tls {
        let mut s = SslOpts::default();
        if p.tls == Tls::Auto {
            s = s.with_danger_accept_invalid_certs(true).with_danger_skip_domain_validation(true);
        } else if p.ssh.is_some() {
            s = s.with_danger_skip_domain_validation(true);
        }
        b = b.ssl_opts(Some(s));
    }
    Opts::from(b)
}

async fn open(o: Opts, ctx: &Ctx) -> Result<Conn, DbErr> {
    match tokio::time::timeout(Duration::from_secs(15), Conn::new(o)).await {
        Ok(r) => r.map_err(|e| err(&e, ctx)),
        Err(_) => Err(DbErr::new(ErrKind::Connection, explain_io("timed out", ctx).unwrap_or_default(), "timeout")),
    }
}

impl My {
    pub async fn connect(p: &Profile, password: Option<&str>, host: &str, port: u16, ctx: Ctx) -> Result<(My, Canceller), DbErr> {
        let mut o = opts(p, password, host, port, p.tls != Tls::Off);
        let conn = match open(o.clone(), &ctx).await {
            Ok(c) => c,
            // auto: TLS if the server has it, and on without it if it hasn't
            Err(e) if p.tls == Tls::Auto && (e.raw.contains("SSL") || e.raw.contains("TLS") || e.raw.contains("ssl")) => {
                o = opts(p, password, host, port, false);
                open(o.clone(), &ctx).await?
            }
            Err(e) => return Err(e),
        };
        let mut me = My { conn, opts: o, ctx };
        if p.read_only {
            me.query("SET SESSION TRANSACTION READ ONLY", 1).await?;
        }
        let cancel = Canceller::My(me.opts.clone(), me.conn.id());
        Ok((me, cancel))
    }

    pub async fn query(&mut self, sql: &str, cap: usize) -> Result<ResultSet, DbErr> {
        let start = Instant::now();
        let ctx = self.ctx.clone();
        let id = self.conn.id();
        let mut r = self.conn.query_iter(sql).await.map_err(|e| err(&e, &ctx))?;
        let mut rs = ResultSet::default();
        if let Some(cols) = r.columns() {
            rs.columns = cols.iter().map(|c| c.name_str().to_string()).collect();
        }
        let mut stopped = false;
        loop {
            match r.next().await {
                Ok(Some(row)) => {
                    if rs.rows.len() < cap {
                        let n = row.len();
                        rs.rows.push((0..n).map(|i| row.as_ref(i).and_then(text)).collect());
                    } else {
                        stopped = true;
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(err(&e, &ctx)),
            }
        }
        if stopped {
            rs.truncated = true;
            kill_query(self.opts.clone(), id).await;
            let _ = r.drop_result().await;
        } else {
            rs.affected = Some(r.affected_rows());
            drop(r);
        }
        rs.elapsed = start.elapsed();
        Ok(rs)
    }

    /// Every row of a query, a batch at a time. Binary columns come as hex, everything else as the server writes it.
    pub async fn stream(&mut self, sql: &str, stop: &AtomicBool, sink: &mut Sink<'_>) -> Result<(), StreamErr> {
        let ctx = self.ctx.clone();
        let (id, opts) = (self.conn.id(), self.opts.clone());
        let mut r = self.conn.query_iter(sql).await.map_err(|e| StreamErr::Db(err(&e, &ctx)))?;
        let binary: Vec<bool> = match r.columns() {
            Some(cols) => {
                let bin: Vec<bool> = cols
                    .iter()
                    .map(|c| {
                        let t = c.column_type();
                        (t.is_character_type() && c.character_set() == 63)
                            || matches!(t, ColumnType::MYSQL_TYPE_BIT | ColumnType::MYSQL_TYPE_GEOMETRY | ColumnType::MYSQL_TYPE_TINY_BLOB | ColumnType::MYSQL_TYPE_MEDIUM_BLOB | ColumnType::MYSQL_TYPE_LONG_BLOB) && c.character_set() == 63
                    })
                    .collect();
                sink(Chunk::Columns(cols.iter().map(|c| c.name_str().to_string()).collect(), bin.clone())).map_err(StreamErr::Write)?;
                bin
            }
            None => Vec::new(),
        };
        let mut batch: Vec<Row> = Vec::with_capacity(BATCH);
        loop {
            match r.next().await {
                Ok(Some(row)) => {
                    batch.push((0..row.len()).map(|i| row.as_ref(i).and_then(|v| raw(v, binary.get(i).copied().unwrap_or(false)))).collect());
                    if batch.len() >= BATCH {
                        if stop.load(Ordering::Relaxed) {
                            kill_query(opts, id).await;
                            let _ = r.drop_result().await;
                            return Err(StreamErr::Stopped);
                        }
                        sink(Chunk::Rows(std::mem::take(&mut batch))).map_err(StreamErr::Write)?;
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(StreamErr::Db(err(&e, &ctx))),
            }
        }
        if !batch.is_empty() {
            sink(Chunk::Rows(batch)).map_err(StreamErr::Write)?;
        }
        Ok(())
    }

    async fn rows(&mut self, sql: &str) -> Result<Vec<Row>, DbErr> {
        Ok(self.query(sql, 1_000_000).await?.rows)
    }

    pub async fn info(&mut self) -> Result<ServerInfo, DbErr> {
        let r = self
            .rows(&format!(
                "select version(), current_user(), coalesce(database(), ''), @@global.read_only, \
                 (select count(*) from information_schema.user_privileges where grantee = {GRANTEE} and privilege_type in {WRITE_PRIVS}) \
                 + (select count(*) from information_schema.schema_privileges where grantee = {GRANTEE} and privilege_type in {WRITE_PRIVS}) \
                 + (select count(*) from information_schema.table_privileges where grantee = {GRANTEE} and privilege_type in {WRITE_PRIVS})"
            ))
            .await?;
        let r = r.into_iter().next().unwrap_or_default();
        let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let v = g(0);
        let name = if v.to_lowercase().contains("mariadb") { "MariaDB" } else { "MySQL" };
        Ok(ServerInfo {
            version: format!("{name} {}", v.split('-').next().unwrap_or("")),
            user: g(1),
            database: g(2),
            server_read_only: g(3) == "1",
            can_write: g(4).parse::<i64>().unwrap_or(0) > 0,
        })
    }

    pub async fn schemas(&mut self, system: bool) -> Result<Vec<String>, DbErr> {
        let rows = self.rows("select schema_name from information_schema.schemata order by schema_name").await?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).filter(|s| system || !SYSTEM.contains(&s.to_lowercase().as_str())).collect())
    }

    pub async fn tables(&mut self, schema: &str) -> Result<Vec<TableItem>, DbErr> {
        let s = E.literal(schema);
        let w = self
            .rows(&format!(
                "select (select count(*) from information_schema.user_privileges where grantee = {GRANTEE} and privilege_type in {WRITE_PRIVS}) \
                 + (select count(*) from information_schema.schema_privileges where grantee = {GRANTEE} and table_schema = {s} and privilege_type in {WRITE_PRIVS})"
            ))
            .await?;
        let whole = w.first().and_then(|r| r.first().cloned().flatten()).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0) > 0;
        let some: Vec<String> = self
            .rows(&format!(
                "select distinct table_name from information_schema.table_privileges where grantee = {GRANTEE} and table_schema = {s} and privilege_type in {WRITE_PRIVS}"
            ))
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect();
        let rows = self
            .rows(&format!("select table_name, table_type, table_rows from information_schema.tables where table_schema = {s} order by table_name"))
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
                let name = g(0);
                let view = g(1).contains("VIEW");
                TableItem { writable: !view && (whole || some.contains(&name)), name, view, estimate: g(2).parse().ok() }
            })
            .collect())
    }

    /// The diagram of a schema: its tables with their columns, and the foreign keys between them.
    pub async fn relations(&mut self, schema: &str) -> Result<tblr_domain::diagram::Diagram, DbErr> {
        let s = E.literal(schema);
        let g = |r: &Row, i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let tables = self
            .rows(&format!("select table_name, (table_type = 'VIEW') from information_schema.tables where table_schema = {s} order by table_name"))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1) == "1"))
            .collect();
        let cols = self
            .rows(&format!(
                "select table_name, column_name, column_type, (column_key = 'PRI') from information_schema.columns \
                 where table_schema = {s} order by table_name, ordinal_position"
            ))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1), g(r, 2), g(r, 3) == "1"))
            .collect();
        let fks = self
            .rows(&format!(
                "select table_name, group_concat(column_name order by ordinal_position separator '{sep}'), referenced_table_name, \
                 group_concat(referenced_column_name order by ordinal_position separator '{sep}') \
                 from information_schema.key_column_usage where table_schema = {s} and referenced_table_schema = {s} \
                 and referenced_table_name is not null group by table_name, constraint_name, referenced_table_name order by table_name, constraint_name",
                sep = super::LIST_SEP
            ))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1), g(r, 2), g(r, 3)))
            .collect();
        Ok(super::diagram(tables, cols, fks))
    }

    pub async fn table(&mut self, schema: &str, table: &str) -> Result<TableMeta, DbErr> {
        let (s, t) = (E.literal(schema), E.literal(table));
        let mut meta = TableMeta::default();
        for r in self
            .rows(&format!(
                "select column_name, column_type, is_nullable, column_default, column_key, column_comment, extra \
                 from information_schema.columns where table_schema = {s} and table_name = {t} order by ordinal_position"
            ))
            .await?
        {
            let g = |i: usize| r.get(i).cloned().flatten();
            let mut ty = g(1).unwrap_or_default();
            let extra = g(6).unwrap_or_default();
            if !extra.is_empty() {
                ty += &format!(" {extra}");
            }
            meta.columns.push(ColumnInfo {
                name: g(0).unwrap_or_default(),
                data_type: ty,
                nullable: g(2).as_deref() == Some("YES"),
                default: g(3),
                pk: g(4).as_deref() == Some("PRI"),
                fk: None,
                comment: g(5).filter(|c| !c.is_empty()),
                generated: extra.contains("VIRTUAL GENERATED") || extra.contains("STORED GENERATED"), // not DEFAULT_GENERATED: a default
            });
        }
        for r in self
            .rows(&format!(
                "select index_name, group_concat(column_name order by seq_in_index separator ', '), (non_unique = 0), index_type \
                 from information_schema.statistics where table_schema = {s} and table_name = {t} \
                 group by index_name, non_unique, index_type order by index_name = 'PRIMARY' desc, index_name"
            ))
            .await?
        {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            meta.indexes.push(IndexInfo {
                primary: g(0) == "PRIMARY",
                name: g(0),
                columns: format!("{} ({})", g(3).to_lowercase(), g(1)),
                unique: g(2) == "1",
            });
        }
        for r in self
            .rows(&format!(
                "select k.constraint_name, group_concat(k.column_name order by k.ordinal_position separator ', '), k.referenced_table_name, \
                 group_concat(k.referenced_column_name order by k.ordinal_position separator ', '), max(r.delete_rule) \
                 from information_schema.key_column_usage k join information_schema.referential_constraints r \
                 on r.constraint_schema = k.constraint_schema and r.constraint_name = k.constraint_name \
                 where k.table_schema = {s} and k.table_name = {t} and k.referenced_table_name is not null \
                 group by k.constraint_name, k.referenced_table_name order by k.constraint_name"
            ))
            .await?
        {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            let target = format!("{}({})", g(2), g(3));
            for c in g(1).split(", ") {
                if let Some(col) = meta.columns.iter_mut().find(|x| x.name == c) {
                    col.fk = Some(target.clone());
                }
            }
            meta.fks.push(FkInfo { name: g(0), columns: g(1), target, on_delete: g(4).to_lowercase() });
        }
        let ddl = self.query(&format!("SHOW CREATE TABLE {}", E.table(&super::table(schema, table))), 1).await?;
        meta.ddl = ddl.rows.first().and_then(|r| r.get(1).cloned().flatten()).unwrap_or_default();
        Ok(meta)
    }
}

/// A value whole, for a file: binary columns as hex (without 0x), text as it is.
fn raw(v: &Value, binary: bool) -> Option<String> {
    match v {
        Value::NULL => None,
        Value::Bytes(b) if binary => Some(b.iter().map(|x| format!("{x:02X}")).collect()),
        Value::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

/// A value as text; a binary one that isn't text as 0x… (the first bytes).
fn text(v: &Value) -> Option<String> {
    match v {
        Value::NULL => None,
        Value::Bytes(b) => Some(match std::str::from_utf8(b) {
            Ok(s) => clean(s),
            Err(_) => {
                let hex: String = b.iter().take(32).map(|x| format!("{x:02x}")).collect();
                format!("0x{hex}{}", if b.len() > 32 { "…" } else { "" })
            }
        }),
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

pub async fn kill_query(opts: Opts, id: u32) {
    match Conn::new(opts).await {
        Ok(mut c) => {
            if let Err(e) = c.query_drop(format!("KILL QUERY {id}")).await {
                log_error("cancelar", &e.to_string());
            }
            let _ = c.disconnect().await;
        }
        Err(e) => log_error("cancelar", &e.to_string()),
    }
}

/// A MySQL failure in words.
pub fn err(e: &mysql_async::Error, c: &Ctx) -> DbErr {
    let raw = e.to_string();
    if let mysql_async::Error::Server(s) = e {
        let (kind, msg) = match s.code {
            1045 => (
                ErrKind::Connection,
                if raw.contains("using password: NO") {
                    format!("La base pide contraseña para «{}»: guárdala en la conexión", c.user)
                } else {
                    format!("La base rechazó la contraseña de «{}» (o no lo deja entrar desde este equipo)", c.user)
                },
            ),
            1049 => (ErrKind::Connection, format!("La base «{}» no existe en el servidor", c.database)),
            1040 => (ErrKind::Connection, "El servidor no acepta más conexiones ahora (llegó a su máximo)".into()),
            1044 | 1142 | 1143 | 1227 | 1370 => (ErrKind::Permission, format!("Tu usuario no tiene permiso para esto: {}", s.message)),
            1792 => (
                ErrKind::ReadOnly,
                if c.read_only {
                    "Conexión de solo lectura: no se cambió nada. Para cambiar datos, quita «solo lectura» en la conexión (c, luego e)".into()
                } else {
                    "La transacción es de solo lectura: no se cambió nada".into()
                },
            ),
            1290 | 1836 => (ErrKind::ReadOnly, "El servidor es de solo lectura (read_only): no se cambió nada".into()),
            1317 => (ErrKind::Canceled, "Consulta cancelada".into()),
            1046 => (ErrKind::Other, "No hay una base elegida: escribe USE nombre; o ponla en la conexión".into()),
            2006 | 2013 => (ErrKind::Connection, "Se cortó la conexión con la base".into()),
            _ => (ErrKind::Other, s.message.clone()),
        };
        return DbErr::new(kind, msg, raw);
    }
    if let Some(m) = explain_io(&raw, c) {
        return DbErr::new(ErrKind::Connection, m, raw);
    }
    let kind = match e {
        mysql_async::Error::Io(_) => ErrKind::Connection,
        mysql_async::Error::Driver(d) if d.to_string().contains("closed") => ErrKind::Connection,
        _ => ErrKind::Other,
    };
    DbErr::new(kind, raw.clone(), raw)
}
