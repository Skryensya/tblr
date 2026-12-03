//! The connections screen: the saved connections, and the form to make or change one. Pasting a postgres://… or
//! mysql://… address anywhere fills the whole form. Each field says what it's for, under it.

use crate::app::{App, Button, Modal, Tone};
use crate::config::{self, Engine, Profile, Ssh, Tls};
use crate::dsn;
use crate::secret;
use crate::text::Input;
use crate::theme::ConnColor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F {
    Name,
    Engine,
    Host,
    Port,
    User,
    Password,
    Database,
    Tls,
    ReadOnly,
    Color,
    UseSsh,
    SshHost,
    SshUser,
    SshPort,
    SshKey,
    SshPassword,
}

pub enum Val {
    Text(Input),
    Choice(usize, Vec<&'static str>),
    Toggle(bool),
}

pub struct Field {
    pub key: F,
    pub label: &'static str,
    pub help: &'static str,
    pub val: Val,
}

pub const BUTTONS: [&str; 3] = ["Probar", "Guardar", "Conectar"];

pub struct Form {
    pub editing: Option<String>,
    pub fields: Vec<Field>,
    /// The focused row: a visible field, then the buttons.
    pub focus: usize,
    pub had_password: bool,
    pub had_ssh_password: bool,
    pub result: Option<(String, bool)>,
    pub dirty: bool,
    pub top: usize,
    /// The chosen button when the focus is on the buttons row.
    pub button: usize,
}

fn text(key: F, label: &'static str, help: &'static str, v: &str) -> Field {
    Field { key, label, help, val: Val::Text(Input::new(v)) }
}

impl Form {
    pub fn new(p: &Profile, editing: bool) -> Form {
        let ssh = p.ssh.clone().unwrap_or_default();
        let port = |n: u16| if n == 0 { String::new() } else { n.to_string() };
        let had_password = editing && secret::load(&secret::db_account(&p.id)).is_some();
        let had_ssh_password = editing && secret::load(&secret::ssh_account(&p.id)).is_some();
        let mut pw = Input::masked();
        pw.masked = true;
        let mut spw = Input::masked();
        spw.masked = true;
        let fields = vec![
            text(F::Name, "Nombre", "Cómo la verás en la lista, por ejemplo «Producción» o «Local»", &p.name),
            Field {
                key: F::Engine,
                label: "Motor",
                help: "← → cambia entre PostgreSQL y MySQL (o MariaDB)",
                val: Val::Choice(if p.engine == Engine::Mysql { 1 } else { 0 }, vec!["PostgreSQL", "MySQL"]),
            },
            text(F::Host, "Host", "El servidor de la base. Con SSH, visto desde el servidor SSH (casi siempre localhost)", &p.host),
            text(F::Port, "Puerto", "Vacío: el de siempre (5432 PostgreSQL, 3306 MySQL)", &port(p.port)),
            text(F::User, "Usuario", "El usuario de la base", &p.user),
            Field { key: F::Password, label: "Contraseña", help: "Se guarda en el Llavero, nunca en un archivo", val: Val::Text(pw) },
            text(F::Database, "Base", "La base a la que entra; vacío: la de siempre del usuario", &p.database),
            Field { key: F::Tls, label: "TLS", help: "auto lo usa si el servidor lo tiene; requerido además revisa el certificado", val: Val::Choice(Tls::ALL.iter().position(|t| *t == p.tls).unwrap_or(0), Tls::ALL.iter().map(|t| t.label()).collect()) },
            Field { key: F::ReadOnly, label: "Solo lectura", help: "La base rechaza cualquier cambio, aunque tu usuario pueda hacerlos", val: Val::Toggle(p.read_only) },
            Field {
                key: F::Color,
                label: "Color",
                help: "Pinta toda la pantalla al conectar, para no confundir producción",
                val: Val::Choice(ConnColor::ALL.iter().position(|c| *c == p.color).unwrap_or(0), ConnColor::ALL.iter().map(|c| c.label()).collect()),
            },
            Field { key: F::UseSsh, label: "Por SSH", help: "Llega a la base a través de un servidor SSH (usa tu ~/.ssh/config y tu agente)", val: Val::Toggle(p.ssh.is_some()) },
            text(F::SshHost, "Servidor SSH", "Un Host de ~/.ssh/config, o usuario@servidor:puerto", &ssh.host),
            text(F::SshUser, "Usuario SSH", "Vacío: el de ~/.ssh/config o el tuyo", &ssh.user),
            text(F::SshPort, "Puerto SSH", "Vacío: el de ~/.ssh/config o 22", &port(ssh.port)),
            text(F::SshKey, "Llave", "Vacío: la del agente o ~/.ssh/config. Una ruta: esa llave (~/.ssh/id_ed25519)", &ssh.key),
            Field { key: F::SshPassword, label: "Contraseña SSH", help: "Solo si el servidor la pide (o la frase de tu llave). Va al Llavero", val: Val::Text(spw) },
        ];
        Form { editing: editing.then(|| p.id.clone()), fields, focus: 0, had_password, had_ssh_password, result: None, dirty: false, top: 0, button: 2 }
    }

