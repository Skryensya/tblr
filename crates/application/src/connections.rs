//! Managing the saved connections: list, save (with their passwords as secrets), delete, connect and test.

use std::rc::Rc;

use tblr_domain::connection::{Engine, HostKey, Profile};

use crate::ports::{Connector, ProfileStore, SecretStore};

pub struct Connections {
    store: Box<dyn ProfileStore>,
    secrets: Rc<dyn SecretStore>,
    connector: Rc<dyn Connector>,
    next_token: u64,
}

/// The passwords the person typed in the form; empty ones keep what's saved.
#[derive(Default)]
pub struct Passwords {
    pub database: Option<String>,
    pub ssh: Option<String>,
}

impl Connections {
    pub fn new(store: Box<dyn ProfileStore>, secrets: Rc<dyn SecretStore>, connector: Rc<dyn Connector>) -> Connections {
        Connections { store, secrets, connector, next_token: 0 }
    }

    pub fn list(&self) -> Result<Vec<Profile>, String> {
        self.store.load()
    }

    pub fn has_password(&self, p: &Profile) -> bool {
        self.secrets.load(&p.password_account()).is_some()
    }

    pub fn has_ssh_password(&self, p: &Profile) -> bool {
        self.secrets.load(&p.ssh_account()).is_some()
    }

    /// Saves a connection (a new one, or in place of the one with its id) and the passwords typed for it.
    pub fn save(&self, p: &Profile, pw: &Passwords) -> Result<Vec<Profile>, String> {
        p.validate()?;
        if let Some(s) = pw.database.as_deref().filter(|s| !s.is_empty()) {
            self.secrets.save(&p.password_account(), s)?;
        }
        if let Some(s) = pw.ssh.as_deref().filter(|s| !s.is_empty()) {
            self.secrets.save(&p.ssh_account(), s)?;
        }
        let mut all = self.store.load().unwrap_or_default();
        match all.iter().position(|x| x.id == p.id) {
            Some(i) => all[i] = p.clone(),
            None => all.push(p.clone()),
        }
        self.store.save(&all)?;
        Ok(all)
    }

    /// Deletes a connection and its passwords. The database isn't touched.
    pub fn delete(&self, id: &str) -> Result<Vec<Profile>, String> {
        let mut all = self.store.load().unwrap_or_default();
        if let Some(p) = all.iter().find(|x| x.id == id) {
            self.secrets.forget(&p.password_account());
            self.secrets.forget(&p.ssh_account());
        }
        all.retain(|x| x.id != id);
        self.store.save(&all)?;
        Ok(all)
    }

    /// Connects (or tests, which is the same until the answer): a password typed in the form wins over the saved
    /// one. The answer comes as an Event with the returned token.
    pub fn connect(&mut self, p: &Profile, pw: &Passwords) -> u64 {
        self.next_token += 1;
        let token = self.next_token;
        let password = match (&pw.database, p.engine) {
            (_, Engine::Demo) => None,
            (Some(s), _) if !s.is_empty() => Some(s.clone()),
            _ => self.secrets.load(&p.password_account()),
        };
        if let Some(s) = pw.ssh.as_deref().filter(|s| !s.is_empty()) {
            // ssh reads it from the secrets (askpass): it has to be there, even for a test
            let _ = self.secrets.save(&p.ssh_account(), s);
        }
        let ssh_password = p.ssh.is_some() && self.has_ssh_password(p);
        self.connector.connect(p.clone(), password, ssh_password, token);
        token
    }

    pub fn trust(&self, key: &HostKey) -> Result<(), String> {
        self.connector.trust(key)
    }
}
