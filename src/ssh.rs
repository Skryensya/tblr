//! The SSH tunnel goes through the system's ssh, so everything you already set up works as in the terminal:
//! ~/.ssh/config (Host aliases, ProxyJump through a bastion, IdentityFile), ssh-agent, and known_hosts. tblr runs
//! `ssh -N -L 127.0.0.1:<free port>:<db host>:<db port> <server>` and the database drivers connect to that port.
//!
//! - A password or a key's passphrase saved for the connection reaches ssh through SSH_ASKPASS: ssh runs tblr itself
//!   (with TBLR_ASKPASS set), which reads it from the Keychain. It never goes through the environment or the disk.
//! - A server never seen before stops the connection and shows its fingerprint; only when you trust it does tblr
//!   add it to ~/.ssh/known_hosts. A server whose fingerprint changed is never accepted.
//! - Each typical failure has its own sentence.

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::Ssh;

const READY_TIMEOUT: Duration = Duration::from_secs(25);

pub struct Tunnel {
    child: Child,
    pub port: u16,
    stderr: Arc<Mutex<String>>,
    server: String,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Tunnel {
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// What ssh said about a channel that couldn't open: the database isn't reachable from the server.
    pub fn channel_failure(&self) -> Option<String> {
        let s = self.stderr.lock().ok()?;
        s.lines().rev().find(|l| l.contains("open failed") || l.contains("connect failed")).map(|l| l.trim().to_string())
    }

    pub fn server(&self) -> &str {
        &self.server
    }
}

/// A server whose fingerprint isn't in known_hosts yet.
#[derive(Clone, Debug)]
pub struct HostKey {
    pub host: String,
    pub fingerprint: String,
    pub lines: String, // what goes into known_hosts
}

#[derive(Debug)]
pub enum SshError {
    Unknown(HostKey),
    Failed(String),
}

impl SshError {
    pub fn message(&self) -> String {
        match self {
            SshError::Unknown(k) => format!("el servidor SSH {} es nuevo para este equipo", k.host),
            SshError::Failed(m) => m.clone(),
        }
    }
}

fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// TBLR_KNOWN_HOSTS points ssh (and trusting a server) at another known_hosts file: the tests use it so they
/// never touch yours.
fn known_hosts_file() -> Option<String> {
    std::env::var("TBLR_KNOWN_HOSTS").ok().filter(|s| !s.is_empty())
}

/// The ssh arguments that pick the server: -p, -l, -i and the host.
fn target_args(s: &Ssh) -> Vec<String> {
    let mut a = Vec::new();
    if let Some(f) = known_hosts_file() {
        a.push("-o".into());
        a.push(format!("UserKnownHostsFile={f}"));
    }
    if s.port != 0 {
        a.push("-p".into());
        a.push(s.port.to_string());
    }
    if !s.user.is_empty() {
        a.push("-l".into());
        a.push(s.user.clone());
    }
    if !s.key.is_empty() {
        a.push("-i".into());
        a.push(expand_home(&s.key));
        a.push("-o".into());
        a.push("IdentitiesOnly=yes".into());
    }
    a.push(s.host.clone());
    a
}

pub fn expand_home(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        if let Some(h) = std::env::var_os("HOME") {
            return format!("{}{}", h.to_string_lossy(), &p[1..]);
        }
    }
    p.to_string()
}