    pub fn get(&self, k: F) -> &Field {
        self.fields.iter().find(|f| f.key == k).unwrap()
    }

    pub fn get_mut(&mut self, k: F) -> &mut Field {
        self.fields.iter_mut().find(|f| f.key == k).unwrap()
    }

    pub fn text(&self, k: F) -> String {
        match &self.get(k).val {
            Val::Text(i) => i.value().trim().to_string(),
            _ => String::new(),
        }
    }

    fn toggle(&self, k: F) -> bool {
        matches!(self.get(k).val, Val::Toggle(true))
    }

    fn choice(&self, k: F) -> usize {
        match self.get(k).val {
            Val::Choice(i, _) => i,
            _ => 0,
        }
    }

    pub fn typed_password(&self) -> Option<String> {
        Some(self.text(F::Password)).filter(|s| !s.is_empty())
    }

    /// The fields that show: the SSH ones only with Por SSH on.
    pub fn visible(&self) -> Vec<usize> {
        let ssh = self.toggle(F::UseSsh);
        (0..self.fields.len()).filter(|i| ssh || !matches!(self.fields[*i].key, F::SshHost | F::SshUser | F::SshPort | F::SshKey | F::SshPassword)).collect()
    }

    pub fn rows(&self) -> usize {
        self.visible().len() + 1
    }

    pub fn focused_field(&self) -> Option<usize> {
        self.visible().get(self.focus).copied()
    }

    pub fn engine(&self) -> Engine {
        if self.choice(F::Engine) == 1 { Engine::Mysql } else { Engine::Postgres }
    }

    /// The profile the form describes, or what's missing.
    pub fn profile(&self, id: &str) -> Result<Profile, String> {
        let engine = self.engine();
        let host = self.text(F::Host);
        if host.is_empty() {
            return Err("Falta el host".into());
        }
        let port = match self.text(F::Port) {
            p if p.is_empty() => engine.default_port(),
            p => p.parse().map_err(|_| format!("El puerto «{p}» no es un número"))?,
        };
        let user = self.text(F::User);
        if user.is_empty() {
            return Err("Falta el usuario".into());
        }
        let database = self.text(F::Database);
        let mut name = self.text(F::Name);
        if name.is_empty() {
            name = if database.is_empty() { host.clone() } else { format!("{database} en {host}") };
        }
        let ssh = if self.toggle(F::UseSsh) {
            let mut s = dsn::parse_ssh(&self.text(F::SshHost));
            if s.host.is_empty() {
                return Err("Falta el servidor SSH".into());
            }
            let user = self.text(F::SshUser);
            if !user.is_empty() {
                s.user = user;
            }
            match self.text(F::SshPort) {
                p if p.is_empty() => {}
                p => s.port = p.parse().map_err(|_| format!("El puerto SSH «{p}» no es un número"))?,
            }
            s.key = self.text(F::SshKey);
            if !s.key.is_empty() && !std::path::Path::new(&crate::ssh::expand_home(&s.key)).exists() {
                return Err(format!("No encuentro la llave {}", s.key));
            }
            Some(Ssh { ..s })
        } else {
            None
        };
        Ok(Profile {
            id: id.into(),
            name,
            engine,
            host,
            port,
            user,
            database,
            read_only: self.toggle(F::ReadOnly),
            color: ConnColor::ALL[self.choice(F::Color)],
            tls: Tls::ALL[self.choice(F::Tls)],
            ssh,
        })
    }

