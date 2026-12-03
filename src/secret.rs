//! Passwords go in the Keychain on macOS (service "tblr"), through stdin so they never show in the process list;
//! elsewhere (and in tests) in ~/.tblr/secretos/, readable only by you. Each connection has two: the database's
//! (account = the connection's id) and the SSH one (id + ":ssh").

use std::process::{Command, Stdio};

use crate::config::{home, write_private};

const SERVICE: &str = "tblr";

fn use_keychain() -> bool {
    cfg!(target_os = "macos") && std::env::var_os("TBLR_NO_KEYCHAIN").is_none()
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

fn file(account: &str) -> std::path::PathBuf {
    let safe: String = account.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    home().join("secretos").join(safe)
}

pub fn load(account: &str) -> Option<String> {
    if use_keychain() {
        return keychain_load(account);
    }
    std::fs::read_to_string(file(account)).ok()
}

pub fn save(account: &str, secret: &str) -> Result<(), String> {
    if use_keychain() {
        return keychain_save(account, secret);
    }
    write_private(&file(account), secret.as_bytes()).map_err(|e| e.to_string())
}

pub fn forget(account: &str) {
    if use_keychain() {
        return keychain_forget(account);
    }
    let _ = std::fs::remove_file(file(account));
}

fn keychain_load(account: &str) -> Option<String> {
    let out = Command::new("security")
        .args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(unhex(&String::from_utf8_lossy(&out.stdout))?).ok()
}

fn keychain_save(account: &str, secret: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("no pude abrir el Llavero: {e}"))?;
    let line = format!("add-generic-password -U -s {SERVICE} -a {account} -w {}\n", hex(secret.as_bytes()));
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(line.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() || !err.is_empty() {
        return Err(format!("el Llavero no guardó la contraseña: {err}"));
    }
    Ok(())
}

fn keychain_forget(account: &str) {
    let _ = Command::new("security")
        .args(["delete-generic-password", "-s", SERVICE, "-a", account])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn db_account(id: &str) -> String {
    id.to_string()
}

pub fn ssh_account(id: &str) -> String {
    format!("{id}:ssh")
}

#[cfg(test)]
mod tests {
    #[test]
    fn hex_round_trip() {
        let s = "contraseña con ñ y 'comillas'";
        assert_eq!(super::unhex(&super::hex(s.as_bytes())).unwrap(), s.as_bytes());
    }

    #[test]
    fn file_store_round_trip() {
        crate::config::test_home();
        super::save("x1", "secreto").unwrap();
        assert_eq!(super::load("x1").as_deref(), Some("secreto"));
        super::forget("x1");
        assert_eq!(super::load("x1"), None);
    }
}

/// The real Keychain, with an entry the test removes: TBLR_KEYCHAIN_TEST=1 cargo test keychain.
#[cfg(test)]
#[test]
fn keychain_round_trip() {
    if std::env::var_os("TBLR_KEYCHAIN_TEST").is_none() || !cfg!(target_os = "macos") {
        return;
    }
    let acc = "tblr-prueba-se-borra";
    keychain_save(acc, "clave con espacios y ñ").unwrap();
    assert_eq!(keychain_load(acc).as_deref(), Some("clave con espacios y ñ"));
    keychain_save(acc, "otra").unwrap();
    assert_eq!(keychain_load(acc).as_deref(), Some("otra"), "saving again replaces it");
    keychain_forget(acc);
    assert_eq!(keychain_load(acc), None);
}
