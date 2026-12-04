//! The dumps of this session, of every connection: each one's progress while it runs, and how it ended (written,
//! failed and why, or stopped), until the person clears it. They run in the background: closing the connection or
//! changing to another doesn't stop them.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tblr_domain::dump::{self, Progress, Spec, Update};

use crate::ports::Stopper;
use crate::workspace::{Notice, Workspace};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running { stage: Option<String>, progress: Progress },
    Done { rows: u64, bytes: u64, notes: Vec<String> },
    Failed(String),
    Stopped,
}

pub struct Job {
    pub id: u64,
    pub spec: Spec,
    /// The connection's name, and its id (to run it again).
    pub conn: String,
    pub conn_id: String,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub state: State,
    /// How it ended was seen (in the list of dumps).
    pub seen: bool,
    stopper: Stopper,
}

impl Job {
    pub fn running(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    pub fn took(&self) -> Duration {
        self.ended.unwrap_or_else(Instant::now).duration_since(self.started)
    }

    /// How far along (0 to 1), when it can be told.
    pub fn fraction(&self) -> Option<f64> {
        match &self.state {
            State::Running { progress, .. } => progress.fraction(),
            State::Done { .. } => Some(1.0),
            _ => None,
        }
    }

    /// How long is left, in words.
    pub fn eta(&self) -> Option<String> {
        let f = self.fraction().filter(|_| self.running())?;
        dump::remaining(f, self.took().as_secs_f64()).map(dump::duration)
    }

    /// Rows a second, while it runs.
    pub fn speed(&self) -> Option<u64> {
        let State::Running { progress, .. } = &self.state else { return None };
        let s = self.took().as_secs_f64();
        (s >= 1.0 && progress.rows > 0).then(|| (progress.rows as f64 / s) as u64)
    }
}

#[derive(Default)]
pub struct Dumps {
    pub jobs: Vec<Job>,
    next: u64,
}

impl Dumps {
    /// Starts a dump on this connection; newest first in the list.
    pub fn start(&mut self, ws: &mut Workspace, spec: Spec) -> u64 {
        self.next += 1;
        let id = self.next;
        let stopper = ws.session.db.dump(id, spec.clone());
        let p = ws.profile();
        self.jobs.insert(
            0,
            Job {
                id,
                conn: p.name.clone(),
                conn_id: p.id.clone(),
                spec,
                started: Instant::now(),
                ended: None,
                state: State::Running { stage: None, progress: Progress::default() },
                seen: false,
                stopper,
            },
        );
        id
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// Takes in an update; what the person should be told when it ends.
    pub fn apply(&mut self, id: u64, update: Update) -> Option<Notice> {
        let j = self.jobs.iter_mut().find(|j| j.id == id)?;
        if !j.running() {
            return None; // a late update after it ended
        }
        let name = format!("{} ({})", j.spec.label, j.spec.what());
        match update {
            Update::Stage(s) => {
                if let State::Running { stage, .. } = &mut j.state {
                    *stage = Some(s);
                }
                None
            }
            Update::Progress(p) => {
                j.state = State::Running { stage: None, progress: p };
                None
            }
            Update::Done { rows, bytes, notes } => {
                j.ended = Some(Instant::now());
                let took = dump::duration(j.took().as_secs());
                let warn = if notes.is_empty() { String::new() } else { format!(" · con {} aviso{}", notes.len(), if notes.len() == 1 { "" } else { "s" }) };
                let file = std::path::Path::new(&j.spec.file).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                let n = Notice::Long(format!("Dump listo: {name} · {} · {} en {took} → {file}{warn}", rows_word(rows), dump::size(bytes)));
                j.state = State::Done { rows, bytes, notes };
                Some(n)
            }
            Update::Failed(msg) => {
                j.ended = Some(Instant::now());
                let n = Notice::Error(format!("Falló el dump de {name}: {msg}"));
                j.state = State::Failed(msg);
                Some(n)
            }
            Update::Stopped => {
                j.ended = Some(Instant::now());
                j.state = State::Stopped;
                j.seen = true;
                Some(Notice::Info(format!("Dump de {name} detenido: no quedó ningún archivo")))
            }
        }
    }

    /// Asks a running dump to stop: it ends with Update::Stopped.
    pub fn stop(&self, id: u64) {
        if let Some(j) = self.get(id).filter(|j| j.running()) {
            j.stopper.store(true, Ordering::Relaxed);
        }
    }

    /// Takes a finished one off the list.
    pub fn remove(&mut self, id: u64) {
        self.jobs.retain(|j| j.id != id || j.running());
    }

    /// Leaving tblr with these running: they're stopped now, and their half-written files are the caller's to
    /// remove (the process ends before they could). Their files' .part paths.
    pub fn abandon(&mut self) -> Vec<String> {
        let mut parts = Vec::new();
        for j in self.jobs.iter_mut().filter(|j| j.running()) {
            j.stopper.store(true, Ordering::Relaxed);
            j.state = State::Stopped;
            j.ended = Some(Instant::now());
            parts.push(format!("{}.part", j.spec.file));
        }
        parts
    }

    pub fn clear_finished(&mut self) {
        self.jobs.retain(Job::running);
    }

    pub fn running(&self) -> Vec<&Job> {
        self.jobs.iter().filter(|j| j.running()).collect()
    }

    /// The ones that ended and haven't been looked at: (written, failed).
    pub fn unseen(&self) -> (usize, usize) {
        let ended = self.jobs.iter().filter(|j| !j.seen && !j.running());
        ended.fold((0, 0), |(ok, bad), j| if matches!(j.state, State::Failed(_)) { (ok, bad + 1) } else { (ok + 1, bad) })
    }

    pub fn mark_seen(&mut self) {
        for j in self.jobs.iter_mut().filter(|j| !j.running()) {
            j.seen = true;
        }
    }

    /// What all the running ones add up to, from 0 to 1, when it can be told.
    pub fn overall(&self) -> Option<f64> {
        let fs: Vec<f64> = self.running().iter().filter_map(|j| j.fraction()).collect();
        (!fs.is_empty()).then(|| fs.iter().sum::<f64>() / fs.len() as f64)
    }
}

pub fn rows_word(n: u64) -> String {
    if n == 1 { "1 fila".into() } else { format!("{} filas", thousands(n)) }
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}
