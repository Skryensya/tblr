//! `tblr demo`: a made-up shop in SQLite, in memory, to see all of tblr without a database: customers with NULLs,
//! empty texts and long notes, orders that point at them, products with JSON, a view, and a table without a primary
//! key. Everything works on it (queries, editing cells, exporting), and it's gone when tblr closes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use tblr_domain::catalog::{ColumnInfo, FkInfo, IndexInfo, TableItem, TableMeta};
use tblr_domain::connection::{Engine, ServerInfo};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::results::{ResultSet, Row};

use super::{BATCH, Canceller, Chunk, Sink, StreamErr, clean};

pub struct Demo {
    conn: Connection,
}

const URI: &str = "file:tblr_demo?mode=memory&cache=shared";

fn err(e: rusqlite::Error) -> DbErr {
    let raw = e.to_string();
    let kind = if raw.contains("interrupted") { ErrKind::Canceled } else { ErrKind::Other };
    let msg = if kind == ErrKind::Canceled { "Consulta cancelada".to_string() } else { raw.clone() };
    DbErr::new(kind, msg, raw)
}

impl Demo {
    pub fn connect() -> Result<(Demo, Canceller), DbErr> {
        let conn =
            Connection::open_with_flags(URI, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI).map_err(err)?;
        conn.execute_batch("PRAGMA read_uncommitted = 1; PRAGMA foreign_keys = ON;").map_err(err)?;
        let empty: i64 = conn.query_row("select count(*) from sqlite_master", [], |r| r.get(0)).map_err(err)?;
        if empty == 0 {
            seed(&conn).map_err(err)?;
        }
        let cancel = Canceller::Sqlite(conn.get_interrupt_handle());
        Ok((Demo { conn }, cancel))
    }

    pub fn query(&mut self, sql: &str, cap: usize) -> Result<ResultSet, DbErr> {
        let start = Instant::now();
        let mut stmt = self.conn.prepare(sql).map_err(err)?;
        let mut rs = ResultSet { columns: stmt.column_names().map(|s| s.to_string()).collect(), ..Default::default() };
        if rs.columns.is_empty() {
            let n = stmt.raw_execute().map_err(err)?;
            rs.affected = Some(n as u64);
            rs.elapsed = start.elapsed();
            return Ok(rs);
        }
        let n = rs.columns.len();
        let mut rows = stmt.raw_query();
        while let Some(r) = rows.next().map_err(err)? {
            if rs.rows.len() >= cap {
                rs.truncated = true;
                break;
            }
            rs.rows.push(
                (0..n)
                    .map(|i| match r.get_ref(i) {
                        Ok(ValueRef::Null) | Err(_) => None,
                        Ok(ValueRef::Integer(v)) => Some(v.to_string()),
                        Ok(ValueRef::Real(v)) => Some(v.to_string()),
                        Ok(ValueRef::Text(t)) => Some(clean(&String::from_utf8_lossy(t))),
                        Ok(ValueRef::Blob(b)) => Some(format!("<binario {} bytes>", b.len())),
                    })
                    .collect(),
            );
        }
        rs.affected = Some(rs.rows.len() as u64);
        rs.elapsed = start.elapsed();
        Ok(rs)
    }

