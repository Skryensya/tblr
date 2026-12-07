//! Dumps, in the background, on a connection of their own (through the session's tunnel, which they keep open
//! while they run): the rows are read a batch at a time and written as they come, so memory stays flat whatever
//! the size. The file is written as name.part and takes its name only once it's whole; if the dump fails or is
//! stopped, the .part is removed and nothing is left. A file that already exists is never touched.

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use tblr_application::ports::{Event, Output, Request, Stopper};
use tblr_domain::catalog::{TableItem, TableMeta, TableRef};
use tblr_domain::connection::Engine;
use tblr_domain::dialect::{count_rows, select_rows};
use tblr_domain::dump::{self, Progress, RowWriter, Source, Spec, Update};
use tblr_domain::error::{DbErr, ErrKind};
use tblr_domain::export::Format;
use tblr_domain::results::Row;
use tokio::runtime::Handle;

use super::{BATCH, Chunk, Client, ConnectError, Endpoint, StreamErr};
use crate::files::{local_time, log_error, now_secs};

/// Starts a dump; its updates go to the screen's channel. The flag stops it.
pub(super) fn spawn(rt: &Handle, ep: Arc<Endpoint>, tx: Sender<Event>, job: u64, spec: Spec) -> Stopper {
    let stop = Stopper::default();
    let flag = stop.clone();
    rt.spawn(async move {
        let update = run(&ep, &tx, job, &spec, &flag).await;
        let _ = tx.send(Event::Dump { job, update });
    });
    stop
}

enum Fail {
    Msg(String),
    Stopped,
}

impl From<StreamErr> for Fail {
    fn from(e: StreamErr) -> Fail {
        match e {
            StreamErr::Db(e) if e.kind == ErrKind::Canceled => Fail::Stopped,
            StreamErr::Db(e) => Fail::Msg(e.msg),
            StreamErr::Write(m) => Fail::Msg(m),
            StreamErr::Stopped => Fail::Stopped,
        }
    }
}

impl From<DbErr> for Fail {
    fn from(e: DbErr) -> Fail {
        Fail::from(StreamErr::Db(e))
    }
}

async fn run(ep: &Endpoint, tx: &Sender<Event>, job: u64, spec: &Spec, stop: &AtomicBool) -> Update {
    let mut out = match Out::create(&spec.file) {
        Ok(o) => o,
        Err(e) => return Update::Failed(e),
    };
    let mut rep = Reporter { tx: tx.clone(), job, last: Instant::now() - Duration::from_secs(1) };
    let res = match &spec.source {
        Source::Rows { columns, rows } => in_memory(&mut out, &mut rep, spec, columns, rows, stop),
        source => {
            rep.stage("conectando…");
            match ep.connect().await {
                Ok((mut client, _)) => {
                    let e = ep.profile.engine;
                    match source {
                        Source::Table { table, filter, order, pk } => {
                            one_table(&mut client, e, &mut out, &mut rep, spec.format, table, filter, order, pk, stop).await
                        }
                        Source::Query { sql, schema } => query(&mut client, e, &mut out, &mut rep, spec.format, sql, schema.as_deref(), stop).await,
                        Source::Database { name, schemas } => database(&mut client, e, &mut out, &mut rep, name, schemas, stop).await,
                        Source::Rows { .. } => unreachable!(),
                    }
                }
                Err(ConnectError::Ssh(e)) => Err(Fail::Msg(e.message())),
                Err(ConnectError::Db(e)) => Err(Fail::Msg(e.msg)),
            }
        }
    };
    let (rows, bytes) = (out.rows, out.bytes);
    match res {
        Ok(notes) => match out.finish() {
            Ok(()) => Update::Done { rows, bytes: fs::metadata(&spec.file).map_or(bytes, |m| m.len()), notes },
            Err(e) => Update::Failed(e),
        },
        Err(Fail::Stopped) => {
            out.discard();
            Update::Stopped
        }
        Err(Fail::Msg(m)) => {
            out.discard();
            log_error("dump", &format!("{}: {m}", spec.file));
            Update::Failed(m)
        }
    }
}

// ---- the file --------------------------------------------------------------- //

/// Where the bytes go: the file as they are, or one entry of a zip (when the name ends in .zip).
enum Sink {
    Plain(BufWriter<File>),
    Zip(zip::ZipWriter<BufWriter<File>>),
}

impl Sink {
    fn write_all(&mut self, b: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::Plain(f) => f.write_all(b),
            Sink::Zip(z) => z.write_all(b),
        }
    }

    /// Closes it (the zip's directory goes at the end) and makes sure it is on the disk.
    fn close(self) -> Result<(), String> {
        let words = |e: &dyn std::fmt::Display| format!("No pude escribir el archivo: {e}");
        let mut f = match self {
            Sink::Plain(f) => f,
            Sink::Zip(z) => z.finish().map_err(|e| words(&e))?,
        };
        f.flush().map_err(|e| words(&io_words(&e)))?;
        f.get_ref().sync_all().map_err(|e| words(&io_words(&e)))
    }
}

