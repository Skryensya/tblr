//! PostgreSQL through tokio-postgres' simple protocol: every value comes as text (or NULL), exactly as psql shows
//! it, whatever its type.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use postgres_native_tls::MakeTlsConnector;
use tblr_domain::catalog::{ColumnInfo, FkInfo, IndexInfo, TableItem, TableMeta};
use tblr_domain::connection::{Engine, Profile, ServerInfo, Tls};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::results::{ResultSet, Row};
use tokio_postgres::config::SslMode;
use tokio_postgres::{Client, SimpleQueryMessage};

use super::{BATCH, Canceller, Chunk, Ctx, Sink, StreamErr, clean, explain_io};
use crate::files::log_error;

const E: Engine = Engine::Postgres;

pub struct Pg {
    client: Client,
    tls: MakeTlsConnector,
    ctx: Ctx,
}

fn connector(mode: Tls, tunneled: bool) -> Result<MakeTlsConnector, DbErr> {
    let mut b = native_tls::TlsConnector::builder();
    if mode == Tls::Auto {
        // as libpq's sslmode=prefer: encrypted if the server can, without checking who it is
        b.danger_accept_invalid_certs(true).danger_accept_invalid_hostnames(true);
    } else if tunneled {
        b.danger_accept_invalid_hostnames(true); // the certificate names the server, not the tunnel's 127.0.0.1
    }
    let c = b.build().map_err(|e| DbErr::new(ErrKind::Connection, format!("no pude preparar TLS: {e}"), e.to_string()))?;
    Ok(MakeTlsConnector::new(c))
}

impl Pg {
    pub async fn connect(p: &Profile, password: Option<&str>, host: &str, port: u16, ctx: Ctx) -> Result<(Pg, Canceller), DbErr> {
        let tls = connector(p.tls, p.ssh.is_some())?;
        let mut c = tokio_postgres::Config::new();
        c.host(host).port(port).user(&p.user).application_name("tblr").connect_timeout(Duration::from_secs(12));
        if let Some(pw) = password {
            c.password(pw);
        }
        if !p.database.is_empty() {
            c.dbname(&p.database);
        }
        c.ssl_mode(match p.tls {
            Tls::Auto => SslMode::Prefer,
            Tls::Required => SslMode::Require,
            Tls::Off => SslMode::Disable,
        });
        let (client, conn) = c.connect(tls.clone()).await.map_err(|e| err(&e, &ctx))?;
        tokio::spawn(async move {
            if let Err(e) = conn.await {
                log_error("postgres", &e.to_string());
            }
        });
        if p.read_only {
            // the database itself refuses changes, whatever tblr does
            client.batch_execute("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY").await.map_err(|e| err(&e, &ctx))?;
        }
        let cancel = Canceller::Pg(client.cancel_token(), tls.clone());
        Ok((Pg { client, tls, ctx }, cancel))
    }

    pub fn closed(&self) -> bool {
        self.client.is_closed()
    }

    pub async fn query(&mut self, sql: &str, cap: usize) -> Result<ResultSet, DbErr> {
        let start = Instant::now();
        let stream = self.client.simple_query_raw(sql).await.map_err(|e| err(&e, &self.ctx))?;
        let mut stream = pin!(stream);
        let mut rs = ResultSet::default();
        let mut stopped = false;
        while let Some(msg) = stream.next().await {
            match msg {
                Err(e) if stopped => {
                    let _ = e; // the cancel tblr sent after the rows it keeps
                    break;
                }
                Err(e) => return Err(err(&e, &self.ctx)),
                Ok(SimpleQueryMessage::RowDescription(cols)) => {
                    rs.columns = cols.iter().map(|c| c.name().to_string()).collect();
                    rs.rows.clear();
                }
                Ok(SimpleQueryMessage::Row(r)) => {
                    if rs.rows.len() < cap {
                        rs.rows.push((0..r.len()).map(|i| r.get(i).map(clean)).collect());
                    } else if !stopped {
                        stopped = true;
                        rs.truncated = true;
                        let _ = self.client.cancel_token().cancel_query(self.tls.clone()).await;
                    }
                }
                Ok(SimpleQueryMessage::CommandComplete(n)) => rs.affected = Some(n),
                Ok(_) => {}
            }
        }
        rs.elapsed = start.elapsed();
        Ok(rs)
    }

