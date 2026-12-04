//! The desktop around tblr: the clipboard (pbcopy, wl-copy or xclip) and whether the system is in dark mode.

use std::io::Write;
use std::process::{Command, Stdio};

pub fn copy(s: &str) -> Result<(), String> {
    let mut c = if cfg!(target_os = "macos") {
        Command::new("pbcopy")
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        Command::new("wl-copy")
    } else {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard"]);
        c
    };
    let mut child = c.stdin(Stdio::piped()).spawn().map_err(|e| format!("no hay portapapeles ({e})"))?;
    if let Some(mut i) = child.stdin.take() {
        i.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
    }
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

/// Shows a file in Finder (or its folder, elsewhere).
pub fn reveal(path: &str) -> Result<(), String> {
    let r = if cfg!(target_os = "macos") {
        Command::new("open").arg("-R").arg(path).stdout(Stdio::null()).stderr(Stdio::null()).status()
    } else {
        let dir = std::path::Path::new(path).parent().map(|d| d.to_path_buf()).unwrap_or_default();
        Command::new("xdg-open").arg(dir).stdout(Stdio::null()).stderr(Stdio::null()).status()
    };
    match r {
        Ok(s) if s.success() => Ok(()),
        _ => Err("No pude abrir la carpeta".into()),
    }
}

/// What the system uses, for the first start: macOS says Dark when it's dark.
pub fn system_is_dark() -> bool {
    if cfg!(target_os = "macos") {
        return match Command::new("defaults").args(["read", "-g", "AppleInterfaceStyle"]).output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains("Dark"),
            Err(_) => true,
        };
    }
    true
}