/// A file name ending in .zip is written compressed, with the name without it inside (tienda.sql.zip holds
/// tienda.sql).
fn zipped(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let stem = name.strip_suffix(".zip").or_else(|| name.strip_suffix(".ZIP"))?;
    Some(if stem.is_empty() { "dump".into() } else { stem.to_string() })
}

struct Out {
    file: Option<Sink>,
    part: PathBuf,
    path: PathBuf,
    bytes: u64,
    rows: u64,
}

fn io_words(e: &std::io::Error) -> String {
    let raw = e.to_string();
    if raw.contains("No space left") {
        "el disco se llenó".into()
    } else if e.kind() == std::io::ErrorKind::PermissionDenied {
        "no tengo permiso para escribir en esa carpeta".into()
    } else {
        raw
    }
}

impl Out {
    fn create(file: &str) -> Result<Out, String> {
        let path = PathBuf::from(file);
        if path.exists() {
            return Err(format!("{file} ya existe: no lo sobrescribo"));
        }
        let mut part = path.clone().into_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        let f = OpenOptions::new().write(true).create_new(true).open(&part).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("Ya hay un {} (quizás de un dump que se cortó): bórralo o elige otro nombre", part.display())
            } else {
                format!("No pude crear {}: {}", part.display(), io_words(&e))
            }
        })?;
        let f = BufWriter::with_capacity(1 << 20, f);
        let sink = match zipped(&path) {
            Some(inside) => {
                let mut z = zip::ZipWriter::new(f);
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
                z.start_file(inside, opts).map_err(|e| format!("No pude crear el zip: {e}"))?;
                Sink::Zip(z)
            }
            None => Sink::Plain(f),
        };
        Ok(Out { file: Some(sink), part, path, bytes: 0, rows: 0 })
    }

    fn write(&mut self, s: &str) -> Result<(), String> {
        if s.is_empty() {
            return Ok(());
        }
        let f = self.file.as_mut().ok_or("el archivo ya se cerró")?;
        f.write_all(s.as_bytes()).map_err(|e| format!("No pude escribir el archivo: {}", io_words(&e)))?;
        self.bytes += s.len() as u64;
        Ok(())
    }

    /// The .part takes its name: never over a file that appeared meanwhile.
    fn finish(mut self) -> Result<(), String> {
        if let Some(f) = self.file.take() {
            f.close()?;
        }
        match fs::hard_link(&self.part, &self.path) {
            Ok(()) => {
                let _ = fs::remove_file(&self.part);
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Err(format!("{} apareció mientras tanto: no lo sobrescribo. El dump quedó en {}", self.path.display(), self.part.display()))
            }
            // a disk without hard links: a rename, after checking again
            Err(_) if !self.path.exists() => fs::rename(&self.part, &self.path).map_err(|e| format!("No pude dejar el archivo en su lugar: {}", io_words(&e))),
            Err(e) => Err(format!("No pude dejar el archivo en su lugar: {}", io_words(&e))),
        }
    }

    fn discard(mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.part);
    }
}

// ---- telling how it goes ------------------------------------------------------ //

struct Reporter {
    tx: Sender<Event>,
    job: u64,
    last: Instant,
}

impl Reporter {
    fn stage(&mut self, s: &str) {
        let _ = self.tx.send(Event::Dump { job: self.job, update: Update::Stage(s.into()) });
    }

    /// At most every 150 ms, unless it's a new step.
    fn progress(&mut self, p: &Progress, now: bool) {
        if now || self.last.elapsed() >= Duration::from_millis(150) {
            self.last = Instant::now();
            let _ = self.tx.send(Event::Dump { job: self.job, update: Update::Progress(p.clone()) });
        }
    }
}

// ---- the kinds of dump ------------------------------------------------------- //

/// Rows into the file through a writer made when the columns are known; how many went.
#[allow(clippy::too_many_arguments)]
async fn copy(
    client: &mut Client,
    sql: &str,
    out: &mut Out,
    rep: &mut Reporter,
    progress: &mut Progress,
    stop: &AtomicBool,
    make: &(dyn Fn(Vec<String>, Vec<bool>) -> RowWriter + Send + Sync),
) -> Result<u64, Fail> {
    let mut writer: Option<RowWriter> = None;
    let mut n = 0u64;
    {
        let mut sink = |c: Chunk| -> Result<(), String> {
            match c {
                Chunk::Columns(cols, bin) => {
                    let w = make(cols, bin);
                    out.write(&w.begin())?;
                    writer = Some(w);
                }
                Chunk::Rows(rows) => {
                    let w = writer.as_mut().ok_or("llegaron filas sin columnas")?;
                    out.write(&w.rows(&rows))?;
                    let k = rows.len() as u64;
                    n += k;
                    out.rows += k;
                    progress.rows += k;
                    progress.bytes = out.bytes;
                    rep.progress(progress, false);
                }
            }
            Ok(())
        };
        client.stream(sql, stop, &mut sink).await?;
    }
    if let Some(w) = &writer {
        out.write(&w.end()).map_err(Fail::Msg)?;
    }
    progress.bytes = out.bytes;
    Ok(n)
}

