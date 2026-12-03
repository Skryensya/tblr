//! What tblr keeps, all in ~/.tblr (or TBLR_HOME):
//!
//! - `conexiones.toml`: the connections, a text file you can edit by hand (tblr reads it again when the window
//!   comes back to the front). Passwords are never in it: they go in the Keychain (secret.rs).
//! - `ajustes.toml`: what you chose (theme, the tree's width, the last connection). Nothing private.
//! - `historial/<conexión>.jsonl`: the SQL you ran, newest last.
//! - `guardadas.toml`: the queries you saved with a name.
//! - `borradores/<conexión>/<n>.sql`: what you were writing in each query tab.
//! - `errors.log`: what went wrong, one line each.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::theme::ConnColor;

pub fn home() -> PathBuf {
    if let Some(d) = std::env::var_os("TBLR_HOME") {
        return PathBuf::from(d);
    }
    let h = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    h.join(".tblr")
}

fn ensure(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
}

/// Writes a file readable only by you, through a temporary one so a crash never leaves it half written.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        ensure(p);
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(data)?;
    }
    fs::rename(tmp, path)
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---- connections ------------------------------------------------------- //

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Postgres,
    Mysql,
    /// Made-up data in SQLite, to see tblr without a database (tblr demo).
    Demo,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::Postgres => "PostgreSQL",
            Engine::Mysql => "MySQL",
            Engine::Demo => "Demo",
        }
    }
    pub fn default_port(self) -> u16 {
        match self {
            Engine::Postgres => 5432,
            Engine::Mysql => 3306,
            Engine::Demo => 0,
        }
    }
}

/// TLS to the database: auto tries it and goes on without it if the server has none (and doesn't check the
/// certificate, as libpq's sslmode=prefer); requerido checks the certificate; no never uses it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tls {
    #[default]
    Auto,
    Requerido,
    No,
}

impl Tls {
    pub const ALL: [Tls; 3] = [Tls::Auto, Tls::Requerido, Tls::No];
    pub fn label(self) -> &'static str {
        match self {
            Tls::Auto => "auto",
            Tls::Requerido => "requerido",
            Tls::No => "no",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ssh {
    /// A Host of ~/.ssh/config, or a server's name or address.
    pub host: String,
    #[serde(default, rename = "usuario", skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default, rename = "puerto", skip_serializing_if = "is_zero")]
    pub port: u16,
    #[serde(default, rename = "llave", skip_serializing_if = "String::is_empty")]
    pub key: String,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}
fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    #[serde(rename = "nombre")]
    pub name: String,
    #[serde(rename = "motor")]
    pub engine: Engine,
    pub host: String,
    #[serde(rename = "puerto")]
    pub port: u16,
    #[serde(rename = "usuario")]
    pub user: String,
    #[serde(default, rename = "base")]
    pub database: String,
    #[serde(default, rename = "solo_lectura", skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "is_default_color")]
    pub color: ConnColor,
    #[serde(default)]
    pub tls: Tls,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<Ssh>,
}

fn is_default_color(c: &ConnColor) -> bool {
    *c == ConnColor::Ninguno
}

impl Profile {
    pub fn demo() -> Profile {
        Profile {
            id: "demo".into(),
            name: "Demo".into(),
            engine: Engine::Demo,
            host: "datos inventados".into(),
            user: "demo".into(),
            database: "tienda".into(),
            ..Default::default()
        }
    }

    /// user@host:port/base, and the SSH server it goes through.
    pub fn summary(&self) -> String {
        if self.engine == Engine::Demo {
            return "datos inventados, en memoria".into();
        }
        let mut s = String::new();
        if !self.user.is_empty() {
            s += &self.user;
            s += "@";
        }
        s += &self.host;
        if self.port != 0 && self.port != self.engine.default_port() {
            s += &format!(":{}", self.port);
        }
        if !self.database.is_empty() {
            s += "/";
            s += &self.database;
        }
        if let Some(ssh) = &self.ssh {
            s += " · por SSH ";
            s += &ssh.host;
        }
        s
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default, rename = "conexion")]
    conexion: Vec<Profile>,
}

pub fn profiles_path() -> PathBuf {
    home().join("conexiones.toml")
}

pub fn load_profiles() -> Result<Vec<Profile>, String> {
    let data = match fs::read_to_string(profiles_path()) {
        Ok(d) => d,
        Err(_) => return Ok(Vec::new()),
    };
    let f: ProfilesFile =
        toml::from_str(&data).map_err(|e| format!("{} no se pudo leer: {}", profiles_path().display(), one_line(&e.to_string())))?;
    let mut out = f.conexion;
    for p in &mut out {
        if p.id.is_empty() {
            p.id = new_id();
        }
        if p.port == 0 {
            p.port = p.engine.default_port();
        }
    }
    Ok(out)
}