    /// Every row of a query, a batch at a time, as the database writes them (nothing cleaned: they go to a file).
    pub async fn stream(&mut self, sql: &str, stop: &AtomicBool, sink: &mut Sink<'_>) -> Result<(), StreamErr> {
        let stream = self.client.simple_query_raw(sql).await.map_err(|e| StreamErr::Db(err(&e, &self.ctx)))?;
        let mut stream = pin!(stream);
        let mut batch: Vec<Row> = Vec::with_capacity(BATCH);
        while let Some(msg) = stream.next().await {
            match msg {
                Err(e) => return Err(StreamErr::Db(err(&e, &self.ctx))),
                Ok(SimpleQueryMessage::RowDescription(cols)) => {
                    sink(Chunk::Columns(cols.iter().map(|c| c.name().to_string()).collect(), vec![false; cols.len()])).map_err(StreamErr::Write)?;
                }
                Ok(SimpleQueryMessage::Row(r)) => {
                    batch.push((0..r.len()).map(|i| r.get(i).map(String::from)).collect());
                    if batch.len() >= BATCH {
                        if stop.load(Ordering::Relaxed) {
                            let _ = self.client.cancel_token().cancel_query(self.tls.clone()).await;
                            return Err(StreamErr::Stopped);
                        }
                        sink(Chunk::Rows(std::mem::take(&mut batch))).map_err(StreamErr::Write)?;
                    }
                }
                Ok(_) => {}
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
            .rows(
                "select current_setting('server_version'), current_user, current_database(), pg_is_in_recovery()::text, \
                 coalesce((select bool_or(has_table_privilege(c.oid, 'INSERT,UPDATE,DELETE')) from pg_class c \
                   join pg_namespace n on n.oid = c.relnamespace where c.relkind in ('r','p') \
                   and n.nspname not in ('pg_catalog','information_schema') and n.nspname !~ '^pg_toast'), \
                   has_database_privilege(current_database(), 'CREATE'))::text",
            )
            .await?;
        let r = r.into_iter().next().unwrap_or_default();
        let get = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let version = get(0).split_whitespace().next().unwrap_or("").to_string();
        Ok(ServerInfo {
            version: format!("PostgreSQL {version}"),
            user: get(1),
            database: get(2),
            server_read_only: get(3) == "true",
            can_write: get(4) == "true",
        })
    }

    pub async fn schemas(&mut self, system: bool) -> Result<Vec<String>, DbErr> {
        let filter = if system { "" } else { "where nspname !~ '^pg_' and nspname <> 'information_schema'" };
        let rows = self.rows(&format!("select nspname from pg_namespace {filter} order by nspname = 'public' desc, nspname")).await?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }

    pub async fn databases(&mut self) -> Result<Vec<String>, DbErr> {
        let rows = self.rows("select datname from pg_database where datallowconn and not datistemplate order by datname").await?;
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }

    pub async fn tables(&mut self, schema: &str) -> Result<Vec<TableItem>, DbErr> {
        let sql = format!(
            "select c.relname, c.relkind::text, has_table_privilege(c.oid, 'INSERT,UPDATE,DELETE')::text, c.reltuples::bigint \
             from pg_class c join pg_namespace n on n.oid = c.relnamespace \
             where n.nspname = {} and c.relkind in ('r','p','v','m','f') order by c.relname",
            E.literal(schema)
        );
        Ok(self
            .rows(&sql)
            .await?
            .into_iter()
            .map(|r| {
                let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
                let kind = g(1);
                TableItem {
                    name: g(0),
                    view: kind == "v" || kind == "m",
                    writable: g(2) == "true" && kind != "m",
                    estimate: g(3).parse::<i64>().ok().filter(|n| *n >= 0),
                }
            })
            .collect())
    }

    /// The diagram of a schema: its tables with their columns, and the foreign keys between them.
    pub async fn relations(&mut self, schema: &str) -> Result<tblr_domain::diagram::Diagram, DbErr> {
        let s = E.literal(schema);
        let kinds = "('r','p','v','m','f')";
        let g = |r: &Row, i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let tables = self
            .rows(&format!(
                "select c.relname, (c.relkind in ('v','m'))::text from pg_class c join pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = {s} and c.relkind in {kinds} order by c.relname"
            ))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1) == "true"))
            .collect();
        let cols = self
            .rows(&format!(
                "select c.relname, a.attname, format_type(a.atttypid, a.atttypmod), \
                 coalesce((select true from pg_index i where i.indrelid = a.attrelid and i.indisprimary and a.attnum = any(i.indkey)), false)::text \
                 from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace \
                 where n.nspname = {s} and c.relkind in {kinds} and a.attnum > 0 and not a.attisdropped order by c.relname, a.attnum"
            ))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1), g(r, 2), g(r, 3) == "true"))
            .collect();
        let list = |keys: &str, rel: &str| {
            format!(
                "array_to_string(array(select a.attname from unnest(con.{keys}) with ordinality k(n, o) \
                 join pg_attribute a on a.attrelid = con.{rel} and a.attnum = k.n order by k.o), '{}')",
                super::LIST_SEP
            )
        };
        let fks = self
            .rows(&format!(
                "select cl.relname, {}, ct.relname, {} from pg_constraint con \
                 join pg_class cl on cl.oid = con.conrelid join pg_namespace nc on nc.oid = cl.relnamespace \
                 join pg_class ct on ct.oid = con.confrelid join pg_namespace nt on nt.oid = ct.relnamespace \
                 where con.contype = 'f' and nc.nspname = {s} and nt.nspname = {s} order by cl.relname, con.conname",
                list("conkey", "conrelid"),
                list("confkey", "confrelid")
            ))
            .await?
            .iter()
            .map(|r| (g(r, 0), g(r, 1), g(r, 2), g(r, 3)))
            .collect();
        Ok(super::diagram(tables, cols, fks))
    }

    pub async fn table(&mut self, schema: &str, table: &str) -> Result<TableMeta, DbErr> {
        let reg = format!("{}::regclass", E.literal(&E.table(&super::table(schema, table))));
        let cols = self
            .rows(&format!(
                "select a.attname, format_type(a.atttypid, a.atttypmod), (not a.attnotnull)::text, pg_get_expr(d.adbin, d.adrelid), \
                 coalesce((select true from pg_index i where i.indrelid = a.attrelid and i.indisprimary and a.attnum = any(i.indkey)), false)::text, \
                 col_description(a.attrelid, a.attnum), (a.attgenerated <> '' or a.attidentity = 'a')::text, a.attidentity::text, a.attgenerated::text \
                 from pg_attribute a left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
                 where a.attrelid = {reg} and a.attnum > 0 and not a.attisdropped order by a.attnum"
            ))
            .await?;
        let mut meta = TableMeta::default();
        for r in cols {
            let g = |i: usize| r.get(i).cloned().flatten();
            // identity and generated columns say so in their type, as they're written in a CREATE TABLE
            let mut data_type = g(1).unwrap_or_default();
            let mut default = g(3);
            match g(7).as_deref() {
                Some("a") => data_type += " GENERATED ALWAYS AS IDENTITY",
                Some("d") => data_type += " GENERATED BY DEFAULT AS IDENTITY",
                _ => {}
            }
            if g(8).as_deref() == Some("s") {
                data_type += &format!(" GENERATED ALWAYS AS ({}) STORED", default.take().unwrap_or_default());
            }
            meta.columns.push(ColumnInfo {
                name: g(0).unwrap_or_default(),
                data_type,
                nullable: g(2).as_deref() == Some("true"),
                default,
                pk: g(4).as_deref() == Some("true"),
                fk: None,
                comment: g(5),
                generated: g(6).as_deref() == Some("true"),
            });
        }
        let idx = self
            .rows(&format!(
                "select i.relname, pg_get_indexdef(x.indexrelid), x.indisunique::text, x.indisprimary::text \
                 from pg_index x join pg_class i on i.oid = x.indexrelid where x.indrelid = {reg} \
                 order by x.indisprimary desc, i.relname"
            ))
            .await?;
        for r in idx {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            let def = g(1);
            let cols = def.split_once(" USING ").map(|x| x.1.to_string()).unwrap_or(def.clone());
            meta.indexes.push(IndexInfo { name: g(0), columns: cols, unique: g(2) == "true", primary: g(3) == "true" });
        }
        let fks = self
            .rows(&format!("select conname, pg_get_constraintdef(oid) from pg_constraint where conrelid = {reg} and contype = 'f' order by conname"))
            .await?;
        for r in fks {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            let def = g(1); // FOREIGN KEY (a, b) REFERENCES t(x, y) ON DELETE CASCADE
            let cols = between(&def, "FOREIGN KEY (", ")").unwrap_or_default();
            let rest = def.split_once("REFERENCES ").map(|x| x.1).unwrap_or("");
            let target = rest.split(" ON ").next().unwrap_or("").trim().to_string();
            let on_delete = rest.split_once("ON DELETE ").map(|x| x.1.split(" ON ").next().unwrap_or("").to_lowercase()).unwrap_or_default();
            for c in cols.split(", ") {
                if let Some(col) = meta.columns.iter_mut().find(|x| x.name == c.trim_matches('"')) {
                    col.fk = Some(target.clone());
                }
            }
            meta.fks.push(FkInfo { name: g(0), columns: cols, target, on_delete });
        }
        meta.ddl = self.ddl(schema, table, &reg, &meta).await?;
        Ok(meta)
    }

    /// PostgreSQL has no SHOW CREATE TABLE: the CREATE is put together from the catalog, as pg_dump would.
    async fn ddl(&mut self, schema: &str, table: &str, reg: &str, meta: &TableMeta) -> Result<String, DbErr> {
        let name = E.table(&super::table(schema, table));
        let kind = self.rows(&format!("select relkind::text from pg_class where oid = {reg}")).await?;
        let kind = kind.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default();
        if kind == "v" || kind == "m" {
            let def = self.rows(&format!("select pg_get_viewdef({reg}, true)")).await?;
            let def = def.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default();
            let what = if kind == "m" { "MATERIALIZED VIEW" } else { "VIEW" };
            return Ok(format!("CREATE {what} {name} AS\n{}", def.trim_end()));
        }
        let mut parts: Vec<String> = meta
            .columns
            .iter()
            .map(|c| {
                let mut s = format!("  {} {}", E.quote(&c.name), c.data_type);
                if let Some(d) = &c.default {
                    s += &format!(" DEFAULT {d}");
                }
                if !c.nullable {
                    s += " NOT NULL";
                }
                s
            })
            .collect();
        let cons = self
            .rows(&format!(
                "select conname, pg_get_constraintdef(oid) from pg_constraint where conrelid = {reg} and contype in ('p','u','f','c','x') \
                 order by contype = 'p' desc, contype, conname"
            ))
            .await?;
        for r in cons {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            parts.push(format!("  CONSTRAINT {} {}", E.quote(&g(0)), g(1)));
        }
        let mut out = format!("CREATE TABLE {name} (\n{}\n);", parts.join(",\n"));
        let idx = self
            .rows(&format!(
                "select pg_get_indexdef(x.indexrelid) from pg_index x where x.indrelid = {reg} \
                 and not exists (select 1 from pg_constraint c where c.conindid = x.indexrelid) order by 1"
            ))
            .await?;
        for r in idx {
            if let Some(d) = r.into_iter().next().flatten() {
                out += &format!("\n{d};");
            }
        }
        Ok(out)
    }
}