/// One snapshot for the whole dump, so tables read at different moments still agree with each other.
async fn snapshot(client: &mut Client, e: Engine) {
    let sql = match e {
        Engine::Postgres => "BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY",
        Engine::Mysql => "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY",
        Engine::Demo => return,
    };
    if let Err(err) = client.query(sql, 1).await {
        log_error("dump", &format!("sin una sola foto de la base: {}", err.msg));
    }
}

fn in_memory(out: &mut Out, rep: &mut Reporter, spec: &Spec, columns: &[String], rows: &[Row], stop: &AtomicBool) -> Result<Vec<String>, Fail> {
    let mut w = RowWriter::new(spec.format, Engine::Postgres, "tabla", columns.to_vec(), Vec::new());
    let mut p = Progress { total: Some(rows.len() as u64), ..Default::default() };
    out.write(&w.begin()).map_err(Fail::Msg)?;
    for chunk in rows.chunks(BATCH) {
        if stop.load(Ordering::Relaxed) {
            return Err(Fail::Stopped);
        }
        out.write(&w.rows(chunk)).map_err(Fail::Msg)?;
        out.rows += chunk.len() as u64;
        p.rows = out.rows;
        p.bytes = out.bytes;
        rep.progress(&p, false);
    }
    out.write(&w.end()).map_err(Fail::Msg)?;
    Ok(Vec::new())
}

