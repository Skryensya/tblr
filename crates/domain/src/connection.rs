//! A connection: where a database is, how to reach it (directly or through an SSH server), and what it allows.
//! Passwords aren't part of it: they're kept apart, as secrets.

/// The kind of database. Each has its own way of writing names and values (dialect.rs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Engine {
    #[default]
    Postgres,
    Mysql,
    /// Made-up data in SQLite, to see tblr without a database.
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

/// TLS to the database: Auto uses it when the server has it (without checking the certificate, as libpq's
/// sslmode=prefer); Required checks the certificate; Off never uses it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tls {
    #[default]
    Auto,
    Required,
    Off,
}

impl Tls {
    pub const ALL: [Tls; 3] = [Tls::Auto, Tls::Required, Tls::Off];
}

/// A connection's mark, so production is told apart at a glance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tint {
    #[default]
    None,
    Green,
    Yellow,
    Red,
}

impl Tint {
    pub const ALL: [Tint; 4] = [Tint::None, Tint::Green, Tint::Yellow, Tint::Red];
}

/// The SSH server a connection goes through.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SshRoute {
    /// A Host of ~/.ssh/config, or a server's name or address.
    pub host: String,
    /// Empty: what ~/.ssh/config says, or yours.
    pub user: String,
    /// 0: what ~/.ssh/config says, or 22.
    pub port: u16,
    /// Empty: the agent's keys or ~/.ssh/config's. A path: that key.
    pub key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub engine: Engine,
    /// With SSH, as the SSH server sees it.
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Empty: the user's default.
    pub database: String,
    /// The database refuses any change, whatever the user may do.
    pub read_only: bool,
    pub tint: Tint,
    pub tls: Tls,
    pub ssh: Option<SshRoute>,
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

    /// What's missing for it to be a connection, in words.
    pub fn validate(&self) -> Result<(), String> {
        if self.engine == Engine::Demo {
            return Ok(());
        }
        if self.host.trim().is_empty() {
            return Err("Falta el host".into());
        }
        if self.user.trim().is_empty() {
            return Err("Falta el usuario".into());
        }
        if self.ssh.as_ref().is_some_and(|s| s.host.trim().is_empty()) {
            return Err("Falta el servidor SSH".into());
        }
        if self.host.starts_with('-') || self.ssh.as_ref().is_some_and(|s| s.host.starts_with('-') || s.user.starts_with('-')) {
            return Err("Un servidor o usuario no puede empezar con «-»".into());
        }
        Ok(())
    }

    /// The name of its database password among the secrets.
    pub fn password_account(&self) -> String {
        self.id.clone()
    }

    /// The name of its SSH password (or key passphrase) among the secrets.
    pub fn ssh_account(&self) -> String {
        format!("{}:ssh", self.id)
    }
}

/// An SSH server this computer hasn't seen yet: shown to the person before trusting it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostKey {
    pub host: String,
    pub fingerprint: String,
    /// What goes into known_hosts.
    pub lines: String,
}

/// What the database said about the user and itself when connecting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub version: String,
    pub user: String,
    pub database: String,
    /// The user may change data somewhere.
    pub can_write: bool,
    /// The server itself only reads (a replica, read_only on).
    pub server_read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_validation() {
        let mut p = Profile { name: "x".into(), host: "db".into(), port: 5433, user: "app".into(), database: "tienda".into(), ..Default::default() };
        assert_eq!(p.summary(), "app@db:5433/tienda");
        p.ssh = Some(SshRoute { host: "bastion".into(), ..Default::default() });
        assert_eq!(p.summary(), "app@db:5433/tienda · por SSH bastion");
        assert_eq!(p.validate(), Ok(()));
        p.user.clear();
        assert_eq!(p.validate(), Err("Falta el usuario".into()));
    }
}
