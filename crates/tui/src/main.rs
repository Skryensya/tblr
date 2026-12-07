//! tblr: your MySQL and PostgreSQL databases in the terminal, directly or through SSH. Domain-driven: the model
//! (tblr-domain), the use cases and their ports (tblr-application), the adapters (tblr-infrastructure), and this,
//! the terminal, which puts them together (compose.rs).

mod app;
mod cmds;
mod compose;
mod conn;
mod diagram;
mod dumps;
mod editor;
mod grid;
mod keys;
mod mouse;
mod text;
mod theme;
mod ui;

#[cfg(test)]
mod tests;

use std::io::stdout;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;

const USAGE: &str = "tblr: tus bases MySQL y PostgreSQL en la terminal, directo o por SSH

  tblr            abre tus conexiones
  tblr <nombre>   se conecta a esa conexión
  tblr demo       una tienda inventada, para ver tblr sin una base
  tblr help       esta ayuda
  tblr --version  la versión

Dentro, ? muestra todas las teclas. Las conexiones están en ~/.tblr/conexiones.toml
(las contraseñas, en el Llavero de macOS).
";

const TICK: Duration = Duration::from_millis(100);

fn main() -> ExitCode {
    // ssh runs tblr as its SSH_ASKPASS, with only the question as argument
    if std::env::var_os("TBLR_ASKPASS").is_some() {
        return ExitCode::from(tblr_infrastructure::ssh::askpass_main() as u8);
    }
    // a restart's state is read now, while tblr has one thread: reading it changes the environment
    let resume = tblr_infrastructure::files::resumed();
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let mut demo = false;
    let mut target: Option<String> = None;
    match first.as_deref() {
        Some("help" | "-h" | "--help") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V" | "version") => {
            println!("tblr {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("demo") => demo = true,
        Some(name) => target = Some(name.to_string()),
        None => {}
    }
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("tblr no pudo arrancar: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut app = compose::app(rt.handle().clone(), demo, resume);
    if let Some(name) = target {
        let found = app.profiles.iter().find(|p| p.name == name).or_else(|| app.profiles.iter().find(|p| tblr_domain::text::matches(&p.name, &name))).cloned();
        match found {
            Some(p) => app.open_connection(p),
            None => {
                eprintln!("tblr: no hay una conexión «{name}»\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let mut terminal = ratatui::init();
    let _ = execute!(
        stdout(),
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    );
    let res = run(&mut terminal, &mut app);
    let _ = execute!(stdout(), PopKeyboardEnhancementFlags, DisableFocusChange, DisableBracketedPaste, DisableMouseCapture);
    ratatui::restore();
    app.save_drafts(true);
    if let Err(e) = res {
        tblr_infrastructure::files::log_error("main", &e.to_string());
        eprintln!("tblr se detuvo: {e}");
        return ExitCode::FAILURE;
    }
    if let Some(st) = app.restart.take() {
        drop(app);
        rt.shutdown_timeout(Duration::from_millis(300));
        if let Err(e) = tblr_infrastructure::files::restart_self(&st) {
            eprintln!("tblr no pudo reiniciarse: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut app::App) -> std::io::Result<()> {
    let mut last_tick = Instant::now();
    loop {
        if app.dirty {
            terminal.draw(|f| ui::draw(f, app))?;
            app.dirty = false;
        }
        if app.quit {
            return Ok(());
        }
        let timeout = TICK.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(k) if k.kind != KeyEventKind::Release => app.on_key(k),
                Event::Mouse(m) => app.on_mouse(m),
                Event::Paste(s) => app.on_paste(&s),
                Event::Resize(..) => app.dirty = true,
                Event::FocusGained => {
                    app.focused();
                    app.dirty = true;
                }
                _ => {}
            }
        }
        app.poll();
        if last_tick.elapsed() >= TICK {
            app.tick();
            last_tick = Instant::now();
        }
    }
}