async fn meta(client: &mut Client, t: &TableRef) -> Result<TableMeta, DbErr> {
    match client.run(&Request::Table { schema: t.schema.clone(), table: t.name.clone() }).await? {
        Output::Table(m) => Ok(m),
        _ => Ok(TableMeta::default()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn one_table(
    client: &mut Client,
    e: Engine,
    out: &mut Out,
    rep: &mut Reporter,
    format: Format,
    table: &TableRef,
    filter: &str,
    order: &Option<(String, bool)>,
    pk: &[String],
    stop: &AtomicBool,
) -> Result<Vec<String>, Fail> {
    snapshot(client, e).await;
    let (skip, overriding) = if format == Format::Insert { dump::insert_shape(&meta(client, table).await?.columns) } else { (Vec::new(), false) };
    rep.stage("contando filas…");
    let total = match client.run(&Request::Count { sql: count_rows(e, table, filter) }).await? {
        Output::Count(n) => Some(n.max(0) as u64),
        _ => None,
    };
    let mut p = Progress { total, ..Default::default() };
    rep.progress(&p, true);
    let sql = select_rows(e, table, filter, order.as_ref().map(|(c, d)| (c.as_str(), *d)), pk, None);
    let name = e.table(table);
    copy(client, &sql, out, rep, &mut p, stop, &|cols, bin| RowWriter::new(format, e, &name, cols, bin).skip(&skip).overriding(overriding)).await?;
    Ok(Vec::new())
}

#[allow(clippy::too_many_arguments)]
async fn query(
    client: &mut Client,
    e: Engine,
    out: &mut Out,
    rep: &mut Reporter,
    format: Format,
    sql: &str,
    schema: Option<&str>,
    stop: &AtomicBool,
) -> Result<Vec<String>, Fail> {
    if let Some(s) = schema {
        client.run(&Request::Use { schema: s.into() }).await?;
    }
    rep.stage("ejecutando la consulta…");
    let mut p = Progress::default();
    copy(client, sql, out, rep, &mut p, stop, &|cols, bin| RowWriter::new(format, e, "tabla", cols, bin)).await?;
    Ok(Vec::new())
}

/// A value of the first row of a query.
async fn first(client: &mut Client, sql: &str) -> Result<Vec<Option<String>>, DbErr> {
    Ok(client.query(sql, 1).await?.rows.into_iter().next().unwrap_or_default())
}

/// Whole: its structure and data as SQL that rebuilds it in an empty database. Tables first (without foreign keys
/// in PostgreSQL, which are added at the end), each followed by its rows in INSERTs of 100; then the views, each
/// after those it reads from; then the sequences where they were.
async fn database(client: &mut Client, e: Engine, out: &mut Out, rep: &mut Reporter, name: &str, schemas: &[String], stop: &AtomicBool) -> Result<Vec<String>, Fail> {
    rep.stage("leyendo la estructura…");
    snapshot(client, e).await;
    let mut items: Vec<(String, TableItem)> = Vec::new();
    for s in schemas {
        if let Output::Tables(ts) = client.run(&Request::Tables { schema: s.clone() }).await? {
            items.extend(ts.into_iter().map(|t| (s.clone(), t)));
        }
    }
    let (tables, views): (Vec<_>, Vec<_>) = items.into_iter().partition(|(_, t)| !t.view);
    let n = tables.len() + views.len();
    let estimates: Option<u64> = tables.iter().map(|(_, t)| t.estimate.map(|x| x.max(0) as u64)).sum();
    let mut p = Progress { total: estimates.filter(|t| *t > 0), ..Default::default() };
    let mut notes = Vec::new();
    out.write(&dump::preamble(e, name, &local_time(now_secs()), n)).map_err(Fail::Msg)?;

    // PostgreSQL: the schemas and the sequences the tables' defaults use
    let mut sequences: Vec<String> = Vec::new();
    if e == Engine::Postgres {
        for r in client.query("select extname from pg_extension where extname <> 'plpgsql' order by 1", 1000).await?.rows {
            if let Some(x) = r.into_iter().next().flatten() {
                out.write(&format!("CREATE EXTENSION IF NOT EXISTS {};\n", e.quote(&x))).map_err(Fail::Msg)?;
            }
        }
        for s in schemas.iter().filter(|s| *s != "public") {
            out.write(&format!("CREATE SCHEMA IF NOT EXISTS {};\n", e.quote(s))).map_err(Fail::Msg)?;
        }
        types(client, e, out, schemas).await?;
        for s in schemas {
            let sql = format!(
                "select c.relname, q.seqstart::text, q.seqincrement::text, q.seqmin::text, q.seqmax::text, q.seqcycle::text \
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace join pg_sequence q on q.seqrelid = c.oid \
                 where c.relkind = 'S' and n.nspname = {} \
                 and not exists (select 1 from pg_depend d where d.objid = c.oid and d.deptype = 'i') order by 1",
                e.literal(s)
            );
            for r in client.query(&sql, 100_000).await?.rows {
                let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
                let seq = e.table(&TableRef::new(s, &g(0)));
                let cycle = if g(5) == "true" { "CYCLE" } else { "NO CYCLE" };
                out.write(&format!("CREATE SEQUENCE IF NOT EXISTS {seq} START WITH {} INCREMENT BY {} MINVALUE {} MAXVALUE {} {cycle};\n", g(1), g(2), g(3), g(4)))
                    .map_err(Fail::Msg)?;
                sequences.push(seq);
            }
        }
    }

    let mut fks: Vec<(String, String)> = Vec::new();
    let mut identities: Vec<(String, String)> = Vec::new();
    for (i, (schema, t)) in tables.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err(Fail::Stopped);
        }
        let tref = TableRef::new(schema, &t.name);
        let tname = dump::script_name(e, &tref);
        p.table = Some((i + 1, n, t.name.clone()));
        rep.progress(&p, true);
        let m = match meta(client, &tref).await {
            Ok(m) => m,
            Err(err) if err.kind == ErrKind::Connection => return Err(Fail::Msg(err.msg)),
            Err(err) => {
                notes.push(format!("{}: {}", t.name, err.msg));
                out.write(&format!("\n-- {tname}: no se pudo leer su estructura ({})\n", one_line(&err.msg))).map_err(Fail::Msg)?;
                continue;
            }
        };
        out.write(&dump::section(&format!("Tabla {tname}"))).map_err(Fail::Msg)?;
        let ddl = match e {
            Engine::Postgres => {
                let (ddl, keys) = dump::split_foreign_keys(&m.ddl);
                fks.extend(keys.into_iter().map(|k| (tname.clone(), k)));
                ddl
            }
            _ => m.ddl.clone(),
        };
        out.write(&dump::statement(&ddl)).map_err(Fail::Msg)?;
        out.write("\n").map_err(Fail::Msg)?;
        let (skip, overriding) = dump::insert_shape(&m.columns);
        identities.extend(m.columns.iter().filter(|c| c.data_type.contains("AS IDENTITY")).map(|c| (tname.clone(), c.name.clone())));
        let sql = select_rows(e, &tref, "", None, &m.primary_key(), None);
        let before = p.rows;
        let res = copy(client, &sql, out, rep, &mut p, stop, &|cols, bin| RowWriter::new(Format::Insert, e, &tname, cols, bin).skip(&skip).batch(100).overriding(overriding)).await;
        match res {
            Ok(_) => {}
            Err(Fail::Msg(msg)) if p.rows == before && !msg.contains("escribir") && !msg.contains("conexión") => {
                notes.push(format!("{}: {msg}", t.name));
                out.write(&format!("-- {tname}: no se pudieron leer sus filas ({})\n", one_line(&msg))).map_err(Fail::Msg)?;
            }
            Err(f) => return Err(f),
        }
    }

    // the views, each after those it reads from
    let mut defs: Vec<(String, String)> = Vec::new();
    for (k, (schema, v)) in views.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err(Fail::Stopped);
        }
        p.table = Some((tables.len() + k + 1, n, v.name.clone()));
        rep.progress(&p, true);
        match meta(client, &TableRef::new(schema, &v.name)).await {
            Ok(m) => defs.push((v.name.clone(), if e == Engine::Mysql { dump::without_definer(&m.ddl) } else { m.ddl })),
            Err(err) if err.kind == ErrKind::Connection => return Err(Fail::Msg(err.msg)),
            Err(err) => notes.push(format!("{}: {}", v.name, err.msg)),
        }
    }
    if !defs.is_empty() {
        out.write(&dump::section("Vistas")).map_err(Fail::Msg)?;
        for (_, ddl) in dump::order_views(defs) {
            out.write(&(dump::statement(&ddl) + "\n")).map_err(Fail::Msg)?;
        }
    }

    if e == Engine::Postgres {
        if !sequences.is_empty() || !identities.is_empty() {
            out.write(&dump::section("Secuencias, donde iban")).map_err(Fail::Msg)?;
        }
        for seq in &sequences {
            let r = first(client, &format!("select last_value::text, is_called::text from {seq}")).await?;
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            out.write(&format!("SELECT pg_catalog.setval({}, {}, {});\n", e.literal(seq), g(0), g(1) == "true")).map_err(Fail::Msg)?;
        }
        for (t, c) in &identities {
            out.write(&format!(
                "SELECT pg_catalog.setval(pg_get_serial_sequence({}, {}), coalesce(max({}), 0) + 1, false) FROM {t};\n",
                e.literal(t),
                e.literal(c),
                e.quote(c)
            ))
            .map_err(Fail::Msg)?;
        }
        if !fks.is_empty() {
            out.write(&dump::section("Llaves foráneas")).map_err(Fail::Msg)?;
            for (t, k) in &fks {
                out.write(&format!("ALTER TABLE {t} ADD {k};\n")).map_err(Fail::Msg)?;
            }
        }
    }
    out.write(&dump::epilogue(e)).map_err(Fail::Msg)?;
    if e != Engine::Demo {
        let _ = client.query("COMMIT", 1).await;
    }
    p.table = None;
    rep.progress(&p, true);
    Ok(notes)
}