    /// Fills the form from a pasted address; false when it isn't one.
    pub fn paste_address(&mut self, s: &str) -> bool {
        let Some(parsed) = dsn::parse(s) else { return false };
        let p = parsed.profile;
        let set = |f: &mut Form, k: F, v: &str| {
            if let Val::Text(i) = &mut f.get_mut(k).val {
                i.set(v);
            }
        };
        if self.text(F::Name).is_empty() {
            set(self, F::Name, &p.name);
        }
        set(self, F::Host, &p.host);
        set(self, F::Port, &p.port.to_string());
        set(self, F::User, &p.user);
        set(self, F::Database, &p.database);
        if let Some(pw) = &parsed.password {
            set(self, F::Password, pw);
        }
        if let Val::Choice(i, _) = &mut self.get_mut(F::Engine).val {
            *i = if p.engine == Engine::Mysql { 1 } else { 0 };
        }
        if let Val::Choice(i, _) = &mut self.get_mut(F::Tls).val {
            *i = Tls::ALL.iter().position(|t| *t == p.tls).unwrap_or(0);
        }
        self.dirty = true;
        self.result = Some(("Rellené la conexión con la dirección pegada".into(), false));
        true
    }

    /// ← → on a choice or a switch.
    pub fn change(&mut self, i: usize, d: i32) {
        let engine_before = self.engine();
        match &mut self.fields[i].val {
            Val::Choice(c, opts) => *c = ((*c as i32 + d).rem_euclid(opts.len() as i32)) as usize,
            Val::Toggle(b) => *b = !*b,
            Val::Text(_) => return,
        }
        self.dirty = true;
        // the port follows the engine while it's the other one's default
        let after = self.engine();
        if after != engine_before {
            let port = self.text(F::Port);
            if port.is_empty() || port == engine_before.default_port().to_string() {
                if let Val::Text(inp) = &mut self.get_mut(F::Port).val {
                    inp.set(&after.default_port().to_string());
                }
            }
        }
    }
}

impl App {
    pub fn new_connection(&mut self, from: Option<&str>) {
        let mut f = Form::new(&Profile { engine: Engine::Postgres, port: 5432, ..Default::default() }, false);
        if let Some(s) = from {
            f.paste_address(s);
        }
        self.form = Some(f);
    }

    pub fn edit_connection(&mut self) {
        if let Some(p) = self.profiles.get(self.conn_sel) {
            self.form = Some(Form::new(p, true));
        }
    }

    /// Saves the form (and its passwords in the Keychain); the profile saved, or why not.
    pub fn save_form(&mut self) -> Option<Profile> {
        let f = self.form.as_mut()?;
        let id = f.editing.clone().unwrap_or_else(config::new_id);
        let p = match f.profile(&id) {
            Ok(p) => p,
            Err(e) => {
                f.result = Some((e, true));
                return None;
            }
        };
        let pw = f.text(F::Password);
        let spw = f.text(F::SshPassword);
        if !pw.is_empty() {
            if let Err(e) = secret::save(&secret::db_account(&id), &pw) {
                f.result = Some((e, true));
                return None;
            }
        }
        if !spw.is_empty() {
            if let Err(e) = secret::save(&secret::ssh_account(&id), &spw) {
                f.result = Some((e, true));
                return None;
            }
        }
        match self.profiles.iter().position(|x| x.id == id) {
            Some(i) => self.profiles[i] = p.clone(),
            None => self.profiles.push(p.clone()),
        }
        if let Err(e) = config::save_profiles(&self.profiles) {
            if let Some(f) = self.form.as_mut() {
                f.result = Some((e, true));
            }
            return None;
        }
        self.conn_sel = self.profiles.iter().position(|x| x.id == id).unwrap_or(0);
        Some(p)
    }

    /// A button of the form: test without saving, save, or save and connect.
    pub fn form_button(&mut self, b: usize) {
        match b {
            0 => {
                let Some(f) = self.form.as_mut() else { return };
                let id = f.editing.clone().unwrap_or_else(|| "prueba".into());
                match f.profile(&id) {
                    Ok(p) => {
                        let pw = f.typed_password().or_else(|| secret::load(&secret::db_account(&id)));
                        f.result = None;
                        let spw = f.text(F::SshPassword);
                        if !spw.is_empty() && p.ssh.is_some() {
                            // ssh reads it from the Keychain through askpass: it has to be there for the test too
                            let _ = secret::save(&secret::ssh_account(&id), &spw);
                        }
                        let token = self.new_token();
                        self.connect_with(p, pw, true, token);
                    }
                    Err(e) => f.result = Some((e, true)),
                }
            }
            1 => {
                if self.save_form().is_some() {
                    self.form = None;
                    self.conn_msg = Some(("Conexión guardada".into(), false));
                }
            }
            _ => {
                if let Some(p) = self.save_form() {
                    let pw = self.form.as_ref().and_then(|f| f.typed_password());
                    let token = self.new_token();
                    self.connect_with(p, pw, false, token);
                }
            }
        }
    }