pub fn save_profiles(ps: &[Profile]) -> Result<(), String> {
    let f = ProfilesFile { conexion: ps.to_vec() };
    let mut text = String::from(
        "# Conexiones de tblr. Se puede editar a mano; las contraseñas no van aquí: están en el Llavero.\n\n",
    );
    text += &toml::to_string_pretty(&f).map_err(|e| e.to_string())?;
    write_private(&profiles_path(), text.as_bytes()).map_err(|e| format!("no pude guardar las conexiones: {e}"))
}

pub fn new_id() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}", t & 0xffff_ffff_ffff)
}

// ---- settings ---------------------------------------------------------- //

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, rename = "tema", skip_serializing_if = "String::is_empty")]
    pub theme: String, // "oscuro", "claro", "mono"; empty: what the system uses
    #[serde(default, rename = "ancho_arbol", skip_serializing_if = "is_zero")]
    pub tree_width: u16,
    #[serde(default, rename = "ultima_conexion", skip_serializing_if = "String::is_empty")]
    pub last: String,
    #[serde(default, rename = "esquemas_del_sistema", skip_serializing_if = "is_false")]
    pub show_system: bool,
}

impl Settings {
    pub fn load() -> Settings {
        fs::read_to_string(home().join("ajustes.toml")).ok().and_then(|d| toml::from_str(&d).ok()).unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(t) = toml::to_string_pretty(self) {
            if let Err(e) = write_private(&home().join("ajustes.toml"), t.as_bytes()) {
                log_error("ajustes", &e.to_string());
            }
        }
    }
}

// ---- history and saved queries ------------------------------------------ //

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub ts: i64,
    pub sql: String,
    pub ok: bool,
    pub ms: u64,
    #[serde(default)]
    pub rows: Option<u64>,
}

const HISTORY_MAX: usize = 1000;

fn history_path(conn: &str) -> PathBuf {
    home().join("historial").join(format!("{}.jsonl", safe_name(conn)))
}

pub fn add_history(conn: &str, e: &HistoryEntry) {
    let path = history_path(conn);
    if let Some(p) = path.parent() {
        ensure(p);
    }
    let line = match serde_json::to_string(e) {
        Ok(l) => l,
        Err(_) => return,
    };
    let res = fs::OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| writeln!(f, "{line}"));
    if let Err(err) = res {
        log_error("historial", &err.to_string());
        return;
    }
    // trimmed now and then, so it never grows without end
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let mut all = load_history(conn);
            let cut = all.len().saturating_sub(HISTORY_MAX);
            all.drain(..cut);
            let text: String = all.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
            let _ = write_private(&path, text.as_bytes());
        }
    }
}