/// PostgreSQL's own types the tables use: enums, then domains (which may be over an enum), then composite types.
async fn types(client: &mut Client, e: Engine, out: &mut Out, schemas: &[String]) -> Result<(), Fail> {
    let list = schemas.iter().map(|s| e.literal(s)).collect::<Vec<_>>().join(", ");
    if list.is_empty() {
        return Ok(());
    }
    let enums = format!(
        "select format('%I.%I', n.nspname, t.typname), string_agg(quote_literal(x.enumlabel), ', ' order by x.enumsortorder) \
         from pg_type t join pg_namespace n on n.oid = t.typnamespace join pg_enum x on x.enumtypid = t.oid \
         where n.nspname in ({list}) group by n.nspname, t.typname order by 1"
    );
    let domains = format!(
        "select format('%I.%I', n.nspname, t.typname), format_type(t.typbasetype, t.typtypmod), t.typnotnull::text, t.typdefault, \
         (select string_agg('CONSTRAINT ' || quote_ident(c.conname) || ' ' || pg_get_constraintdef(c.oid), ' ' order by c.conname) \
          from pg_constraint c where c.contypid = t.oid) \
         from pg_type t join pg_namespace n on n.oid = t.typnamespace where t.typtype = 'd' and n.nspname in ({list}) order by 1"
    );
    let composites = format!(
        "select format('%I.%I', n.nspname, t.typname), \
         (select string_agg(quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod), ', ' order by a.attnum) \
          from pg_attribute a where a.attrelid = t.typrelid and a.attnum > 0 and not a.attisdropped) \
         from pg_type t join pg_namespace n on n.oid = t.typnamespace join pg_class c on c.oid = t.typrelid \
         where t.typtype = 'c' and c.relkind = 'c' and n.nspname in ({list}) order by 1"
    );
    let g = |r: &Row, i: usize| r.get(i).cloned().flatten().unwrap_or_default();
    let mut text = String::new();
    for r in client.query(&enums, 100_000).await?.rows {
        text += &format!("CREATE TYPE {} AS ENUM ({});\n", g(&r, 0), g(&r, 1));
    }
    for r in client.query(&domains, 100_000).await?.rows {
        let mut d = format!("CREATE DOMAIN {} AS {}", g(&r, 0), g(&r, 1));
        if !g(&r, 3).is_empty() {
            d += &format!(" DEFAULT {}", g(&r, 3));
        }
        if g(&r, 2) == "true" {
            d += " NOT NULL";
        }
        if !g(&r, 4).is_empty() {
            d += &format!(" {}", g(&r, 4));
        }
        text += &format!("{d};\n");
    }
    for r in client.query(&composites, 100_000).await?.rows {
        text += &format!("CREATE TYPE {} AS ({});\n", g(&r, 0), g(&r, 1));
    }
    if !text.is_empty() {
        out.write(&(dump::section("Tipos") + &text)).map_err(Fail::Msg)?;
    }
    Ok(())
}