    pub fn delete_connection(&mut self) {
        let Some(p) = self.profiles.get(self.conn_sel).cloned() else { return };
        self.modal = Some(Modal {
            title: format!("¿Borrar «{}»?", p.name),
            body: vec![
                format!("Se borra la conexión y sus contraseñas del Llavero. La base no se toca."),
                String::new(),
                "El historial y los borradores de esta conexión se quedan en ~/.tblr.".into(),
            ],
            code: Vec::new(),
            buttons: vec![
                Button { label: "Cancelar".into(), tone: Tone::Plain, action: None },
                Button {
                    label: "Borrar".into(),
                    tone: Tone::Danger,
                    action: Some(Box::new(move |a: &mut App| {
                        a.profiles.retain(|x| x.id != p.id);
                        secret::forget(&secret::db_account(&p.id));
                        secret::forget(&secret::ssh_account(&p.id));
                        match config::save_profiles(&a.profiles) {
                            Ok(()) => a.conn_msg = Some((format!("«{}» borrada", p.name), false)),
                            Err(e) => a.conn_msg = Some((e, true)),
                        }
                        a.conn_sel = a.conn_sel.min(a.profiles.len().saturating_sub(1));
                    })),
                },
            ],
            sel: 0,
            danger: true,
        });
    }

    pub fn duplicate_connection(&mut self) {
        let Some(mut p) = self.profiles.get(self.conn_sel).cloned() else { return };
        p.name = format!("{} (copia)", p.name);
        let mut f = Form::new(&p, false);
        f.dirty = true;
        f.result = Some(("Una copia: la contraseña hay que escribirla otra vez".into(), false));
        self.form = Some(f);
    }

    /// Leaving a form with changes asks first.
    pub fn close_form(&mut self) {
        if self.form.as_ref().is_some_and(|f| f.dirty) {
            self.modal = Some(Modal {
                title: "¿Descartar los cambios?".into(),
                body: vec!["Lo que cambiaste en esta conexión no se guarda.".into()],
                code: Vec::new(),
                buttons: vec![
                    Button { label: "Seguir editando".into(), tone: Tone::Plain, action: None },
                    Button { label: "Descartar".into(), tone: Tone::Danger, action: Some(Box::new(|a: &mut App| a.form = None)) },
                ],
                sel: 0,
                danger: true,
            });
            return;
        }
        self.form = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_address_fills_the_form() {
        let mut f = Form::new(&Profile { port: 5432, ..Default::default() }, false);
        assert!(f.paste_address("mysql://app:secreto@db.interno:3307/tienda"));
        let p = f.profile("x").unwrap();
        assert_eq!((p.engine, p.host.as_str(), p.port, p.user.as_str(), p.database.as_str()), (Engine::Mysql, "db.interno", 3307, "app", "tienda"));
        assert_eq!(f.typed_password().as_deref(), Some("secreto"));
        assert_eq!(p.name, "tienda en db.interno");
    }

    #[test]
    fn the_port_follows_the_engine_and_ssh_fields_show_when_on() {
        let mut f = Form::new(&Profile { port: 5432, host: "h".into(), user: "u".into(), ..Default::default() }, false);
        let n = f.visible().len();
        let engine = f.fields.iter().position(|x| x.key == F::Engine).unwrap();
        f.change(engine, 1);
        assert_eq!(f.text(F::Port), "3306");
        let ssh = f.fields.iter().position(|x| x.key == F::UseSsh).unwrap();
        f.change(ssh, 1);
        assert_eq!(f.visible().len(), n + 5);
        assert_eq!(f.profile("x").unwrap_err(), "Falta el servidor SSH");
        if let Val::Text(i) = &mut f.get_mut(F::SshHost).val {
            i.set("ubuntu@bastion:2222");
        }
        let s = f.profile("x").unwrap().ssh.unwrap();
        assert_eq!((s.user.as_str(), s.host.as_str(), s.port), ("ubuntu", "bastion", 2222));
    }
}