/// Opens the tunnel and waits until it carries connections. profile_id says which saved SSH password to give ssh.
pub fn open(s: &Ssh, db_host: &str, db_port: u16, profile_id: &str, has_password: bool) -> Result<Tunnel, SshError> {
    let mut last = String::new();
    for _ in 0..2 {
        // a second try only when the local port was taken meanwhile
        let port = free_port().map_err(|e| SshError::Failed(format!("no encontré un puerto libre en este equipo: {e}")))?;
        let db_host = if db_host.is_empty() { "127.0.0.1" } else { db_host };
        let mut cmd = Command::new("ssh");
        cmd.args(["-N", "-T", "-o", "ExitOnForwardFailure=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"])
            .args(["-o", "ConnectTimeout=12", "-o", "StrictHostKeyChecking=yes"])
            .arg("-L")
            .arg(format!("127.0.0.1:{port}:{}:{db_port}", bracket(db_host)))
            .args(target_args(s))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env_remove("ZELLIJ")
            .env_remove("TMUX");
        if has_password {
            if let Ok(exe) = std::env::current_exe() {
                cmd.env("SSH_ASKPASS", exe).env("SSH_ASKPASS_REQUIRE", "force").env("TBLR_ASKPASS", profile_id);
                cmd.env("DISPLAY", std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into()));
            }
        } else {
            cmd.args(["-o", "BatchMode=yes"]); // nothing to answer a prompt with: fail instead of waiting
        }
        let mut child = cmd.spawn().map_err(|e| SshError::Failed(format!("no pude ejecutar ssh: {e}")))?;
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let sink = stderr.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if let Ok(mut s) = sink.lock() {
                        if s.len() < 64 * 1024 {
                            s.push_str(&line);
                            s.push('\n');
                        }
                    }
                }
            });
        }
        let started = Instant::now();
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                std::thread::sleep(Duration::from_millis(50)); // the last lines of stderr
                last = stderr.lock().map(|s| s.clone()).unwrap_or_default();
                break;
            }
            if TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(200)).is_ok() {
                return Ok(Tunnel { child, port, stderr, server: s.host.clone() });
            }
            if started.elapsed() > READY_TIMEOUT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SshError::Failed(format!("{} no terminó de abrir el túnel SSH a tiempo", s.host)));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !(last.contains("Address already in use") || last.contains("cannot listen")) {
            break;
        }
    }
    Err(explain(s, &last, has_password))
}

fn bracket(h: &str) -> String {
    if h.contains(':') { format!("[{h}]") } else { h.to_string() }
}

/// What ssh said, in words, with the fix when there is one.
fn explain(s: &Ssh, stderr: &str, has_password: bool) -> SshError {
    let host = &s.host;
    let has = |t: &str| stderr.contains(t);
    if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return SshError::Failed(format!(
            "La huella del servidor SSH {host} cambió desde la última vez. Puede ser una reinstalación o alguien en medio: tblr no se conecta. Si sabes por qué cambió: ssh-keygen -R {host}"
        ));
    }
    if has("Host key verification failed") || has("No ED25519 host key is known") || has("host key is known") {
        return match host_key(s) {
            Ok(k) => SshError::Unknown(k),
            Err(why) => SshError::Failed(format!(
                "{host} es nuevo para este equipo y no pude leer su huella ({why}). Conéctate una vez con «ssh {host}» en la terminal para aceptarla."
            )),
        };
    }
    if has("Could not resolve hostname") {
        return SshError::Failed(format!("No encuentro el servidor SSH «{host}»: revisa el nombre (o el Host en ~/.ssh/config)"));
    }
    if has("Connection refused") && !has("open failed") {
        return SshError::Failed(format!("{host} no acepta conexiones SSH en ese puerto: ¿es el puerto correcto?"));
    }
    if has("timed out") {
        return SshError::Failed(format!("{host} no contesta por SSH: puede ser un firewall o una VPN que falta"));
    }
    if has("Permission denied") {
        return SshError::Failed(if has_password {
            format!("{host} rechazó la contraseña SSH (o la frase de la llave): revísala en la conexión")
        } else if stderr.contains("publickey") {
            format!(
                "{host} rechazó tu llave. Revisa que la llave correcta esté en el agente (ssh-add -l), elígela en «Llave», o guarda la contraseña SSH"
            )
        } else {
            format!("{host} rechazó la entrada: guarda la contraseña SSH en la conexión")
        });
    }
    if has("Connection closed by") || has("Connection reset by") || has("kex_exchange_identification") {
        return SshError::Failed(format!(
            "{host} cerró la conexión SSH antes de entrar: puede estar limitando los intentos seguidos (espera un minuto y vuelve a probar) o no aceptar conexiones desde aquí"
        ));
    }
    if has("forwarding failed") || has("cannot listen") {
        return SshError::Failed("ssh no pudo abrir el puerto local del túnel".into());
    }
    let last = stderr.lines().filter(|l| !l.trim().is_empty() && !l.starts_with("Warning: Permanently")).last().unwrap_or("");
    if last.is_empty() {
        return SshError::Failed(format!("ssh se cerró al conectar con {host} sin decir por qué"));
    }
    SshError::Failed(format!("ssh: {}", last.trim()))
}