fn one_line(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::super::connect;
    use super::*;
    use tblr_application::ports::Session;
    use tblr_domain::connection::Profile;

    /// The demo shop is one SQLite in memory shared by its connections: one test at a time seeds it.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn demo() -> (tokio::runtime::Runtime, std::sync::mpsc::Receiver<Event>, Session) {
        open(Profile::demo(), None)
    }

    fn open(p: Profile, pw: Option<&str>) -> (tokio::runtime::Runtime, std::sync::mpsc::Receiver<Event>, Session) {
        crate::files::test_home();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        connect(rt.handle(), p, pw.map(String::from), false, 1, tx);
        loop {
            match rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                Event::Connected { session, .. } => return (rt, rx, session),
                Event::Failed { msg, .. } => panic!("{msg}"),
                _ => {}
            }
        }
    }

    /// Runs a dump to its end: how it ended, and every update on the way.
    fn finish(rx: &std::sync::mpsc::Receiver<Event>, job: u64) -> (Update, Vec<Update>) {
        let mut seen = Vec::new();
        loop {
            if let Event::Dump { job: j, update } = rx.recv_timeout(Duration::from_secs(30)).expect("the dump ends") {
                if j != job {
                    continue;
                }
                match update {
                    Update::Done { .. } | Update::Failed(_) | Update::Stopped => return (update, seen),
                    u => seen.push(u),
                }
            }
        }
    }

    fn count(c: &rusqlite::Connection, t: &str) -> i64 {
        c.query_row(&format!("select count(*) from \"{t}\""), [], |r| r.get(0)).unwrap()
    }

    /// The whole demo shop as SQL, read back into an empty SQLite: the same tables with the same rows, and the view.
    #[test]
    fn a_database_dump_restores_in_an_empty_one() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let (_rt, rx, mut s) = demo();
        let dir = crate::files::home().join("dumps");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tienda.sql").to_string_lossy().into_owned();
        let spec = Spec {
            source: Source::Database { name: "tienda".into(), schemas: vec!["main".into()] },
            format: Format::Insert,
            file: file.clone(),
            label: "tienda".into(),
        };
        s.db.dump(1, spec.clone());
        let (end, updates) = finish(&rx, 1);
        let Update::Done { rows, bytes, notes } = end else { panic!("{end:?}") };
        assert!(notes.is_empty(), "{notes:?}");
        assert!(rows > 100 && bytes > 1000, "{rows} {bytes}");
        assert!(updates.iter().any(|u| matches!(u, Update::Progress(p) if p.table.is_some())), "it tells which table it's on");
        assert!(!PathBuf::from(format!("{file}.part")).exists(), "the .part took its name");

        let script = fs::read_to_string(&file).unwrap();
        let fresh = rusqlite::Connection::open_in_memory().unwrap();
        fresh.execute_batch(&script).unwrap_or_else(|e| panic!("the dump doesn't restore: {e}"));
        let shop = rusqlite::Connection::open_with_flags(
            "file:tblr_demo?mode=memory&cache=shared",
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        shop.execute_batch("PRAGMA read_uncommitted = 1;").unwrap();
        let tables: Vec<String> = {
            let mut st = shop.prepare("select name from sqlite_master where type = 'table' and name not like 'sqlite_%'").unwrap();
            st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
        };
        assert!(tables.len() >= 3, "{tables:?}");
        for t in &tables {
            assert_eq!(count(&fresh, t), count(&shop, t), "{t}");
        }
        let views: i64 = fresh.query_row("select count(*) from sqlite_master where type = 'view'", [], |r| r.get(0)).unwrap();
        assert!(views >= 1);

        // never over a file that exists
        s.db.dump(2, spec);
        let (end, _) = finish(&rx, 2);
        assert!(matches!(&end, Update::Failed(m) if m.contains("ya existe")), "{end:?}");
    }

    /// A table to CSV, every row; stopping one midway leaves nothing behind.
    #[test]
    fn a_table_dump_and_stopping_one() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let (_rt, rx, mut s) = demo();
        let dir = crate::files::home().join("dumps-tabla");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clientes.csv").to_string_lossy().into_owned();
        let table = TableRef::new("main", "clientes");
        let spec = Spec {
            source: Source::Table { table, filter: String::new(), order: None, pk: vec!["id".into()] },
            format: Format::Csv,
            file: file.clone(),
            label: "clientes".into(),
        };
        s.db.dump(1, spec.clone());
        let (end, updates) = finish(&rx, 1);
        let Update::Done { rows, .. } = end else { panic!("{end:?}") };
        let text = fs::read_to_string(&file).unwrap();
        // records end at a line break outside quotes (a note may have its own)
        let mut quoted = false;
        let records = text.chars().filter(|c| {
            if *c == '"' {
                quoted = !quoted;
            }
            *c == '\n' && !quoted
        });
        assert_eq!(records.count() as u64, rows + 1, "a header and every row");
        assert!(updates.iter().any(|u| matches!(u, Update::Progress(p) if p.total == Some(rows))), "the total is the table's count");

        let other = dir.join("parado.csv").to_string_lossy().into_owned();
        let stop = s.db.dump(2, Spec { file: other.clone(), ..spec });
        stop.store(true, Ordering::Relaxed);
        let (end, _) = finish(&rx, 2);
        // a small table may be done before the flag is seen; either way nothing half-written stays
        assert!(matches!(end, Update::Stopped | Update::Done { .. }), "{end:?}");
        assert!(!PathBuf::from(format!("{other}.part")).exists());
        if end == Update::Stopped {
            assert!(!PathBuf::from(&other).exists());
        }
    }

    fn ask(s: &mut Session, rx: &std::sync::mpsc::Receiver<Event>, req: Request) -> Result<Output, DbErr> {
        let id = s.db.send(tblr_application::ports::Lane::Work, req);
        loop {
            if let Event::Reply { id: got, result, .. } = rx.recv_timeout(Duration::from_secs(60)).expect("a reply") {
                if got == id {
                    return result;
                }
            }
        }
    }

    fn sql(s: &mut Session, rx: &std::sync::mpsc::Receiver<Event>, q: &str) -> Vec<Row> {
        match ask(s, rx, Request::Query { sql: q.into(), cap: 1_000_000 }) {
            Ok(Output::Rows(r)) => r.rows,
            other => panic!("{q}: {other:?}"),
        }
    }

    /// Every user table of the database with its rows, and how many views and foreign keys it has.
    fn census(e: Engine, s: &mut Session, rx: &std::sync::mpsc::Receiver<Event>) -> (Vec<(String, String)>, String) {
        let (list, objects) = match e {
            Engine::Postgres => (
                "select table_schema || '.' || table_name, format('%I.%I', table_schema, table_name) from information_schema.tables \
                 where table_type = 'BASE TABLE' and table_schema not in ('pg_catalog', 'information_schema') order by 1",
                "select (select count(*) from pg_views where schemaname not in ('pg_catalog','information_schema')) || ' vistas, ' || \
                 (select count(*) from pg_matviews) || ' materializadas, ' || (select count(*) from pg_constraint where contype = 'f') || ' llaves, ' || \
                 (select count(*) from pg_indexes where schemaname not in ('pg_catalog','information_schema')) || ' índices'",
            ),
            _ => (
                "select table_name, concat('`', table_name, '`') from information_schema.tables where table_schema = database() and table_type = 'BASE TABLE' order by 1",
                "select concat((select count(*) from information_schema.views where table_schema = database()), ' vistas, ', \
                 (select count(*) from information_schema.referential_constraints where constraint_schema = database()), ' llaves, ', \
                 (select count(*) from information_schema.statistics where table_schema = database()), ' columnas indexadas')",
            ),
        };
        let tables = sql(s, rx, list);
        let mut out = Vec::new();
        for t in tables {
            let (name, q) = (t[0].clone().unwrap(), t[1].clone().unwrap());
            let n = sql(s, rx, &format!("select count(*) from {q}"));
            out.push((name, n[0][0].clone().unwrap()));
        }
        let o = sql(s, rx, objects)[0][0].clone().unwrap();
        (out, o)
    }

    /// Against the README's servers with the empresa database: dumped whole, read back into a new database with
    /// tblr's own statement splitter, it has the same tables with the same rows, views, keys and indexes; and new
    /// rows still get fresh ids (the sequences came along).
    #[test]
    fn live_database_dump_restores() {
        if std::env::var_os("TBLR_LIVE").is_none() {
            return;
        }
        for (e, port, user) in [(Engine::Postgres, 55432, "postgres"), (Engine::Mysql, 53306, "root")] {
            let profile = |db: &str| Profile {
                id: format!("dump-{e:?}"),
                name: "dump".into(),
                engine: e,
                host: "127.0.0.1".into(),
                port,
                user: user.into(),
                database: db.into(),
                ..Default::default()
            };
            let (_rt, rx, mut s) = open(profile("empresa"), Some("secreto"));
            let schemas: Vec<String> = match e {
                Engine::Postgres => sql(&mut s, &rx, "select nspname from pg_namespace where nspname !~ '^pg_' and nspname <> 'information_schema' order by 1")
                    .into_iter()
                    .map(|r| r[0].clone().unwrap())
                    .collect(),
                _ => vec!["empresa".into()],
            };
            let dir = crate::files::home().join(format!("live-{e:?}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join("empresa.sql").to_string_lossy().into_owned();
            let started = Instant::now();
            s.db.dump(1, Spec { source: Source::Database { name: "empresa".into(), schemas }, format: Format::Insert, file: file.clone(), label: "empresa".into() });
            let (end, updates) = finish(&rx, 1);
            let Update::Done { rows, bytes, notes } = end else { panic!("{e:?}: {end:?}") };
            println!("{e:?}: {rows} filas, {}, {} actualizaciones, en {:?}, avisos {notes:?}", dump::size(bytes), updates.len(), started.elapsed());
            assert!(notes.is_empty(), "{notes:?}");
            let (before, objects) = census(e, &mut s, &rx);

            let restore = "tblr_restaurada";
            sql(&mut s, &rx, &format!("drop database if exists {restore}"));
            sql(&mut s, &rx, &format!("create database {restore}"));
            let (_rt2, rx2, mut r) = open(profile(restore), Some("secreto"));
            let script = fs::read_to_string(&file).unwrap();
            for st in tblr_domain::sql::statements(&script, e) {
                let one = &script[st.start..st.end];
                if one.trim().is_empty() || one.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("--")) {
                    continue;
                }
                if let Err(err) = ask(&mut r, &rx2, Request::Query { sql: one.to_string(), cap: 1 }) {
                    panic!("{e:?}: the dump doesn't restore at\n{}\n{}", &one[..one.len().min(400)], err.msg);
                }
            }
            let (after, objects2) = census(e, &mut r, &rx2);
            assert_eq!(before, after, "{e:?}: the same tables with the same rows");
            assert_eq!(objects, objects2, "{e:?}: views, keys and indexes");
            println!("{e:?}: {} tablas iguales; {objects}", after.len());
            // the sequences came along: a new row gets an id after the ones that came
            let (t, insert) = match e {
                Engine::Postgres => ("public.paises", "insert into public.ciudades (pais, nombre) values ('CL', 'Prueba') returning id"),
                _ => ("paises", "insert into ciudades (pais, nombre) values ('CL', 'Prueba')"),
            };
            let _ = t;
            let res = ask(&mut r, &rx2, Request::Query { sql: insert.into(), cap: 1 });
            assert!(res.is_ok(), "{e:?}: {res:?}");
            drop(r);
            sql(&mut s, &rx, &format!("drop database if exists {restore}"));
        }
    }

    /// Through the README's SSH server: the dump opens its own connection through the session's tunnel.
    #[test]
    fn live_dump_through_ssh() {
        let (Some(_), Ok(key)) = (std::env::var_os("TBLR_LIVE"), std::env::var("TBLR_SSH_KEY")) else { return };
        crate::files::test_home();
        let kh = crate::files::home().join("known_hosts_dump");
        unsafe { std::env::set_var("TBLR_KNOWN_HOSTS", &kh) };
        let p = Profile {
            id: "dump-ssh".into(),
            name: "ssh".into(),
            engine: Engine::Postgres,
            host: "tblr-pg".into(),
            port: 5432,
            user: "postgres".into(),
            database: "empresa".into(),
            ssh: Some(tblr_domain::connection::SshRoute { host: "127.0.0.1".into(), user: "tblr".into(), port: 52222, key }),
            ..Default::default()
        };
        // a new server stops to be trusted first
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        connect(rt.handle(), p.clone(), Some("secreto".into()), false, 1, tx);
        loop {
            match rx.recv_timeout(Duration::from_secs(40)).unwrap() {
                Event::Failed { hostkey: Some(k), .. } => {
                    crate::ssh::trust(&k).unwrap();
                    break;
                }
                Event::Failed { msg, .. } => panic!("{msg}"),
                Event::Connected { .. } => break,
                _ => {}
            }
        }
        let (_rt, rx, mut s) = open(p, Some("secreto"));
        let dir = crate::files::home().join("ssh-dump");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pedidos.json").to_string_lossy().into_owned();
        let table = TableRef::new("ventas", "pedidos");
        s.db.dump(1, Spec { source: Source::Table { table, filter: String::new(), order: None, pk: vec![] }, format: Format::Json, file: file.clone(), label: "pedidos".into() });
        let (end, _) = finish(&rx, 1);
        let Update::Done { rows, .. } = end else { panic!("{end:?}") };
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v.as_array().unwrap().len() as u64, rows);
        assert!(rows > 1000, "{rows}");
    }
}
