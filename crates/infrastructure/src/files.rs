//! What tblr keeps, all in ~/.tblr (or TBLR_HOME):
//!
//! - `conexiones.toml`: the connections, a text file you can edit by hand (tblr reads it again when the window
//!   comes back to the front). Passwords are never in it: they go in the Keychain (keychain.rs).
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
use tblr_application::ports::{DraftStore, ErrorLog, HistoryStore, ProfileStore, SavedStore};
use tblr_domain::connection::{Engine, Profile, SshRoute, Tint, Tls};
use tblr_domain::history::{HistoryEntry, SavedQuery};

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

// ---- connections ------------------------------------------------------- //

/// conexiones.toml as written on disk: Spanish keys, as the person reads them when editing it by hand.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ProfileDto {
    #[serde(default)]
    id: String,
    nombre: String,
    motor: String,
    host: String,
    #[serde(default)]
    puerto: u16,
    #[serde(default)]
    usuario: String,
    #[serde(default)]
    base: String,
    #[serde(default, skip_serializing_if = "is_false")]
    solo_lectura: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    tls: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh: Option<SshDto>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SshDto {
    host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    usuario: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    puerto: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    llave: String,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}
fn is_false(b: &bool) -> bool {
    !*b
}

impl ProfileDto {
    fn into_domain(self) -> Result<Profile, String> {
        let engine = match self.motor.as_str() {
            "postgres" | "postgresql" => Engine::Postgres,
            "mysql" | "mariadb" => Engine::Mysql,
            other => return Err(format!("«{}» tiene motor «{other}»: usa postgres o mysql", self.nombre)),
        };
        let tint = match self.color.as_str() {
            "verde" => Tint::Green,
            "amarillo" => Tint::Yellow,
            "rojo" => Tint::Red,
            _ => Tint::None,
        };
        let tls = match self.tls.as_str() {
            "requerido" => Tls::Required,
            "no" => Tls::Off,
            _ => Tls::Auto,
        };
        Ok(Profile {
            id: if self.id.is_empty() { new_id() } else { self.id },
            name: self.nombre,
            port: if self.puerto == 0 { engine.default_port() } else { self.puerto },
            engine,
            host: self.host,
            user: self.usuario,
            database: self.base,
            read_only: self.solo_lectura,
            tint,
            tls,
            ssh: self.ssh.map(|s| SshRoute { host: s.host, user: s.usuario, port: s.puerto, key: s.llave }),
        })
    }

