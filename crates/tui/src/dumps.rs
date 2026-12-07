//! Dumps on screen: starting one (a table, a query's result, a whole database), the list of them with their
//! progress (D), and the mark on the top bar that says how they go from anywhere: running with its percentage,
//! written, or failed until it's looked at.

use std::path::PathBuf;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use tblr_application::dumps::{Job, State, rows_word, thousands};
use tblr_application::workspace::TabKind;
use tblr_domain::catalog::TableRef;
use tblr_domain::connection::Engine;
use tblr_domain::dump::{self, Source, Spec};
use tblr_domain::export::Format;
use tblr_infrastructure::{desktop, files};
use unicode_width::UnicodeWidthStr;

use crate::app::{Action, App, Menu, MenuItem, Modal, Prompt, PromptKind, tilde, untilde};
use crate::grid::cut;
use crate::text::Input;
use crate::theme::{self, dim, th};
use crate::ui::{boxed, fill, put, spans, wrap};

/// The list of dumps, open.
#[derive(Debug, Default)]
pub struct Panel {
    pub sel: usize,
    /// Where each job was drawn, for the mouse.
    pub rows: Vec<(Rect, usize)>,
    pub area: Rect,
}

const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn spinner() -> &'static str {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    SPIN[(ms / 100) as usize % SPIN.len()]
}