fn between(s: &str, a: &str, b: &str) -> Option<String> {
    let start = s.find(a)? + a.len();
    let end = s[start..].find(b)? + start;
    Some(s[start..end].to_string())
}

/// A PostgreSQL failure in words.
pub fn err(e: &tokio_postgres::Error, c: &Ctx) -> DbErr {
    let raw = e.to_string();
    if let Some(db) = e.as_db_error() {
        let code = db.code().code();
        let server = db.message().to_string();
        let mut extra = String::new();
        if let Some(d) = db.detail() {
            extra += &format!("\n{d}");
        }
        if let Some(h) = db.hint() {
            extra += &format!("\nPista: {h}");
        }
        let (kind, msg) = match code {
            "28P01" => (ErrKind::Connection, format!("La base rechazó la contraseña de «{}»", c.user)),
            "28000" => (ErrKind::Connection, format!("La base no deja entrar a «{}» desde aquí (lo decide pg_hba.conf): {server}", c.user)),
            "3D000" => (ErrKind::Connection, format!("La base «{}» no existe en el servidor", c.database)),
            "53300" => (ErrKind::Connection, "El servidor no acepta más conexiones ahora (llegó a su máximo)".into()),
            "42501" => (ErrKind::Permission, format!("Tu usuario no tiene permiso para esto: {server}")),
            "25006" => (
                ErrKind::ReadOnly,
                if c.read_only {
                    "Conexión de solo lectura: no se cambió nada. Para cambiar datos, quita «solo lectura» en la conexión (c, luego e)".into()
                } else {
                    "El servidor es de solo lectura (una réplica): no se cambió nada".into()
                },
            ),
            "57014" => (ErrKind::Canceled, "Consulta cancelada".into()),
            "57P01" | "57P02" | "57P03" => (ErrKind::Connection, format!("El servidor cerró la conexión: {server}")),
            _ => (ErrKind::Other, server.clone()),
        };
        let mut out = DbErr::new(kind, msg + &extra, raw);
        if let Some(tokio_postgres::error::ErrorPosition::Original(p)) = db.position() {
            out.position = Some((*p as usize).saturating_sub(1));
        }
        return out;
    }
    if raw.contains("server does not support TLS") {
        return DbErr::new(ErrKind::Connection, "El servidor no acepta TLS: pon TLS en «no» o «auto» en la conexión", raw);
    }
    if raw.contains("TLS") || raw.contains("certificate") {
        return DbErr::new(
            ErrKind::Connection,
            format!("TLS falló: {}. Con «auto» no se revisa el certificado", raw.trim_start_matches("error performing TLS handshake: ")),
            raw,
        );
    }
    if raw.contains("password missing") || raw.contains("invalid configuration: password") {
        return DbErr::new(ErrKind::Connection, format!("La base pide contraseña para «{}»: guárdala en la conexión", c.user), raw);
    }
    if let Some(m) = explain_io(&raw, c) {
        return DbErr::new(ErrKind::Connection, m, raw);
    }
    let kind = if e.is_closed() { ErrKind::Connection } else { ErrKind::Other };
    DbErr::new(kind, raw.clone(), raw)
}