    fn from_domain(p: &Profile) -> ProfileDto {
        ProfileDto {
            id: p.id.clone(),
            nombre: p.name.clone(),
            motor: if p.engine == Engine::Mysql { "mysql" } else { "postgres" }.into(),
            host: p.host.clone(),
            puerto: p.port,
            usuario: p.user.clone(),
            base: p.database.clone(),
            solo_lectura: p.read_only,
            color: match p.tint {
                Tint::None => "",
                Tint::Green => "verde",
                Tint::Yellow => "amarillo",
                Tint::Red => "rojo",
            }
            .into(),
            tls: match p.tls {
                Tls::Auto => "auto",
                Tls::Required => "requerido",
                Tls::Off => "no",
            }
            .into(),
            ssh: p.ssh.as_ref().map(|s| SshDto { host: s.host.clone(), usuario: s.user.clone(), puerto: s.port, llave: s.key.clone() }),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ProfilesFile {
    #[serde(default)]
    conexion: Vec<ProfileDto>,
}

pub fn profiles_path() -> PathBuf {
    home().join("conexiones.toml")
}

/// The ProfileStore port: ~/.tblr/conexiones.toml.
pub struct TomlProfiles;

impl ProfileStore for TomlProfiles {
    fn load(&self) -> Result<Vec<Profile>, String> {
        let data = match fs::read_to_string(profiles_path()) {
            Ok(d) => d,
            Err(_) => return Ok(Vec::new()),
        };
        let f: ProfilesFile = toml::from_str(&data).map_err(|e| format!("{} no se pudo leer: {}", profiles_path().display(), one_line(&e.to_string())))?;
        f.conexion.into_iter().map(ProfileDto::into_domain).collect()
    }

    fn save(&self, ps: &[Profile]) -> Result<(), String> {
        let f = ProfilesFile { conexion: ps.iter().map(ProfileDto::from_domain).collect() };
        let mut text = String::from("# Conexiones de tblr. Se puede editar a mano; las contraseñas no van aquí: están en el Llavero.\n\n");
        text += &toml::to_string_pretty(&f).map_err(|e| e.to_string())?;
        write_private(&profiles_path(), text.as_bytes()).map_err(|e| format!("no pude guardar las conexiones: {e}"))
    }
}

pub fn new_id() -> String {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}", t & 0xffff_ffff_ffff)
}

// ---- settings ---------------------------------------------------------- //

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

// ---- history, saved queries, drafts, the error log ----------------------- //

#[derive(Serialize, Deserialize)]
struct HistoryLine {
    ts: i64,
    sql: String,
    ok: bool,
    ms: u64,
    #[serde(default)]
    rows: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct SavedDto {
    nombre: String,
    sql: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    conexion: String,
}

#[derive(Default, Serialize, Deserialize)]
struct SavedFile {
    #[serde(default)]
    consulta: Vec<SavedDto>,
}

const HISTORY_MAX: usize = 1000;

/// The history, saved queries, drafts and error log ports, as files in ~/.tblr.
pub struct FileStores;

fn history_path(conn: &str) -> PathBuf {
    home().join("historial").join(format!("{}.jsonl", safe_name(conn)))
}

impl HistoryStore for FileStores {
    fn add(&self, conn: &str, e: &HistoryEntry) {
        let path = history_path(conn);
        if let Some(p) = path.parent() {
            ensure(p);
        }
        let line = HistoryLine { ts: e.ts, sql: e.sql.clone(), ok: e.ok, ms: e.ms, rows: e.rows };
        let Ok(line) = serde_json::to_string(&line) else { return };
        let res = fs::OpenOptions::new().create(true).append(true).open(&path).and_then(|mut f| writeln!(f, "{line}"));
        if let Err(err) = res {
            log_error("historial", &err.to_string());
            return;
        }
        // trimmed now and then, so it never grows without end
        if fs::metadata(&path).map(|m| m.len() > 2 * 1024 * 1024).unwrap_or(false) {
            let all: Vec<String> = fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
            let keep = &all[all.len().saturating_sub(HISTORY_MAX)..];
            let _ = write_private(&path, (keep.join("\n") + "\n").as_bytes());
        }
    }

    fn load(&self, conn: &str) -> Vec<HistoryEntry> {
        fs::read_to_string(history_path(conn))
            .map(|d| {
                d.lines()
                    .filter_map(|l| serde_json::from_str::<HistoryLine>(l).ok())
                    .map(|h| HistoryEntry { ts: h.ts, sql: h.sql, ok: h.ok, ms: h.ms, rows: h.rows })
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl SavedStore for FileStores {
    fn load(&self) -> Vec<SavedQuery> {
        fs::read_to_string(home().join("guardadas.toml"))
            .ok()
            .and_then(|d| toml::from_str::<SavedFile>(&d).ok())
            .map(|f| f.consulta.into_iter().map(|s| SavedQuery { name: s.nombre, sql: s.sql, conn: s.conexion }).collect())
            .unwrap_or_default()
    }

    fn store(&self, all: &[SavedQuery]) -> Result<(), String> {
        let f = SavedFile { consulta: all.iter().map(|s| SavedDto { nombre: s.name.clone(), sql: s.sql.clone(), conexion: s.conn.clone() }).collect() };
        let text = toml::to_string_pretty(&f).map_err(|e| e.to_string())?;
        write_private(&home().join("guardadas.toml"), text.as_bytes()).map_err(|e| e.to_string())
    }
}

fn drafts_dir(conn: &str) -> PathBuf {
    home().join("borradores").join(safe_name(conn))
}

impl DraftStore for FileStores {
    fn load(&self, conn: &str) -> Vec<(u32, String)> {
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

    fn save(&self, conn: &str, n: u32, text: &str) {
        if let Err(e) = write_private(&drafts_dir(conn).join(format!("{n}.sql")), text.as_bytes()) {
            log_error("borrador", &e.to_string());
        }
    }

    fn remove(&self, conn: &str, n: u32) {
        let _ = fs::remove_file(drafts_dir(conn).join(format!("{n}.sql")));
    }
}

impl ErrorLog for FileStores {
    fn error(&self, place: &str, msg: &str) {
        log_error(place, msg);
    }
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
        // text from a server goes in without control characters, so reading the log can't drive the terminal
        let clean: String = one_line(msg).chars().filter(|c| !c.is_control()).collect();
        let _ = writeln!(f, "{} [{}] {}", local_time(now_secs()), wher, clean);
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

/// A file name that isn't taken yet in that folder: clientes.csv, clientes-2.csv…
pub fn free_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let stem: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem}-{n}.{ext}"))).find(|p| !p.exists()).unwrap()
}

/// The most a script can weigh once read (it goes into an editor tab).
const MAX_SCRIPT: u64 = 64 << 20;

/// The text of a script file: a .sql as it is, or the .sql inside a .zip (the one entry ending in .sql, or the
/// only one there is). Says why not when it can't, with how to fix it.
pub fn read_script(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let shown = path.display();
    let file = fs::File::open(path).map_err(|e| format!("No pude abrir {shown}: {e}"))?;
    let is_zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let mut bytes = Vec::new();
    let too_big = || format!("{shown} pesa más de {} MB: para eso usa la herramienta de tu motor (psql, mysql)", MAX_SCRIPT >> 20);
    if is_zip {
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| format!("{shown} no es un zip válido: {e}"))?;
        let names: Vec<String> = (0..zip.len()).filter_map(|i| zip.by_index(i).ok().filter(|f| f.is_file()).and_then(|f| f.name().ok().map(|n| n.to_string()))).collect();
        let pick = match names.iter().filter(|n| n.to_lowercase().ends_with(".sql")).collect::<Vec<_>>().as_slice() {
            [one] => (*one).clone(),
            [] if names.len() == 1 => names[0].clone(),
            [] => return Err(format!("{shown} no tiene ningún .sql adentro")),
            many => return Err(format!("{shown} tiene {} archivos .sql ({}): déjalo con uno solo", many.len(), many.iter().take(3).map(|n| n.as_str()).collect::<Vec<_>>().join(", "))),
        };
        let entry = zip.by_name(&pick).map_err(|e| format!("No pude leer {pick} del zip: {e}"))?;
        if entry.size() > MAX_SCRIPT {
            return Err(too_big());
        }
        entry.take(MAX_SCRIPT + 1).read_to_end(&mut bytes).map_err(|e| format!("No pude descomprimir {pick}: {e}"))?;
    } else {
        file.take(MAX_SCRIPT + 1).read_to_end(&mut bytes).map_err(|e| format!("No pude leer {shown}: {e}"))?;
    }
    if bytes.len() as u64 > MAX_SCRIPT {
        return Err(too_big());
    }
    String::from_utf8(bytes).map_err(|_| format!("{shown} no es texto UTF-8: ¿es un dump binario?"))
}

/// Writes an export to a file that doesn't exist yet: never overwrites.
pub fn write_new(path: &Path, text: &str) -> Result<(), String> {
    use std::fs::OpenOptions;
    let mut f = OpenOptions::new().write(true).create_new(true).open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{} ya existe: no lo sobrescribo", path.display())
        } else {
            format!("No pude guardar {}: {e}", path.display())
        }
    })?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

// ---- restarting in place ------------------------------------------------ //

/// ctrl+r restarts tblr (say, after rebuilding it) and the new process comes back where this one was. What it
/// needs travels through a pipe the new process inherits, never through the environment or the disk.
const RESUME_ENV: &str = "TBLR_RESUME_FD";

pub fn restart_self(payload: &[u8]) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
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

/// What the previous process left in the pipe; None when this start isn't a restart. It changes the environment:
/// call it before starting any thread.
pub fn resumed() -> Option<Vec<u8>> {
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
    Some(data)
}

/// Tests keep everything in one temporary folder, and secrets out of the Keychain.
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
            tint: Tint::Red,
            tls: Tls::Auto,
            ssh: Some(SshRoute { host: "bastion".into(), user: "ubuntu".into(), port: 0, key: String::new() }),
        };
        TomlProfiles.save(&[p.clone()]).unwrap();
        let text = fs::read_to_string(profiles_path()).unwrap();
        assert!(text.contains("nombre = \"Producción\"") && text.contains("solo_lectura = true") && text.contains("color = \"rojo\""), "{text}");
        assert_eq!(TomlProfiles.load().unwrap(), vec![p]);
    }

    #[test]
    fn exports_never_overwrite() {
        test_home();
        let dir = home().join("exportar");
        fs::create_dir_all(&dir).unwrap();
        let p = free_path(&dir, "clientes", "csv");
        write_new(&p, "a,b\n").unwrap();
        assert!(write_new(&p, "otra cosa").unwrap_err().contains("ya existe"));
        assert_eq!(free_path(&dir, "clientes", "csv").file_name().unwrap(), "clientes-2.csv");
    }
}