/// Reads the fingerprint of a server not yet in known_hosts: ssh -G says where it really is, ssh-keyscan asks it for
/// its keys, ssh-keygen prints their fingerprints. A server behind a ProxyJump can't be asked directly.
fn host_key(s: &Ssh) -> Result<HostKey, String> {
    let mut g = Command::new("ssh");
    g.arg("-G").args(target_args(s));
    let out = g.output().map_err(|e| e.to_string())?;
    let conf = String::from_utf8_lossy(&out.stdout);
    let get = |k: &str| conf.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
    if get("proxyjump ").is_some_and(|v| v != "none") || get("proxycommand ").is_some_and(|v| v != "none") {
        return Err("está detrás de un ProxyJump".into());
    }
    let hostname = get("hostname ").unwrap_or_else(|| s.host.clone());
    let port = get("port ").unwrap_or_else(|| "22".into());
    let scan = Command::new("ssh-keyscan")
        .args(["-T", "6", "-p", &port, &hostname])
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let lines = String::from_utf8_lossy(&scan.stdout).to_string();
    if lines.trim().is_empty() {
        return Err("no contestó".into());
    }
    let mut kg = Command::new("ssh-keygen").args(["-lf", "-"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut i) = kg.stdin.take() {
        use std::io::Write;
        let _ = i.write_all(lines.as_bytes());
    }
    let fps = String::from_utf8_lossy(&kg.wait_with_output().map_err(|e| e.to_string())?.stdout).to_string();
    // the ED25519 one is what ssh shows first nowadays
    let pick = fps.lines().find(|l| l.contains("ED25519")).or_else(|| fps.lines().next()).unwrap_or("").to_string();
    let parts: Vec<&str> = pick.split_whitespace().collect();
    let fingerprint = match parts.as_slice() {
        [_, fp, .., kind] => format!("{fp} {}", kind.trim_matches(|c| c == '(' || c == ')')),
        _ => return Err("no entendí su huella".into()),
    };
    Ok(HostKey { host: s.host.clone(), fingerprint, lines })
}

/// Adds a server you trust to ~/.ssh/known_hosts (only appends; nothing there is changed).
pub fn trust(k: &HostKey) -> Result<(), String> {
    use std::io::Write;
    let path = known_hosts_file().unwrap_or_else(|| expand_home("~/.ssh/known_hosts"));
    if let Some(dir) = std::path::Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("no pude escribir {path}: {e}"))?;
    let mut text = k.lines.clone();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

/// What ssh runs (tblr itself, with TBLR_ASKPASS set) to get the password: prints the connection's saved SSH
/// secret.
pub fn askpass_main() -> i32 {
    let Ok(id) = std::env::var("TBLR_ASKPASS") else { return 1 };
    // ssh asks yes/no questions through askpass too; those get no
    let prompt = std::env::args().nth(1).unwrap_or_default();
    if prompt.contains("(yes/no") {
        println!("no");
        return 0;
    }
    match crate::secret::load(&crate::secret::ssh_account(&id)) {
        Some(s) => {
            println!("{s}");
            0
        }
        None => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_in_words() {
        let s = Ssh { host: "bastion".into(), ..Default::default() };
        let m = explain(&s, "ssh: Could not resolve hostname bastion: nodename nor servname provided\n", false).message();
        assert!(m.contains("No encuentro el servidor SSH «bastion»"), "{m}");
        let m = explain(&s, "user@bastion: Permission denied (publickey).\n", false).message();
        assert!(m.contains("rechazó tu llave") && m.contains("ssh-add -l"), "{m}");
        let m = explain(&s, "Connection closed by 127.0.0.1 port 52222\n", false).message();
        assert!(m.contains("cerró la conexión SSH antes de entrar"), "{m}");
        let m = explain(&s, "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\n", false).message();
        assert!(m.contains("cambió") && m.contains("ssh-keygen -R bastion"), "{m}");
    }

    #[test]
    fn target_args_follow_the_form() {
        let s = Ssh { host: "10.0.0.5".into(), user: "ubuntu".into(), port: 2222, key: "~/.ssh/id_x".into() };
        let a = target_args(&s);
        assert!(a.windows(4).any(|w| w == ["-p", "2222", "-l", "ubuntu"]), "{a:?}");
        let key = a.iter().position(|x| x == "-i").map(|i| &a[i + 1]).unwrap();
        assert!(key.ends_with("/.ssh/id_x") && !key.starts_with('~'));
        assert_eq!(a.last().unwrap(), "10.0.0.5");
    }
}