    /// Every row of a query, a batch at a time.
    pub fn stream(&mut self, sql: &str, stop: &AtomicBool, sink: &mut Sink<'_>) -> Result<(), StreamErr> {
        let mut stmt = self.conn.prepare(sql).map_err(|e| StreamErr::Db(err(e)))?;
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        let n = names.len();
        sink(Chunk::Columns(names, vec![false; n])).map_err(StreamErr::Write)?;
        let mut rows = stmt.raw_query();
        let mut batch: Vec<Row> = Vec::with_capacity(BATCH);
        while let Some(r) = rows.next().map_err(|e| StreamErr::Db(err(e)))? {
            batch.push(
                (0..n)
                    .map(|i| match r.get_ref(i) {
                        Ok(ValueRef::Null) | Err(_) => None,
                        Ok(ValueRef::Integer(v)) => Some(v.to_string()),
                        Ok(ValueRef::Real(v)) => Some(v.to_string()),
                        Ok(ValueRef::Text(t)) => Some(String::from_utf8_lossy(t).into_owned()),
                        Ok(ValueRef::Blob(b)) => Some(format!("0x{}", b.iter().map(|x| format!("{x:02X}")).collect::<String>())),
                    })
                    .collect(),
            );
            if batch.len() >= BATCH {
                if stop.load(Ordering::Relaxed) {
                    return Err(StreamErr::Stopped);
                }
                sink(Chunk::Rows(std::mem::take(&mut batch))).map_err(StreamErr::Write)?;
            }
        }
        if !batch.is_empty() {
            sink(Chunk::Rows(batch)).map_err(StreamErr::Write)?;
        }
        Ok(())
    }

    pub fn info(&mut self) -> Result<ServerInfo, DbErr> {
        let v: String = self.conn.query_row("select sqlite_version()", [], |r| r.get(0)).map_err(err)?;
        Ok(ServerInfo { version: format!("SQLite {v}"), user: "demo".into(), database: "tienda".into(), can_write: true, server_read_only: false })
    }

    pub fn tables(&mut self) -> Result<Vec<TableItem>, DbErr> {
        let mut st =
            self.conn.prepare("select name, type from sqlite_master where type in ('table','view') and name not like 'sqlite_%' order by name").map_err(err)?;
        let out = st
            .query_map([], |r| {
                let kind: String = r.get(1)?;
                Ok(TableItem { name: r.get(0)?, view: kind == "view", writable: kind == "table", estimate: None })
            })
            .map_err(err)?
            .filter_map(Result::ok)
            .collect();
        Ok(out)
    }

    pub fn columns(&mut self) -> Vec<(String, Vec<String>)> {
        let names: Vec<String> = self.tables().map(|t| t.into_iter().map(|t| t.name).collect()).unwrap_or_default();
        names
            .into_iter()
            .map(|t| {
                let cols = self.table(&t).map(|m| m.columns.into_iter().map(|c| c.name).collect()).unwrap_or_default();
                (t, cols)
            })
            .collect()
    }

    /// The diagram of the shop: every table with its columns and the keys between them.
    pub fn relations(&mut self) -> Result<tblr_domain::diagram::Diagram, DbErr> {
        let sep = super::LIST_SEP.to_string();
        let (mut tables, mut cols, mut fks) = (Vec::new(), Vec::new(), Vec::new());
        for t in self.tables()? {
            let meta = self.table(&t.name)?;
            for c in &meta.columns {
                cols.push((t.name.clone(), c.name.clone(), c.data_type.clone(), c.pk));
            }
            for f in &meta.fks {
                // the target reads table(column)
                let (to, to_cols) = f.target.split_once('(').map(|(a, b)| (a.to_string(), b.trim_end_matches(')').to_string())).unwrap_or((f.target.clone(), String::new()));
                fks.push((t.name.clone(), f.columns.replace(", ", &sep), to, to_cols.replace(", ", &sep)));
            }
            tables.push((t.name, t.view));
        }
        Ok(super::diagram(tables, cols, fks))
    }