/// Where a file goes by default: Downloads, or here.
fn default_dir() -> PathBuf {
    let downloads = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Downloads")).filter(|d| d.is_dir());
    downloads.unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

/// A path typed for a new file: where it goes, or why not.
pub fn new_file(typed: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(untilde(typed));
    if typed.trim().is_empty() {
        return Err("Escribe dónde guardarlo".into());
    }
    if path.is_dir() {
        return Err("Esa es una carpeta: agrega el nombre del archivo".into());
    }
    if path.exists() {
        return Err("Ese archivo ya existe: elige otro nombre".into());
    }
    if !path.parent().is_some_and(|d| d.as_os_str().is_empty() || d.is_dir()) {
        return Err("Esa carpeta no existe".into());
    }
    let mut part = path.clone().into_os_string();
    part.push(".part");
    if PathBuf::from(&part).exists() {
        return Err(format!("Ya hay un {} de un dump que se cortó: bórralo o elige otro nombre", tilde(&part.to_string_lossy())));
    }
    // a folder that can't be written says so here, with the path still in the field to fix
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&part) {
        Ok(_) => {
            let _ = std::fs::remove_file(&part);
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Err("No puedo escribir en esa carpeta".into()),
        Err(e) if e.raw_os_error() == Some(30) => return Err("Esa carpeta es de solo lectura".into()),
        Err(e) => return Err(format!("No puedo escribir ahí: {e}")),
    }
    Ok(if path.is_absolute() { path } else { std::env::current_dir().unwrap_or_default().join(path) })
}

impl App {
    // ---- starting ----------------------------------------------------------- //

    /// The items that save to a file in the background, for a menu.
    pub fn dump_items(&self, table: Option<TableRef>) -> Vec<MenuItem> {
        let mut items = Vec::new();
        for f in Format::ALL {
            let t = table.clone();
            items.push(Menu::item(format!("Guardar como {}…", f.label()), "", move |a| a.ask_dump_file(f, t)));
        }
        items.push(Menu::sep());
        items.push(Menu::item(self.database_label(), "", |a| a.ask_database_dump(None)));
        items.push(Menu::item("Ver los dumps", "D", |a| a.open_dumps()));
        items
    }

    fn database_label(&self) -> String {
        match self.engine() {
            Engine::Mysql => "Dump de la base (SQL)…".into(),
            _ => "Dump de toda la base (SQL)…".into(),
        }
    }

    /// Asks where to save a tab's rows (or a tree's table, given).
    pub fn ask_dump_file(&mut self, format: Format, table: Option<TableRef>) {
        let Some(o) = self.ws() else { return };
        let stem = match (&table, o.active_id().and_then(|id| o.ws.tab(id))) {
            (Some(t), _) => t.name.clone(),
            (None, Some(tab)) => match &tab.kind {
                TabKind::Table(t) => t.table.name.clone(),
                TabKind::Query(q) => format!("consulta-{}", q.n),
                TabKind::Diagram(_) => {
                    self.say("Un diagrama no tiene filas que guardar");
                    return;
                }
            },
            (None, None) => {
                self.say("Abre una tabla o ejecuta una consulta primero");
                return;
            }
        };
        // compressed unless the name is changed to one without .zip
        let path = files::free_path(&default_dir(), &stem, &format!("{}.zip", format.ext()));
        self.prompt = Some(Prompt {
            title: format!("Guardar como {}", format.label()),
            label: "Guardar en".into(),
            hint: "⏎ empieza en segundo plano (D muestra cómo va) · .zip comprime, sin .zip queda tal cual · un archivo que ya existe no se toca".into(),
            input: Input::new(&tilde(&path.to_string_lossy())),
            err: None,
            kind: PromptKind::DumpFile { format, table },
        });
    }

    /// Asks where to save a whole database (in MySQL, this schema or the connection's).
    pub fn ask_database_dump(&mut self, schema: Option<String>) {
        let Some(o) = self.ws() else { return };
        let e = o.ws.engine();
        let mysql_schema = schema.or_else(|| o.tree_selected().and_then(|r| o.tree_schema(r)));
        let spec = o.ws.database_spec(String::new(), mysql_schema.as_deref());
        let Source::Database { name, schemas } = &spec.source else { return };
        let today = files::local_time(files::now_secs()).chars().take(10).collect::<String>();
        let path = files::free_path(&default_dir(), &format!("{name}-{today}"), "sql.zip");
        let what = match e {
            Engine::Postgres => format!("{} esquema{} de {name}", schemas.len(), if schemas.len() == 1 { "" } else { "s" }),
            _ => format!("la base {name}"),
        };
        self.prompt = Some(Prompt {
            title: format!("Dump de {name} (SQL)"),
            label: "Guardar en".into(),
            hint: format!(
                "Estructura y datos de {what}: tablas, vistas, índices, llaves y secuencias. Sin funciones, triggers ni permisos · .zip comprime, sin .zip queda tal cual · ⏎ empieza en segundo plano"
            ),
            input: Input::new(&tilde(&path.to_string_lossy())),
            err: None,
            kind: PromptKind::DumpDatabase { schema: mysql_schema },
        });
    }

    /// Asks which .sql or .zip to read.
    pub fn ask_open_script(&mut self) {
        if self.ws().is_none() {
            self.say("Abre una conexión primero");
            return;
        }
        let dir = format!("{}/", tilde(&default_dir().to_string_lossy()));
        self.prompt = Some(Prompt {
            title: "Abrir un script".into(),
            label: "Archivo".into(),
            hint: "Un .sql, o un .zip con un .sql adentro · se abre en una consulta nueva y F6 la ejecuta, preguntando antes si borra o cambia todo".into(),
            input: Input::new(&dir),
            err: None,
            kind: PromptKind::OpenScript,
        });
    }

    /// The field said which file: it opens in a new query tab, or the field stays open with why not.
    pub fn open_script_done(&mut self, mut p: Prompt) {
        let typed = p.input.value();
        let path = PathBuf::from(untilde(typed.trim()));
        match files::read_script(&path) {
            Ok(text) => {
                let n = tblr_domain::sql::statements(&text, self.engine()).len();
                self.new_query(&text);
                if let Some(ed) = self.editor() {
                    ed.goto(0);
                }
                self.say_long(format!("{} abierto: {n} sentencia(s) · F6 las ejecuta", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            Err(e) => {
                p.err = Some(e);
                self.prompt = Some(p);
            }
        }
    }

    /// The field said where: it starts, or the field stays open with why not.
    pub fn dump_prompt_done(&mut self, mut p: Prompt) {
        let path = match new_file(&p.input.value()) {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(e) => {
                p.err = Some(e);
                self.prompt = Some(p);
                return;
            }
        };
        let spec = match &p.kind {
            PromptKind::DumpFile { format, table: Some(t) } => Ok((
                Spec { source: Source::Table { table: t.clone(), filter: String::new(), order: None, pk: Vec::new() }, format: *format, file: path, label: t.name.clone() },
                None,
            )),
            PromptKind::DumpFile { format, table: None } => match self.ws().and_then(|o| o.active_id().map(|id| o.ws.dump_spec(id, *format, path))) {
                Some(r) => r,
                None => Err("No hay una pestaña abierta".into()),
            },
            PromptKind::DumpDatabase { schema } => match self.ws() {
                Some(o) => Ok((o.ws.database_spec(path, schema.as_deref()), None)),
                None => return,
            },
            _ => return,
        };
        match spec {
            Ok((spec, note)) => self.start_dump(spec, note),
            Err(e) => self.say_long(e),
        }
    }

    fn start_dump(&mut self, spec: Spec, note: Option<String>) {
        let label = format!("{} ({})", spec.label, spec.what());
        let Some(o) = self.open.get_mut(self.current) else { return };
        self.dumps.start(&mut o.ws, spec);
        let first = self.dumps.jobs.len() == 1;
        let mut msg = format!("Dump de {label} en marcha");
        if let Some(n) = note {
            msg += &format!(" · {n}");
        }
        if first {
            msg += " · D muestra cómo va";
        }
        self.say_long(msg);
    }

    // ---- the list ------------------------------------------------------------ //

    pub fn open_dumps(&mut self) {
        self.menu = None;
        self.dumps.mark_seen();
        self.dumps_panel = Some(Panel::default());
    }

    fn chosen(&self) -> Option<&Job> {
        let p = self.dumps_panel.as_ref()?;
        self.dumps.jobs.get(p.sel)
    }

    pub fn dumps_key(&mut self, key: &str) {
        let n = self.dumps.jobs.len();
        let Some(p) = self.dumps_panel.as_mut() else { return };
        match key {
            "esc" | "q" | "D" => self.dumps_panel = None,
            "up" | "k" => p.sel = p.sel.saturating_sub(1),
            "down" | "j" => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            "enter" | "o" => self.reveal_chosen(),
            "y" => {
                if let Some(j) = self.chosen() {
                    let path = j.spec.file.clone();
                    match crate::app::copy_text(&path) {
                        Ok(()) => self.say("Ruta copiada"),
                        Err(e) => self.fail(e),
                    }
                }
            }
            "x" => self.ask_stop(),
            "r" => self.repeat_chosen(),
            "d" | "delete" | "backspace" => {
                let Some(j) = self.chosen() else { return };
                if j.running() {
                    self.say("Está en marcha: x lo detiene");
                    return;
                }
                let id = j.id;
                self.dumps.remove(id);
                if let Some(p) = self.dumps_panel.as_mut() {
                    p.sel = p.sel.min(self.dumps.jobs.len().saturating_sub(1));
                }
            }
            "C" => {
                self.dumps.clear_finished();
                if let Some(p) = self.dumps_panel.as_mut() {
                    p.sel = 0;
                }
            }
            _ => {}
        }
    }

    fn reveal_chosen(&mut self) {
        let Some(j) = self.chosen() else { return };
        match &j.state {
            State::Done { .. } => {
                let file = j.spec.file.clone();
                if let Err(e) = desktop::reveal(&file) {
                    self.fail(e);
                }
            }
            State::Running { .. } => self.say("Aún no termina: el archivo aparece cuando esté completo"),
            _ => self.say("No quedó ningún archivo: r lo repite"),
        }
    }

    fn ask_stop(&mut self) {
        let Some(j) = self.chosen() else { return };
        if !j.running() {
            self.say("Ya terminó");
            return;
        }
        let (id, label) = (j.id, format!("{} ({})", j.spec.label, j.spec.what()));
        let how = match j.fraction() {
            Some(f) => format!("Va en {} %.", (f * 100.0) as u32),
            None => String::new(),
        };
        self.modal = Some(Modal::danger(
            format!("¿Detener el dump de {label}?"),
            vec![format!("{how} Lo escrito hasta ahora se borra: no queda un archivo a medias.").trim().to_string()],
            "Detener",
            Box::new(move |a: &mut App| a.dumps.stop(id)),
        ));
    }

    fn repeat_chosen(&mut self) {
        let Some(j) = self.chosen() else { return };
        if matches!(j.state, State::Running { .. } | State::Done { .. }) {
            self.say("r repite un dump que falló o se detuvo");
            return;
        }
        let (spec, conn_id, conn) = (j.spec.clone(), j.conn_id.clone(), j.conn.clone());
        let Some(i) = self.open.iter().position(|o| o.ws.profile().id == conn_id) else {
            self.say_long(format!("Abre «{conn}» para repetirlo"));
            return;
        };
        if std::path::Path::new(&spec.file).exists() {
            self.say_long(format!("{} ya existe ahora: no lo sobrescribo", tilde(&spec.file)));
            return;
        }
        let label = format!("{} ({})", spec.label, spec.what());
        self.dumps.start(&mut self.open[i].ws, spec);
        if let Some(p) = self.dumps_panel.as_mut() {
            p.sel = 0;
        }
        self.say(format!("Dump de {label} otra vez en marcha"));
    }

    /// Leaving with dumps running: asks first, and their half-written files go.
    pub fn guard_dumps(&mut self, then: Action) -> bool {
        let running = self.dumps.running();
        if running.is_empty() {
            return false;
        }
        let names: Vec<String> = running
            .iter()
            .map(|j| match j.fraction() {
                Some(f) => format!("{} ({} %)", j.spec.label, (f * 100.0) as u32),
                None => j.spec.label.clone(),
            })
            .collect();
        let title = if names.len() == 1 { "Hay un dump en marcha".to_string() } else { format!("Hay {} dumps en marcha", names.len()) };
        self.modal = Some(Modal::danger(
            title,
            vec![format!("Si sales se cortan: {}. Lo escrito se borra.", names.join(", "))],
            "Cortarlos y salir",
            Box::new(move |a: &mut App| {
                for part in a.dumps.abandon() {
                    let _ = std::fs::remove_file(part);
                }
                then(a);
            }),
        ));
        true
    }
}

// ---- drawing ------------------------------------------------------------------ //

/// The mark on the top bar, when there's something to say: what's running and how far, or how the last ones ended
/// until they're looked at.
pub fn badge(app: &App) -> Option<(String, Style)> {
    let bar = theme::bar();
    let running = app.dumps.running();
    if !running.is_empty() {
        let pct = app.dumps.overall().map(|f| format!(" {} %", (f * 100.0) as u32));
        let what = if running.len() == 1 { "dump".to_string() } else { format!("{} dumps", running.len()) };
        let tail = match pct {
            Some(p) => p,
            None => {
                let rows: u64 = running.iter().map(|j| if let State::Running { progress, .. } = &j.state { progress.rows } else { 0 }).sum();
                format!(" · {}", rows_word(rows))
            }
        };
        return Some((format!(" {} {what}{tail} ", spinner()), bar.fg(th().accent).add_modifier(Modifier::BOLD)));
    }
    match app.dumps.unseen() {
        (_, bad) if bad > 0 => Some((if bad == 1 { " ✗ un dump falló ".into() } else { format!(" ✗ {bad} dumps fallaron ") }, bar.fg(th().error).add_modifier(Modifier::BOLD))),
        (ok, _) if ok > 0 => Some((if ok == 1 { " ✓ dump listo ".into() } else { format!(" ✓ {ok} dumps listos ") }, bar.fg(th().ok).add_modifier(Modifier::BOLD))),
        _ => None,
    }
}

/// A bar of w cells: filled up to the fraction, or a block that comes and goes when it can't be told.
fn bar(f: Option<f64>, w: usize) -> (String, String) {
    match f {
        Some(f) => {
            let full = ((f * w as f64).round() as usize).min(w);
            ("█".repeat(full), "░".repeat(w - full))
        }
        None => {
            let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) as usize;
            let span = w.saturating_sub(4).max(1);
            let pos = (ms / 120) % (span * 2);
            let at = if pos < span { pos } else { span * 2 - pos };
            (format!("{}{}", "░".repeat(at), "▓".repeat(4.min(w))), "░".repeat(w.saturating_sub(at + 4)))
        }
    }
}

/// The lines of a job: its title, how it goes, and where it goes.
fn job_lines(j: &Job, w: usize) -> Vec<Vec<(String, Style)>> {
    let t = th();
    let (mark, mark_st) = match &j.state {
        State::Running { .. } => (spinner().to_string(), theme::fg(t.accent)),
        State::Done { notes, .. } if !notes.is_empty() => ("✓".into(), theme::fg(t.warn)),
        State::Done { .. } => ("✓".into(), theme::fg(t.ok)),
        State::Failed(_) => ("✗".into(), theme::fg(t.error)),
        State::Stopped => ("■".into(), dim()),
    };
    let title = format!("{} · {}", j.spec.label, j.spec.what());
    let right = format!("{} ", j.conn);
    let room = w.saturating_sub(right.width() + 4);
    let head = vec![
        (format!(" {mark} "), mark_st.add_modifier(Modifier::BOLD)),
        (cut(&title, room), theme::strong()),
        (" ".repeat(room.saturating_sub(cut(&title, room).width()) + 1), Style::default()),
        (right, dim()),
    ];
    let mut out = vec![head];
    let pad = "   ".to_string();
    match &j.state {
        State::Running { stage, progress } => {
            let f = progress.fraction();
            let bw = (w / 3).clamp(10, 30);
            let (a, b) = bar(f, bw);
            let mut parts = vec![(pad.clone(), Style::default()), (a, theme::fg(t.accent)), (b, theme::fg(t.gray))];
            // with little room, speed and size give way first; how far and how long never do
            let mut facts: Vec<(u8, String)> = Vec::new();
            if let Some(f) = f {
                facts.push((0, format!("{} %", (f * 100.0) as u32)));
            }
            facts.push((
                1,
                match progress.total {
                    Some(total) if progress.table.is_none() => format!("{} de {}", thousands(progress.rows), rows_word(total)),
                    _ => rows_word(progress.rows),
                },
            ));
            facts.push((3, dump::size(progress.bytes)));
            if let Some(s) = j.speed() {
                facts.push((4, format!("{}/s", thousands(s))));
            }
            facts.push((0, match j.eta() {
                Some(eta) => format!("faltan ~{eta}"),
                None => dump::duration(j.took().as_secs()),
            }));
            let room = w.saturating_sub(3 + bw + 2);
            while facts.iter().map(|(_, s)| s.width() + 3).sum::<usize>() > room {
                let Some(worst) = facts.iter().enumerate().filter(|(_, (p, _))| *p > 0).max_by_key(|(_, (p, _))| *p).map(|(i, _)| i) else { break };
                facts.remove(worst);
            }
            let facts: Vec<String> = facts.into_iter().map(|(_, s)| s).collect();
            parts.push((format!("  {}", facts.join(" · ")), theme::text()));
            out.push(parts);
            let detail = match (stage, &progress.table) {
                (Some(s), _) => s.clone(),
                (None, Some((i, n, name))) => format!("tabla {i} de {n} · {name}"),
                (None, None) => "escribiendo…".into(),
            };
            out.push(vec![(pad.clone(), Style::default()), (cut(&detail, w.saturating_sub(4)), dim())]);
        }
        State::Done { rows, bytes, notes } => {
            let s = format!("Listo · {} · {} · en {}", rows_word(*rows), dump::size(*bytes), dump::duration(j.took().as_secs()));
            out.push(vec![(pad.clone(), Style::default()), (s, theme::fg(t.ok))]);
            for n in notes.iter().take(3) {
                out.push(vec![(pad.clone(), Style::default()), (cut(&format!("aviso: {n}"), w.saturating_sub(4)), theme::fg(t.warn))]);
            }
            if notes.len() > 3 {
                out.push(vec![(pad.clone(), Style::default()), (format!("y {} avisos más: van como comentarios en el archivo", notes.len() - 3), dim())]);
            }
        }
        State::Failed(msg) => {
            for l in wrap(&format!("Falló · {msg}"), w.saturating_sub(4)).into_iter().take(3) {
                out.push(vec![(pad.clone(), Style::default()), (l, theme::fg(t.error))]);
            }
            out.push(vec![(pad.clone(), Style::default()), ("No quedó ningún archivo a medias · r lo repite".into(), dim())]);
        }
        State::Stopped => out.push(vec![(pad.clone(), Style::default()), ("Detenido · no quedó ningún archivo · r lo repite".into(), dim())]),
    }
    let where_ = match &j.state {
        State::Done { .. } => tilde(&j.spec.file),
        _ => format!("→ {}", tilde(&j.spec.file)),
    };
    out.push(vec![(pad, Style::default()), (cut(&where_, w.saturating_sub(4)), dim())]);
    out
}

pub fn panel(buf: &mut Buffer, app: &mut App) {
    let w = app.w.saturating_sub(4).min(100);
    let h = app.h.saturating_sub(2);
    let r = Rect::new((app.w - w) / 2, 1, w, h);
    let running = app.dumps.running().len();
    let title = if running > 0 { format!("Dumps · {running} en marcha") } else { "Dumps".to_string() };
    let inner = boxed(buf, r, &title, th().accent);
    let iw = inner.width as usize;
    let mut rows = Vec::new();
    if app.dumps.jobs.is_empty() {
        let lines = [
            "Aún no hay dumps en esta sesión.".to_string(),
            String::new(),
            "x en una tabla o en el resultado de una consulta guarda todas sus filas (CSV, JSON, INSERT o Markdown).".into(),
            "m en el árbol, o x, hace el dump de toda la base en SQL.".into(),
            "Corren en segundo plano: puedes seguir trabajando, y aquí ves cómo van.".into(),
        ];
        let mut y = inner.y + 1;
        for l in lines {
            for part in wrap(&l, iw.saturating_sub(4)) {
                if y < inner.bottom() {
                    put(buf, inner.x + 2, y, inner.width.saturating_sub(4), &part, theme::text());
                }
                y += 1;
            }
        }
    } else {
        let sel = app.dumps_panel.as_ref().map(|p| p.sel).unwrap_or(0).min(app.dumps.jobs.len() - 1);
        let blocks: Vec<Vec<Vec<(String, Style)>>> = app.dumps.jobs.iter().map(|j| job_lines(j, iw)).collect();
        // the chosen one always shows: skip whole blocks above it if they don't fit
        let mut first = 0;
        let fits = |from: usize, to: usize| blocks[from..=to].iter().map(|b| b.len() + 1).sum::<usize>() <= inner.height as usize;
        while first < sel && !fits(first, sel) {
            first += 1;
        }
        let mut y = inner.y;
        if first > 0 {
            put(buf, inner.x + 1, y, inner.width, &format!("↑ {} más", first), dim());
            y += 1;
        }
        for (i, b) in blocks.iter().enumerate().skip(first) {
            if y + b.len() as u16 > inner.bottom() {
                let left = blocks.len() - i;
                if y < inner.bottom() {
                    put(buf, inner.x + 1, inner.bottom() - 1, inner.width, &format!("↓ {left} más"), dim());
                }
                break;
            }
            let area = Rect::new(inner.x, y, inner.width, b.len() as u16);
            if i == sel {
                fill(buf, area, Style::default().bg(th().rib));
            }
            for (k, line) in b.iter().enumerate() {
                let line: Vec<(String, Style)> = if i == sel { line.iter().map(|(s, st)| (s.clone(), st.bg(th().rib))).collect() } else { line.clone() };
                spans(buf, inner.x, y + k as u16, inner.width, &line);
            }
            rows.push((area, i));
            y += b.len() as u16 + 1;
        }
    }
    if let Some(p) = app.dumps_panel.as_mut() {
        p.rows = rows;
        p.area = r;
    }
}

/// The keys of the list, for the bottom line.
pub fn hints(app: &App) -> Vec<(String, String)> {
    let h = |k: &str, l: &str| (k.to_string(), l.to_string());
    let mut v = vec![h("↑↓", "elegir")];
    match app.chosen().map(|j| &j.state) {
        Some(State::Running { .. }) => v.push(h("x", "detener")),
        Some(State::Done { .. }) => v.extend([h("⏎", "mostrar en Finder"), h("d", "quitar")]),
        Some(_) => v.extend([h("r", "repetir"), h("d", "quitar")]),
        None => {}
    }
    if app.chosen().is_some() {
        v.push(h("y", "copiar ruta"));
    }
    if app.dumps.jobs.iter().any(|j| !j.running()) {
        v.push(h("C", "quitar los terminados"));
    }
    v.push(h("esc", "cerrar"));
    v
}
