//! What gets pasted decides what it is: a postgres://… or mysql://… address fills a whole connection (the password
//! goes to the Keychain field), and user@host or ssh://user@host:port fills the SSH server.

use crate::connection::{Engine, Profile, SshRoute, Tls};

pub struct Parsed {
    pub profile: Profile,
    pub password: Option<String>,
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Reads a database address: postgres://user:pass@host:port/db?sslmode=require, postgresql://, mysql://, mariadb://.
pub fn parse(text: &str) -> Option<Parsed> {
    let text = text.trim();
    let (scheme, rest) = text.split_once("://")?;
    let engine = match scheme.to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" | "pg" => Engine::Postgres,
        "mysql" | "mariadb" => Engine::Mysql,
        _ => return None,
    };
    let (main, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (auth_host, db) = main.split_once('/').unwrap_or((main, ""));
    let (auth, hostport) = match auth_host.rsplit_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, auth_host),
    };
    let (user, password) = match auth {
        Some(a) => match a.split_once(':') {
            Some((u, p)) => (decode(u), Some(decode(p))),
            None => (decode(a), None),
        },
        None => (String::new(), None),
    };
    let (host, port) = split_host_port(hostport);
    let mut p = Profile {
        engine,
        host: if host.is_empty() { "localhost".into() } else { host },
        port: port.unwrap_or(engine.default_port()),
        user,
        database: decode(db),
        ..Default::default()
    };
    for kv in query.split('&') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match (k.to_ascii_lowercase().as_str(), v.to_ascii_lowercase().as_str()) {
            ("sslmode" | "ssl-mode", "disable") | ("ssl", "false") => p.tls = Tls::Off,
            ("sslmode" | "ssl-mode", "require" | "verify-ca" | "verify-full" | "required" | "verify_identity") | ("ssl", "true") => p.tls = Tls::Required,
            _ => {}
        }
    }
    p.name = if p.database.is_empty() { p.host.clone() } else { format!("{} en {}", p.database, p.host) };
    Some(Parsed { profile: p, password: password.filter(|s| !s.is_empty()) })
}

fn split_host_port(s: &str) -> (String, Option<u16>) {
    if let Some(rest) = s.strip_prefix('[') {
        // [::1]:5432
        if let Some((h, after)) = rest.split_once(']') {
            return (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse().ok()));
        }
    }
    match s.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h.to_string(), p.parse().ok()),
        _ => (s.to_string(), None),
    }
}

/// Reads an SSH server as typed: alias, host, user@host, user@host:port, ssh://user@host:port.
pub fn parse_ssh(text: &str) -> SshRoute {
    let t = text.trim();
    let t = t.strip_prefix("ssh://").unwrap_or(t);
    let (user, hostport) = match t.rsplit_once('@') {
        Some((u, h)) => (u.to_string(), h),
        None => (String::new(), t),
    };
    let (host, port) = split_host_port(hostport);
    SshRoute { host, user, port: port.unwrap_or(0), key: String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_url() {
        let p = parse("postgres://app:s%40cr%3At@db.example.com:6543/tienda?sslmode=require").unwrap();
        assert_eq!(p.profile.engine, Engine::Postgres);
        assert_eq!(p.profile.user, "app");
        assert_eq!(p.password.as_deref(), Some("s@cr:t"));
        assert_eq!(p.profile.host, "db.example.com");
        assert_eq!(p.profile.port, 6543);
        assert_eq!(p.profile.database, "tienda");
        assert_eq!(p.profile.tls, Tls::Required);
        assert_eq!(p.profile.name, "tienda en db.example.com");
    }

    #[test]
    fn mysql_url_defaults() {
        let p = parse("mysql://root@localhost").unwrap();
        assert_eq!(p.profile.engine, Engine::Mysql);
        assert_eq!(p.profile.port, 3306);
        assert_eq!(p.password, None);
        assert!(parse("https://example.com").is_none());
        assert!(parse("no es una dirección").is_none());
    }

    #[test]
    fn ssh_forms() {
        let s = parse_ssh("ssh://ubuntu@10.0.0.5:2222");
        assert_eq!((s.user.as_str(), s.host.as_str(), s.port), ("ubuntu", "10.0.0.5", 2222));
        let s = parse_ssh("bastion");
        assert_eq!((s.user.as_str(), s.host.as_str(), s.port), ("", "bastion", 0));
    }
}