    pub fn table(&mut self, table: &str) -> Result<TableMeta, DbErr> {
        let q = Engine::Demo.quote(table);
        let mut meta = TableMeta::default();
        {
            let mut st = self.conn.prepare(&format!("pragma table_info({q})")).map_err(err)?;
            let cols = st
                .query_map([], |r| {
                    Ok(ColumnInfo {
                        name: r.get(1)?,
                        data_type: r.get::<_, String>(2)?.to_lowercase(),
                        nullable: r.get::<_, i64>(3)? == 0,
                        default: r.get(4)?,
                        pk: r.get::<_, i64>(5)? > 0,
                        fk: None,
                        comment: None,
                        generated: false,
                    })
                })
                .map_err(err)?;
            meta.columns = cols.filter_map(Result::ok).collect();
        }
        {
            let mut st = self.conn.prepare(&format!("pragma index_list({q})")).map_err(err)?;
            let list: Vec<(String, bool, String)> =
                st.query_map([], |r| Ok((r.get(1)?, r.get::<_, i64>(2)? == 1, r.get(3)?))).map_err(err)?.filter_map(Result::ok).collect();
            for (name, unique, origin) in list {
                let mut st = self.conn.prepare(&format!("pragma index_info({})", Engine::Demo.quote(&name))).map_err(err)?;
                let cols: Vec<String> = st.query_map([], |r| r.get::<_, String>(2)).map_err(err)?.filter_map(Result::ok).collect();
                meta.indexes.push(IndexInfo { name, columns: format!("({})", cols.join(", ")), unique, primary: origin == "pk" });
            }
            if let Some(pk) = meta.columns.iter().find(|c| c.pk).filter(|_| !meta.indexes.iter().any(|i| i.primary)) {
                meta.indexes.insert(0, IndexInfo { name: "PRIMARY".into(), columns: format!("({})", pk.name), unique: true, primary: true });
            }
        }
        {
            let mut st = self.conn.prepare(&format!("pragma foreign_key_list({q})")).map_err(err)?;
            let fks: Vec<(i64, String, String, String, String)> =
                st.query_map([], |r| Ok((r.get(0)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(6)?))).map_err(err)?.filter_map(Result::ok).collect();
            for (id, target, from, to, on_delete) in fks {
                let t = format!("{target}({to})");
                if let Some(c) = meta.columns.iter_mut().find(|c| c.name == from) {
                    c.fk = Some(t.clone());
                }
                meta.fks.push(FkInfo { name: format!("fk_{table}_{id}"), columns: from, target: t, on_delete: on_delete.to_lowercase() });
            }
        }
        let mut st =
            self.conn.prepare("select sql from sqlite_master where tbl_name = ?1 and sql is not null order by type = 'table' desc, name").map_err(err)?;
        let parts: Vec<String> = st.query_map([table], |r| r.get::<_, String>(0)).map_err(err)?.filter_map(Result::ok).collect();
        meta.ddl = parts.join(";\n\n") + ";";
        Ok(meta)
    }
}