/// The history, oldest first.
pub fn load_history(conn: &str) -> Vec<HistoryEntry> {
    fs::read_to_string(history_path(conn))
        .map(|d| d.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    #[serde(rename = "nombre")]
    pub name: String,
    pub sql: String,
    #[serde(default, rename = "conexion", skip_serializing_if = "String::is_empty")]
    pub conn: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SavedFile {
    #[serde(default, rename = "consulta")]
    consulta: Vec<Saved>,
}

pub fn load_saved() -> Vec<Saved> {
    fs::read_to_string(home().join("guardadas.toml"))
        .ok()
        .and_then(|d| toml::from_str::<SavedFile>(&d).ok())
        .map(|f| f.consulta)
        .unwrap_or_default()
}

pub fn store_saved(all: &[Saved]) -> Result<(), String> {
    let text = toml::to_string_pretty(&SavedFile { consulta: all.to_vec() }).map_err(|e| e.to_string())?;
    write_private(&home().join("guardadas.toml"), text.as_bytes()).map_err(|e| e.to_string())
}

// ---- drafts ------------------------------------------------------------ //

pub fn drafts_dir(conn: &str) -> PathBuf {
    home().join("borradores").join(safe_name(conn))
}

/// The query tabs' drafts of a connection, by their number.
pub fn load_drafts(conn: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = fs::read_dir(drafts_dir(conn))
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    let n: u32 = name.strip_suffix(".sql")?.parse().ok()?;
                    Some((n, fs::read_to_string(e.path()).ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|d| d.0);
    out
}

pub fn save_draft(conn: &str, n: u32, text: &str) {
    let path = drafts_dir(conn).join(format!("{n}.sql"));
    if let Err(e) = write_private(&path, text.as_bytes()) {
        log_error("borrador", &e.to_string());
    }
}

pub fn drop_draft(conn: &str, n: u32) {
    let _ = fs::remove_file(drafts_dir(conn).join(format!("{n}.sql")));
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

// ---- the error log ----------------------------------------------------- //

const ERR_LOG_MAX: u64 = 1 << 20;
static LOG_LOCK: Mutex<()> = Mutex::new(());

/// errors.log keeps what went wrong, to look at later: one line each, with when and where from. Past 1 MB it moves
/// to errors.log.1. Nothing is ever printed over the screen.
pub fn log_error(wher: &str, msg: &str) {
    let _g = LOG_LOCK.lock();
    let dir = home();
    ensure(&dir);
    let path = dir.join("errors.log");
    if fs::metadata(&path).map(|m| m.len() > ERR_LOG_MAX).unwrap_or(false) {
        let _ = fs::rename(&path, dir.join("errors.log.1"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} [{}] {}", local_time(now_secs()), wher, one_line(msg));
    }
}

pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "2026-12-03 10:15:00" in local time.
pub fn local_time(ts: i64) -> String {
    let (y, mo, d, h, mi, s) = local_parts(ts);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

pub fn local_parts(ts: i64) -> (i32, u32, u32, u32, u32, u32) {
    unsafe {
        let t: libc::time_t = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        (tm.tm_year + 1900, tm.tm_mon as u32 + 1, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
    }
}

/// When something happened, in words: "10:15" today, "Ayer 10:15", "lun 1 dic", "3 dic 2025".
pub fn when(ts: i64) -> String {
    let now = now_secs();
    let (y, mo, d, h, mi, _) = local_parts(ts);
    let (ny, nmo, nd, ..) = local_parts(now);
    let (yy, ymo, yd, ..) = local_parts(now - 86400);
    const MONTHS: [&str; 12] = ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic"];
    if (y, mo, d) == (ny, nmo, nd) {
        format!("{h:02}:{mi:02}")
    } else if (y, mo, d) == (yy, ymo, yd) {
        format!("Ayer {h:02}:{mi:02}")
    } else if y == ny {
        format!("{d} {}", MONTHS[(mo - 1) as usize])
    } else {
        format!("{d} {} {y}", MONTHS[(mo - 1) as usize])
    }
}

// ---- restarting in place ------------------------------------------------ //

/// ctrl+r (⌘⇧R through a terminal keybind) restarts tblr, say after rebuilding it, and comes back where you were:
/// the same connection, tabs and selection. Where you were travels through a pipe the new process inherits; the
/// passwords stay in the Keychain.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Resume {
    pub conn: String,
    pub database: String,
    pub tabs: Vec<ResumeTab>,
    pub active: usize,
    pub expanded: Vec<String>,
    pub focus: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResumeTab {
    pub schema: String,
    pub table: String, // empty: a query tab
    pub view: u8,
    pub draft: u32,
}

const RESUME_ENV: &str = "TBLR_RESUME_FD";

pub fn restart_self(st: &Resume) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    let payload = serde_json::to_vec(st).unwrap_or_default();
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let (r, w) = (fds[0], fds[1]);
    unsafe {
        libc::write(w, payload.as_ptr() as *const libc::c_void, payload.len());
        libc::close(w);
    }
    // r is inherited across exec: pipe() doesn't set close-on-exec
    let err = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env(RESUME_ENV, r.to_string()).exec();
    Err(err)
}

pub fn resumed() -> Option<Resume> {
    let v = std::env::var(RESUME_ENV).ok()?;
    unsafe { std::env::remove_var(RESUME_ENV) };
    let fd: i32 = v.parse().ok()?;
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n <= 0 {
            break;
        }
        data.extend_from_slice(&buf[..n as usize]);
        if data.len() > 1 << 20 {
            break;
        }
    }
    unsafe { libc::close(fd) };
    serde_json::from_slice(&data).ok()
}

/// Tests keep everything in one temporary folder, and secrets out of the Keychain.
#[cfg(test)]
pub fn test_home() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("tblr-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        unsafe {
            std::env::set_var("TBLR_HOME", &dir);
            std::env::set_var("TBLR_NO_KEYCHAIN", "1");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_round_trip_without_passwords() {
        test_home();
        let p = Profile {
            id: "a1".into(),
            name: "Producción".into(),
            engine: Engine::Mysql,
            host: "db.interno".into(),
            port: 3306,
            user: "app".into(),
            database: "tienda".into(),
            read_only: true,
            color: ConnColor::Rojo,
            tls: Tls::Auto,
            ssh: Some(Ssh { host: "bastion".into(), user: "ubuntu".into(), port: 0, key: String::new() }),
        };
        save_profiles(&[p.clone()]).unwrap();
        let text = fs::read_to_string(profiles_path()).unwrap();
        assert!(text.contains("nombre = \"Producción\""), "{text}");
        assert!(text.contains("solo_lectura = true"));
        assert!(!text.contains("password") && !text.contains("secreto"), "no passwords in the file");
        assert_eq!(load_profiles().unwrap(), vec![p]);
    }
}