/// A small pseudo-random sequence, the same every time, so the demo always looks alike.
struct Seq(u64);
impl Seq {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn seed(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "create table clientes (
            id integer primary key,
            nombre text not null,
            email text unique,
            ciudad text,
            creado text not null default (datetime('now')),
            notas text
         );
         create table productos (
            id integer primary key,
            nombre text not null,
            precio numeric not null,
            stock integer not null default 0,
            datos text
         );
         create table pedidos (
            id integer primary key,
            cliente_id integer not null references clientes(id) on delete cascade,
            producto_id integer references productos(id),
            cantidad integer not null default 1,
            total numeric not null,
            estado text not null default 'pendiente',
            creado text not null
         );
         create index pedidos_cliente on pedidos(cliente_id);
         create index pedidos_estado_creado on pedidos(estado, creado);
         create table registro (momento text, nivel text, mensaje text);
         create view pedidos_grandes as
            select p.id, c.nombre as cliente, p.total, p.estado from pedidos p join clientes c on c.id = p.cliente_id where p.total > 100000;",
    )?;
    let nombres = [
        "Ana",
        "Beto",
        "Carolina",
        "Diego",
        "Elena",
        "Felipe",
        "Gabriela",
        "Héctor",
        "Isidora",
        "Joaquín",
        "Karen",
        "Luis",
        "María José",
        "Nicolás",
        "Olivia",
        "Pablo",
        "Renata",
        "Sebastián",
        "Trinidad",
        "Valentina",
    ];
    let apellidos = ["Rojas", "Muñoz", "González", "Pérez", "Soto", "Contreras", "Silva", "Martínez", "Sepúlveda", "Morales", "Fuentes", "Araya"];
    let ciudades = ["Santiago", "Valparaíso", "Concepción", "Lima", "Arequipa", "Temuco", "Antofagasta"];
    let estados = ["pendiente", "pagado", "enviado", "entregado", "cancelado"];
    let mut s = Seq(42);
    let tx = c.unchecked_transaction()?;
    {
        let mut ins = tx.prepare("insert into clientes (nombre, email, ciudad, creado, notas) values (?1, ?2, ?3, ?4, ?5)")?;
        for i in 0..240u64 {
            let n = nombres[s.next(nombres.len() as u64) as usize];
            let a = apellidos[s.next(apellidos.len() as u64) as usize];
            let nombre = format!("{n} {a}");
            let email = if i % 17 == 5 { None } else { Some(format!("{}.{}{}@example.com", n.to_lowercase().replace(' ', ""), a.to_lowercase(), i)) };
            let ciudad = if i % 11 == 3 {
                Some(String::new())
            } else if i % 13 == 7 {
                None
            } else {
                Some(ciudades[s.next(ciudades.len() as u64) as usize].to_string())
            };
            let creado = format!("2026-{:02}-{:02} {:02}:{:02}:00", 1 + s.next(11), 1 + s.next(28), s.next(24), s.next(60));
            let notas = match i % 9 {
                0 => Some("Prefiere que lo llamen en la tarde.\nDirección de despacho distinta a la de facturación.".to_string()),
                4 => Some(
                    "Cliente desde 2019; pidió factura electrónica con giro «comercio al por menor de artículos de oficina y papelería en general»."
                        .to_string(),
                ),
                _ => None,
            };
            ins.execute(rusqlite::params![nombre, email, ciudad, creado, notas])?;
        }
        let productos = [
            ("Cuaderno universitario", 2490),
            ("Lápiz pasta azul", 390),
            ("Mochila 30 L", 34990),
            ("Audífonos inalámbricos", 59990),
            ("Silla de escritorio", 129990),
            ("Monitor 27\"", 219990),
            ("Teclado mecánico", 74990),
            ("Lámpara LED", 18990),
        ];
        let mut ins = tx.prepare("insert into productos (nombre, precio, stock, datos) values (?1, ?2, ?3, ?4)")?;
        for (i, (n, p)) in productos.iter().enumerate() {
            let datos = format!(
                "{{\"color\": \"{}\", \"garantia_meses\": {}, \"etiquetas\": [\"oficina\", \"{}\"]}}",
                ["negro", "azul", "gris"][i % 3],
                6 + i * 3,
                if *p > 50000 { "premium" } else { "básico" }
            );
            ins.execute(rusqlite::params![n, p, s.next(200) as i64, datos])?;
        }
        let mut ins = tx.prepare("insert into pedidos (cliente_id, producto_id, cantidad, total, estado, creado) values (?1, ?2, ?3, ?4, ?5, ?6)")?;
        for _ in 0..1200u64 {
            let prod = 1 + s.next(8) as i64;
            let cant = 1 + s.next(4) as i64;
            let precio = [2490, 390, 34990, 59990, 129990, 219990, 74990, 18990][(prod - 1) as usize];
            let creado = format!("2026-{:02}-{:02} {:02}:{:02}:00", 1 + s.next(11), 1 + s.next(28), s.next(24), s.next(60));
            ins.execute(rusqlite::params![1 + s.next(240) as i64, prod, cant, precio * cant, estados[s.next(5) as usize], creado])?;
        }
        let mut ins = tx.prepare("insert into registro values (?1, ?2, ?3)")?;
        for i in 0..40u64 {
            ins.execute(rusqlite::params![
                format!("2026-12-03 09:{:02}:{:02}", i, s.next(60)),
                ["info", "aviso", "error"][s.next(3) as usize],
                format!("tarea {} terminada", i + 1)
            ])?;
        }
    }
    tx.commit()
}
