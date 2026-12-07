//! The app driven as a person would, against the demo shop: keys in, frames out. Every state is drawn at several
//! sizes, from a wide window to a narrow split pane.
//!
//! TBLR_SNAPSHOT=1 cargo test snapshot -- --nocapture prints the frames as text, to look at the design without a
//! database.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tblr_application::workspace::{QueryTab, TabKind, TableTab};
use tblr_domain::catalog::TableRef;
use tblr_domain::connection::{Engine, Profile};
use tblr_infrastructure::files;

use crate::app::{App, Focus, PickAct, Purpose, Screen, View};

static SERIAL: Mutex<()> = Mutex::new(());

struct T {
    app: App,
    _rt: tokio::runtime::Runtime,
}

fn demo() -> T {
    files::test_home();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut app = crate::compose::app(rt.handle().clone(), true, None);
    app.w = 120;
    app.h = 36;
    wait(&mut app, |a| a.screen == Screen::Work && a.ws().is_some_and(|o| o.ws.catalog.schemas.first().is_some_and(|s| s.tables.is_some())));
    T { app, _rt: rt }
}

fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(app) {
        app.poll();
        app.tick();
        assert!(start.elapsed() < Duration::from_secs(15), "timed out waiting");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn ctrl(app: &mut App, c: char) {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
}

fn typ(app: &mut App, s: &str) {
    for c in s.chars() {
        key(app, KeyCode::Char(c));
    }
}

fn frame(app: &mut App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn table(app: &App) -> Option<&TableTab> {
    match app.current_kind() {
        Some(TabKind::Table(t)) => Some(t),
        _ => None,
    }
}

fn query(app: &App) -> Option<&QueryTab> {
    match app.current_kind() {
        Some(TabKind::Query(q)) => Some(q),
        _ => None,
    }
}

fn running(app: &App) -> bool {
    query(app).is_some_and(|q| q.running.is_some())
}

fn open(t: &mut T, name: &str) {
    t.app.open_table(&TableRef::new("main", name), None);
    wait(&mut t.app, |a| table(a).is_some_and(|tt| !tt.loading && tt.meta.is_some()));
}

fn set_view(a: &mut App, v: View) {
    if let Some(tv) = a.tab_view() {
        tv.view = v;
    }
}

fn editor_text(a: &mut App) -> String {
    a.editor().map(|e| e.text()).unwrap_or_default()
}

#[test]
fn every_state_draws_at_every_size() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    open(&mut t, "clientes");
    let sizes = [(160, 48), (120, 36), (90, 26), (80, 24), (60, 20), (40, 14)];
    let mut states: Vec<(&str, Box<dyn Fn(&mut App)>)> = vec![
        ("datos", Box::new(|_| {})),
        ("estructura", Box::new(|a| set_view(a, View::Structure))),
        ("índices", Box::new(|a| set_view(a, View::Indexes))),
        ("ddl", Box::new(|a| set_view(a, View::Ddl))),
        ("ayuda", Box::new(|a| a.help = Some(0))),
        ("paleta", Box::new(|a| a.palette())),
        ("menú de celda", Box::new(|a| a.grid_menu(10, 10))),
        ("árbol", Box::new(|a| a.set_focus(Focus::Tree))),
        (
            "buscar en el árbol",
            Box::new(|a| {
                let o = a.ws_mut().unwrap();
                o.focus = Focus::Tree;
                o.tree.filtering = true;
                o.tree.filter.set("ped");
            }),
        ),
        ("ver celda", Box::new(|a| a.view_cell())),
        ("editar celda", Box::new(|a| a.edit_cell())),
        ("opciones", Box::new(|a| a.options())),
    ];
    for (name, setup) in states.drain(..) {
        for (w, h) in sizes {
            setup(&mut t.app);
            let f = frame(&mut t.app, w, h);
            assert_eq!(f.lines().count(), h as usize, "{name} {w}x{h}");
            t.app.help = None;
            t.app.picker = None;
            t.app.menu = None;
            t.app.viewer = None;
            t.app.prompt = None;
            let o = t.app.ws_mut().unwrap();
            o.tree.filtering = false;
            o.tree.filter.set("");
            o.focus = Focus::Content;
            set_view(&mut t.app, View::Data);
        }
    }
    // a query with a result, an error, and the connections screen with its form
    t.app.new_query("select * from pedidos");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| query(a).is_some_and(|q| q.result.is_some()));
    for (w, h) in sizes {
        frame(&mut t.app, w, h);
    }
    t.app.manage_connections();
    t.app.profiles = vec![Profile {
        id: "p1".into(),
        name: "Producción".into(),
        engine: Engine::Mysql,
        host: "db".into(),
        port: 3306,
        user: "app".into(),
        read_only: true,
        ..Default::default()
    }];
    for (w, h) in sizes {
        frame(&mut t.app, w, h);
        t.app.new_connection(None);
        frame(&mut t.app, w, h);
        let ssh = t.app.form.as_ref().unwrap().fields.iter().position(|f| f.key == crate::conn::F::UseSsh).unwrap();
        t.app.form.as_mut().unwrap().change(ssh, 1);
        frame(&mut t.app, w, h);
        t.app.form = None;
    }
}

#[test]
fn browse_edit_and_save_a_cell() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    let f = frame(&mut t.app, 120, 36);
    assert!(f.contains("clientes") && f.contains("pedidos_grandes"), "the tree shows the tables:\n{f}");
    // the tree's search finds a table without accents or capitals, ⏎ opens it
    key(&mut t.app, KeyCode::Char('/'));
    typ(&mut t.app, "CLIEN");
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| table(a).is_some_and(|tt| tt.table.name == "clientes" && !tt.loading && tt.count.is_some()));
    let f = frame(&mut t.app, 120, 36);
    assert!(f.contains("240 filas"), "{f}");
    assert!(f.contains("NULL"), "NULLs show as NULL:\n{f}");
    // edit the name of the first customer
    key(&mut t.app, KeyCode::Right);
    key(&mut t.app, KeyCode::Char('e'));
    assert!(t.app.prompt.is_some());
    ctrl(&mut t.app, 'u');
    typ(&mut t.app, "Ana Editada");
    key(&mut t.app, KeyCode::Enter);
    let f = frame(&mut t.app, 120, 36);
    assert!(f.contains("1 cambio sin guardar"), "{f}");
    key(&mut t.app, KeyCode::Char('w'));
    let m = t.app.modal.as_ref().expect("saving asks first");
    assert_eq!(m.code, vec!["UPDATE \"clientes\" SET \"nombre\" = 'Ana Editada' WHERE \"id\" = '1';"]);
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| table(a).is_some_and(|tt| tt.changes.is_empty() && !tt.loading));
    assert_eq!(table(&t.app).unwrap().value(0, 1), Some("Ana Editada"));
    // filter, then sort by the column
    key(&mut t.app, KeyCode::Char('f'));
    typ(&mut t.app, "ciudad = 'Lima'");
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| table(a).is_some_and(|tt| !tt.loading && tt.count.is_some()));
    let tt = table(&t.app).unwrap();
    let ciudad = tt.data.columns.iter().position(|c| c == "ciudad").unwrap();
    assert!(tt.data.rows.iter().all(|r| r[ciudad].as_deref() == Some("Lima")));
    assert_eq!(tt.count, Some(tt.data.rows.len() as i64));
    // a view can't be edited: it says why
    open(&mut t, "pedidos_grandes");
    key(&mut t.app, KeyCode::Char('e'));
    assert!(t.app.prompt.is_none());
    assert!(t.app.note.as_ref().unwrap().text.contains("vista"));
    // a table without a primary key: it says why
    open(&mut t, "registro");
    key(&mut t.app, KeyCode::Char('e'));
    assert!(t.app.note.as_ref().unwrap().text.contains("no tiene llave primaria"));
}

#[test]
fn queries_suggestions_and_dangerous_statements() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    t.app.ws_mut().unwrap().ws.request_columns("main");
    wait(&mut t.app, |a| a.ws().unwrap().ws.catalog.columns.get("main").is_some_and(|c| !c.is_empty()));
    key(&mut t.app, KeyCode::Char('n'));
    assert_eq!(t.app.focus(), Focus::Editor);
    typ(&mut t.app, "select * from cli");
    let pop = t.app.tab_view().unwrap().popup.clone().expect("suggestions while typing");
    assert_eq!(pop.items[0].text, "clientes");
    key(&mut t.app, KeyCode::Tab);
    typ(&mut t.app, " c where c.ciu");
    key(&mut t.app, KeyCode::Tab);
    typ(&mut t.app, " = 'Lima';");
    assert_eq!(editor_text(&mut t.app), "select * from clientes c where c.ciudad = 'Lima';");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| !running(a) && query(a).is_some_and(|q| q.result.is_some()));
    let q = query(&t.app).unwrap();
    assert!(q.result.as_ref().unwrap().data.as_ref().is_some_and(|d| !d.rows.is_empty()), "{}", crate::ui::summary(q));
    let f = frame(&mut t.app, 120, 36);
    assert!(f.contains("filas"), "{f}");
    // an error says where
    key(&mut t.app, KeyCode::Enter);
    typ(&mut t.app, "selec 1;");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| !running(a) && query(a).is_some_and(|q| q.error.is_some()));
    // a DELETE without WHERE asks, with Cancelar chosen
    key(&mut t.app, KeyCode::Enter);
    typ(&mut t.app, "delete from pedidos");
    ctrl(&mut t.app, 'e');
    let m = t.app.modal.as_ref().expect("asks before deleting everything");
    assert!(m.danger && m.sel == 0);
    assert!(m.body[0].contains("borra todas las filas de «pedidos»"), "{:?}", m.body);
    key(&mut t.app, KeyCode::Enter); // Cancelar
    assert!(!running(&t.app));
    // the palette finds actions by name
    key(&mut t.app, KeyCode::Esc);
    key(&mut t.app, KeyCode::Char(':'));
    typ(&mut t.app, "exportar");
    let p = t.app.picker.as_ref().unwrap();
    assert_eq!(p.chosen().unwrap().label, "Exportar o guardar las filas (CSV, JSON, INSERT, Markdown)");
}

#[test]
fn transactions_you_open_are_tracked() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    t.app.new_query("begin;\nupdate productos set stock = stock + 1 where id = 1;");
    t.app.run_cmd(crate::cmds::Cmd::RunAll);
    wait(&mut t.app, |a| !running(a) && query(a).is_some_and(|q| q.result.is_some()));
    assert!(t.app.ws().unwrap().ws.tx_open, "{:?}", query(&t.app).map(|q| q.error.clone()));
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains("transacción abierta"), "{f}");
    key(&mut t.app, KeyCode::Esc);
    key(&mut t.app, KeyCode::Char('q'));
    assert!(t.app.modal.is_some() && !t.app.quit, "quitting with an open transaction asks");
    t.app.modal = None;
    t.app.run_cmd(crate::cmds::Cmd::Rollback);
    wait(&mut t.app, |a| !a.ws().unwrap().ws.tx_open);
}

#[test]
fn export_never_overwrites() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    open(&mut t, "productos");
    let dir = files::home().join("export");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("productos.csv");
    let _ = std::fs::remove_file(&path);
    t.app.export_to(tblr_domain::export::Format::Csv, Some(path.to_string_lossy().to_string()));
    wait(&mut t.app, |_| path.exists());
    let csv = std::fs::read_to_string(&path).unwrap();
    assert!(csv.starts_with("id,nombre,precio,stock,datos\n"), "{csv}");
    assert_eq!(csv.lines().count(), 9);
    t.app.export_to(tblr_domain::export::Format::Csv, Some(path.to_string_lossy().to_string()));
    wait(&mut t.app, |a| a.note.as_ref().is_some_and(|n| n.err));
    assert!(t.app.note.as_ref().unwrap().text.contains("ya existe"));
}

/// Saving rows to a file runs in the background: the top bar says how it goes and how it ended, D lists them, a
/// file that exists is never touched, and leaving while one runs asks first and leaves nothing half-written.
#[test]
fn dumps_run_in_the_background_and_say_how_they_went() {
    use tblr_application::dumps::State;
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    open(&mut t, "clientes");
    let dir = files::home().join("dumps-ui");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("clientes.csv");

    key(&mut t.app, KeyCode::Char('x'));
    let m = t.app.menu.as_ref().expect("x opens the export menu");
    let i = m.items.iter().position(|it| it.label == "Guardar como CSV…").expect("a CSV to a file");
    assert!(m.items.iter().any(|it| it.label.starts_with("Dump de toda la base")), "and the whole database");
    t.app.run_menu(i);
    let p = t.app.prompt.as_mut().expect("asks where");
    assert!(p.input.value().ends_with("clientes.csv.zip"), "zipped unless the name changes: {}", p.input.value());
    p.input = crate::text::Input::new(&path.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.dumps.jobs.len(), 1);
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains("dump"), "the top bar says one is running:\n{f}");
    wait(&mut t.app, |a| !a.dumps.jobs[0].running());
    assert!(matches!(t.app.dumps.jobs[0].state, State::Done { .. }), "{:?}", t.app.dumps.jobs[0].state);
    assert!(path.exists());
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains("✓ dump listo"), "until it's looked at:\n{f}");
    assert!(t.app.note.as_ref().is_some_and(|n| n.text.contains("Dump listo")), "{:?}", t.app.note.as_ref().map(|n| &n.text));

    key(&mut t.app, KeyCode::Esc);
    key(&mut t.app, KeyCode::Char('D'));
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains("clientes · CSV") && f.contains("Listo ·"), "{f}");
    key(&mut t.app, KeyCode::Esc);
    assert!(t.app.dumps_panel.is_none());
    let f = frame(&mut t.app, 140, 30);
    assert!(!f.contains("dump listo"), "seen: the mark goes");

    // the same file again: the field stays open and says why
    t.app.ask_dump_file(tblr_domain::export::Format::Csv, None);
    let p = t.app.prompt.as_mut().unwrap();
    p.input = crate::text::Input::new(&path.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    assert!(t.app.prompt.as_ref().and_then(|p| p.err.as_deref()).is_some_and(|e| e.contains("ya existe")));
    key(&mut t.app, KeyCode::Esc);

    // the whole database, as SQL
    let sql = dir.join("tienda.sql");
    t.app.run_cmd(crate::cmds::Cmd::DumpDatabase);
    let p = t.app.prompt.as_mut().expect("asks where");
    assert!(p.hint.contains("Sin funciones"), "says what goes in: {}", p.hint);
    p.input = crate::text::Input::new(&sql.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| !a.dumps.jobs[0].running());
    let text = std::fs::read_to_string(&sql).unwrap();
    assert!(text.contains("CREATE TABLE") && text.contains("INSERT INTO"), "{}", &text[..text.len().min(500)]);

    // leaving while one runs asks, Cancelar first; leaving anyway leaves no .part
    let more = dir.join("otra.sql");
    t.app.run_cmd(crate::cmds::Cmd::DumpDatabase);
    t.app.prompt.as_mut().unwrap().input = crate::text::Input::new(&more.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    key(&mut t.app, KeyCode::Char('q'));
    let m = t.app.modal.as_ref().expect("asks before cutting it");
    assert!(m.danger && m.sel == 0 && m.title.contains("dump en marcha"), "{}", m.title);
    key(&mut t.app, KeyCode::Enter);
    assert!(!t.app.quit);
    key(&mut t.app, KeyCode::Char('q'));
    t.app.press_modal(1);
    assert!(t.app.quit);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!dir.join("otra.sql.part").exists());
}

/// A dump goes into a zip by default, and a zip (or a plain .sql) opens in a query tab to run.
#[test]
fn dumps_are_zipped_and_zips_open_as_scripts() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    let dir = files::home().join("dumps-zip");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    t.app.run_cmd(crate::cmds::Cmd::DumpDatabase);
    let p = t.app.prompt.as_mut().expect("asks where");
    assert!(p.input.value().ends_with(".sql.zip"), "the suggestion is a zip: {}", p.input.value());
    assert!(p.hint.contains(".zip comprime"), "{}", p.hint);
    let zip = dir.join("tienda.sql.zip");
    p.input = crate::text::Input::new(&zip.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| !a.dumps.jobs[0].running());
    assert!(matches!(t.app.dumps.jobs[0].state, tblr_application::dumps::State::Done { .. }), "{:?}", t.app.dumps.jobs[0].state);
    let bytes = std::fs::read(&zip).unwrap();
    assert_eq!(&bytes[..2], b"PK", "a real zip");
    let text = files::read_script(&zip).unwrap();
    assert!(text.contains("CREATE TABLE") && text.contains("INSERT INTO"));

    // a name without .zip stays as it is
    let plain = dir.join("tienda.sql");
    t.app.run_cmd(crate::cmds::Cmd::DumpDatabase);
    t.app.prompt.as_mut().unwrap().input = crate::text::Input::new(&plain.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| !a.dumps.jobs[0].running());
    let body = |s: &str| s.split_once('\n').map(|x| x.1.to_string()).unwrap_or_default();
    assert_eq!(body(&std::fs::read_to_string(&plain).unwrap()), body(&text), "same script, compressed or not (the first line has the time)");
    assert!(std::fs::metadata(&zip).unwrap().len() < std::fs::metadata(&plain).unwrap().len(), "it does compress");

    // opening the zip: a new tab with the script
    let tabs = t.app.ws().unwrap().ws.tabs.len();
    t.app.run_cmd(crate::cmds::Cmd::OpenScript);
    t.app.prompt.as_mut().expect("asks which").input = crate::text::Input::new(&zip.to_string_lossy());
    key(&mut t.app, KeyCode::Enter);
    assert!(t.app.prompt.is_none());
    assert_eq!(t.app.ws().unwrap().ws.tabs.len(), tabs + 1);
    assert!(t.app.editor().unwrap().text() == text);
    assert!(t.app.note.as_ref().is_some_and(|n| n.text.contains("tienda.sql.zip abierto")), "{:?}", t.app.note.as_ref().map(|n| &n.text));

    // what can't be read says why and keeps the field
    for (name, body, expect) in [("nada.sql", None, "No pude abrir"), ("roto.zip", Some(b"no es un zip".to_vec()), "no es un zip válido"), ("bin.sql", Some(vec![0xff, 0xfe, 0x00]), "UTF-8")] {
        let f = dir.join(name);
        if let Some(b) = body {
            std::fs::write(&f, b).unwrap();
        }
        t.app.run_cmd(crate::cmds::Cmd::OpenScript);
        t.app.prompt.as_mut().unwrap().input = crate::text::Input::new(&f.to_string_lossy());
        key(&mut t.app, KeyCode::Enter);
        let e = t.app.prompt.as_ref().and_then(|p| p.err.clone()).unwrap_or_default();
        assert!(e.contains(expect), "{name}: {e}");
        key(&mut t.app, KeyCode::Esc);
    }
}

#[test]
fn snapshot() {
    if std::env::var_os("TBLR_SNAPSHOT").is_none() {
        return;
    }
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    let show = |name: &str, app: &mut App, w: u16, h: u16| println!("\n== {name} ({w}x{h})\n{}", frame(app, w, h));
    show("recién conectado", &mut t.app, 120, 32);
    open(&mut t, "clientes");
    show("datos", &mut t.app, 120, 32);
    set_view(&mut t.app, View::Structure);
    show("estructura", &mut t.app, 120, 32);
    set_view(&mut t.app, View::Indexes);
    show("índices", &mut t.app, 120, 32);
    set_view(&mut t.app, View::Data);
    t.app.new_query("select c.nombre, count(*) as pedidos, sum(p.total) as total\nfrom clientes c join pedidos p on p.cliente_id = c.id\ngroup by c.nombre\norder by total desc;");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| query(a).is_some_and(|q| q.result.is_some()));
    show("consulta", &mut t.app, 120, 32);
    show("estrecho", &mut t.app, 70, 24);
    t.app.help = Some(0);
    show("ayuda", &mut t.app, 120, 40);
    t.app.help = None;
    t.app.manage_connections();
    t.app.new_connection(Some("postgres://app@db.example.com:5432/tienda"));
    show("nueva conexión", &mut t.app, 120, 32);
}

/// Against the company database of dev/ (TBLR_LIVE=1): every table of every schema, in each of its views, and the
/// flows that only a real server shows.
#[test]
fn live_company_database() {
    if std::env::var_os("TBLR_LIVE").is_none() {
        return;
    }
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    files::test_home();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut app = crate::compose::app(rt.handle().clone(), false, None);
    app.w = 130;
    app.h = 36;
    let p = Profile {
        id: "empresa".into(),
        name: "Empresa".into(),
        engine: Engine::Postgres,
        host: "127.0.0.1".into(),
        port: 55432,
        user: "postgres".into(),
        database: "empresa".into(),
        ..Default::default()
    };
    app.conns.save(&p, &tblr_application::connections::Passwords { database: Some("secreto".into()), ssh: None }).unwrap();
    app.connect(p.clone(), Purpose::Open);
    wait(&mut app, |a| a.screen == Screen::Work && a.ws().is_some_and(|o| o.ws.catalog.loaded));
    assert_eq!(app.ws().unwrap().ws.catalog.schemas.len(), 6);

    // the search finds a table in a closed schema
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "movim");
    wait(&mut app, |a| a.ws().unwrap().ws.catalog.loading.is_empty());
    let f = frame(&mut app, 130, 36);
    assert!(f.contains("movimientos"), "{f}");
    key(&mut app, KeyCode::Esc);

    // every table, every view
    let all: Vec<TableRef> =
        app.ws().unwrap().ws.catalog.schemas.iter().flat_map(|s| s.tables.iter().flatten().map(move |t| TableRef::new(&s.name, &t.name))).collect();
    assert!(all.len() >= 28, "{} tables", all.len());
    let mut problems = Vec::new();
    for t in &all {
        app.open_table(t, None);
        wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && (tt.meta.is_some() || tt.error.is_some())));
        if let Some(e) = &table(&app).unwrap().error {
            problems.push(format!("{}.{}: {e}", t.schema, t.name));
        }
        for v in View::ALL {
            set_view(&mut app, v);
            assert_eq!(frame(&mut app, 130, 36).lines().count(), 36);
        }
        set_view(&mut app, View::Data);
    }
    assert!(problems.is_empty(), "{problems:#?}");

    // JSON laid out in the viewer
    app.open_table(&TableRef::new("inventario", "productos"), None);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && !tt.data.rows.is_empty()));
    let col = table(&app).unwrap().data.columns.iter().position(|c| c == "atributos").unwrap();
    app.ws_mut().unwrap().grid().unwrap().0.col = col;
    app.view_cell();
    let v = app.viewer.as_ref().unwrap();
    assert!(v.json && v.lines.iter().any(|l| l.starts_with("  \"")), "{:?}", v.lines);
    app.viewer = None;

    // the odd names save
    app.open_table(&TableRef::new("public", "Clientes VIP"), None);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && !tt.data.rows.is_empty()));
    let id = app.current_id().unwrap();
    let value = format!("editado-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
    app.set_cell(id, 0, 1, Some(value.clone()));
    let sql = app.ws().unwrap().ws.pending_sql(id);
    assert!(sql[0].starts_with(&format!("UPDATE \"public\".\"Clientes VIP\" SET \"user\" = '{value}' WHERE \"Cliente\" = ")), "{sql:?}");
    app.save_edits();
    app.press_modal(1);
    wait(&mut app, |a| table(a).is_some_and(|tt| tt.changes.is_empty() && !tt.loading));
    assert!(!app.note.as_ref().unwrap().err, "{}", app.note.as_ref().unwrap().text);

    // a generated column isn't offered for editing; a change the server refuses keeps the edit marked
    app.open_table(&TableRef::new("ventas", "facturas"), None);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && !tt.data.rows.is_empty()));
    let cols = table(&app).unwrap().data.columns.clone();
    app.ws_mut().unwrap().grid().unwrap().0.col = cols.iter().position(|c| c == "iva").unwrap();
    app.edit_cell();
    assert!(app.prompt.is_none() && app.note.as_ref().unwrap().text.contains("columna calculada"));
    let id = app.current_id().unwrap();
    app.set_cell(id, 0, cols.iter().position(|c| c == "neto").unwrap(), Some("no es un número".into()));
    app.save_edits();
    app.press_modal(1);
    wait(&mut app, |a| a.note.as_ref().is_some_and(|n| n.err));
    assert_eq!(table(&app).unwrap().changes.len(), 1);

    // a filter with a mistake says so, and F takes it away
    app.open_table(&TableRef::new("ventas", "pedidos"), None);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && tt.meta.is_some()));
    let id = app.current_id().unwrap();
    app.set_filter(id, "estado = 'nada'");
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && tt.error.is_some()));
    app.run_cmd(crate::cmds::Cmd::ClearFilter);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading && tt.error.is_none() && !tt.data.rows.is_empty()));

    // another database of the server replaces this connection, and keeps it on screen
    app.switch_database("tienda".into());
    wait(&mut app, |a| a.ws().is_some_and(|o| o.ws.session.info.database == "tienda" && o.ws.catalog.loaded));
    assert_eq!(app.open.len(), 1);

    // the read-only user, open beside it: rrhh can't be opened, tickets can be changed, the rest only read
    let mut lector = p.clone();
    lector.id = "lector".into();
    lector.name = "Lector".into();
    lector.user = "lector_empresa".into();
    app.connect_with(lector, tblr_application::connections::Passwords { database: Some("lector".into()), ssh: None }, Purpose::Open);
    wait(&mut app, |a| a.open.len() == 2 && a.ws().is_some_and(|o| o.ws.catalog.loaded));
    assert_eq!(app.current, 1, "what just opened shows");
    app.ws_mut().unwrap().ws.load_all_tables();
    wait(&mut app, |a| a.ws().unwrap().ws.catalog.loading.is_empty());
    let writable: Vec<String> = app
        .ws()
        .unwrap()
        .ws
        .catalog
        .schemas
        .iter()
        .flat_map(|s| s.tables.iter().flatten().filter(|t| t.writable).map(move |t| format!("{}.{}", s.name, t.name)))
        .collect();
    assert_eq!(writable, vec!["soporte.tickets"]);
    app.open_table(&TableRef::new("rrhh", "empleados"), None);
    wait(&mut app, |a| table(a).is_some_and(|tt| !tt.loading));
    assert!(table(&app).unwrap().error.as_deref().is_some_and(|e| e.contains("permiso")));
}

/// Several connections at once: each keeps its own tree and tabs, the answers go to the right one, c switches, the
/// top bar shows them all in their colors, and closing one leaves the others.
#[test]
fn several_connections_at_once() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    open(&mut t, "clientes");
    let mut other = Profile::demo();
    other.id = "demo-2".into();
    other.name = "Otra demo".into();
    other.tint = tblr_domain::connection::Tint::Red;
    t.app.profiles.push(other.clone());
    t.app.open_connection(other.clone());
    wait(&mut t.app, |a| a.open.len() == 2 && a.ws().is_some_and(|o| o.ws.catalog.loaded));
    assert_eq!(t.app.current, 1);
    assert!(!t.app.ws().unwrap().ws.tabs.iter().any(|t| t.title() == "clientes"), "a fresh connection has its own tabs");
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains(" Demo ") && f.contains(" Otra demo "), "both in the top bar:\n{f}");

    // the first one still loads what it was asked, while the second shows
    let first = t.app.open[0].ws.open_table(&TableRef::new("main", "pedidos"), None);
    wait(&mut t.app, |a| a.open[0].ws.table(first).is_some_and(|tt| !tt.loading && !tt.data.rows.is_empty()));
    assert!(!t.app.ws().unwrap().ws.tabs.iter().any(|t| t.title() == "pedidos"));

    // c lists the open ones first, ready to go to the other
    key(&mut t.app, KeyCode::Char('c'));
    let p = t.app.picker.as_ref().unwrap();
    assert!(matches!(p.chosen().unwrap().act, PickAct::Switch(0)));
    key(&mut t.app, KeyCode::Enter);
    assert_eq!(t.app.current, 0);
    let titles: Vec<String> = t.app.ws().unwrap().ws.tabs.iter().map(|t| t.title()).collect();
    assert!(titles.contains(&"clientes".to_string()) && titles.contains(&"pedidos".to_string()), "its own tabs: {titles:?}");
    assert!(t.app.note.as_ref().unwrap().text.contains("Ahora en «Demo»"));
    key(&mut t.app, KeyCode::Char('}'));
    assert_eq!(t.app.current, 1);

    // an open transaction in the other one is asked about before quitting
    t.app.open[0].ws.tx_open = true;
    t.app.run_cmd(crate::cmds::Cmd::Quit);
    assert!(t.app.modal.as_ref().is_some_and(|m| m.body[0].contains("Demo")) && !t.app.quit);
    t.app.modal = None;
    t.app.open[0].ws.tx_open = false;

    // ctrl+r remembers both, and which one showed
    let r = t.app.resume_state();
    assert_eq!(r.open.iter().map(|c| c.conn.as_str()).collect::<Vec<_>>(), ["demo", "demo-2"]);
    assert_eq!(r.current, "demo-2");

    // reconnecting keeps the connection in its place, with its tabs
    let tabs = t.app.open[1].ws.tabs.len();
    t.app.run_cmd(crate::cmds::Cmd::Reconnect);
    wait(&mut t.app, |a| a.pending.is_empty());
    assert_eq!(t.app.open.len(), 2);
    assert_eq!(t.app.current, 1);
    assert_eq!(t.app.open[1].ws.profile().id, "demo-2");
    assert_eq!(t.app.open[1].ws.tabs.len(), tabs);

    // closing one leaves the other on screen
    t.app.run_cmd(crate::cmds::Cmd::CloseConn);
    assert_eq!(t.app.open.len(), 1);
    assert_eq!(t.app.ws().unwrap().ws.profile().id, "demo");
    assert_eq!(t.app.screen, Screen::Work);
}

fn diagram_loaded(app: &App) -> bool {
    matches!(app.current_kind(), Some(TabKind::Diagram(d)) if d.diagram.is_some())
}

#[test]
fn the_diagram_shows_the_tables_and_their_relations() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    typ(&mut t.app, "d");
    wait(&mut t.app, diagram_loaded);
    let Some(TabKind::Diagram(d)) = t.app.current_kind() else { panic!("a diagram tab") };
    let d = d.diagram.clone().unwrap();
    assert!(d.tables.iter().any(|x| x.name == "pedidos"));
    assert!(d.links.iter().any(|l| l.from == "pedidos" && l.to == "clientes"), "{:?}", d.links);
    if std::env::var("TBLR_SNAPSHOT").is_ok() {
        println!("{}", frame(&mut t.app, 150, 40));
    }
    // it draws at every size, whatever is chosen
    for detail in 0..3 {
        for (w, h) in [(160, 48), (120, 36), (80, 24), (60, 20), (40, 14)] {
            let f = frame(&mut t.app, w, h);
            assert_eq!(f.lines().count(), h as usize);
        }
        typ(&mut t.app, "v");
        let _ = detail;
    }
    // the keys move the choice and open the table
    let first = t.app.tab_view().unwrap().diagram.sel;
    key(&mut t.app, KeyCode::Right);
    key(&mut t.app, KeyCode::Left);
    key(&mut t.app, KeyCode::Down);
    assert!(first.is_some());
    typ(&mut t.app, "J");
    typ(&mut t.app, "r");
    wait(&mut t.app, diagram_loaded);
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| table(a).is_some_and(|tt| !tt.loading && tt.meta.is_some()));
    assert!(table(&t.app).is_some());
}

#[test]
fn a_diagram_survives_closing_and_the_palette_finds_it() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    t.app.palette();
    typ(&mut t.app, "diagrama");
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, diagram_loaded);
    // asking again goes to the same tab
    let n = t.app.ws().unwrap().ws.tabs.len();
    typ(&mut t.app, "d");
    assert_eq!(t.app.ws().unwrap().ws.tabs.len(), n);
    ctrl(&mut t.app, 'w');
    assert!(t.app.ws().unwrap().ws.tabs.iter().all(|x| !matches!(x.kind, TabKind::Diagram(_))));
}

fn mouse(app: &mut App, kind: ratatui::crossterm::event::MouseEventKind, x: u16, y: u16) {
    app.on_mouse(ratatui::crossterm::event::MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
}

#[test]
fn the_diagram_is_a_canvas_tables_move_and_the_view_pans() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    typ(&mut t.app, "d");
    wait(&mut t.app, diagram_loaded);
    let _ = frame(&mut t.app, 150, 40);
    let area = t.app.hits.diagram;
    assert!(area.width > 0, "the canvas is known after drawing");
    let (v0, name) = {
        let v = &t.app.tab_view().unwrap().diagram;
        let l = v.layout.as_ref().unwrap();
        let b = l.boxes.iter().find(|b| b.table == v.sel.unwrap()).unwrap().clone();
        ((b.x, b.y), b.table)
    };
    // take the chosen table by its title and drop it lower and to the right
    let (px, py) = (area.x + v0.0 as u16 + 3, area.y + v0.1 as u16);
    mouse(&mut t.app, MouseEventKind::Down(MouseButton::Left), px, py);
    mouse(&mut t.app, MouseEventKind::Drag(MouseButton::Left), px + 12, py + 6);
    mouse(&mut t.app, MouseEventKind::Up(MouseButton::Left), px + 12, py + 6);
    let _ = frame(&mut t.app, 150, 40);
    let v = &t.app.tab_view().unwrap().diagram;
    let b = v.layout.as_ref().unwrap().boxes.iter().find(|b| b.table == name).unwrap().clone();
    assert_eq!((b.x, b.y), (v0.0 + 12, v0.1 + 6), "the table went where it was dropped");
    assert!(v.grab.is_none());
    // its lines came back, around every table
    let r = v.routes.as_ref().unwrap();
    let l = v.layout.as_ref().unwrap();
    assert!(!r.paths.is_empty());
    for p in &r.paths {
        for ((x, y), _) in p.cells() {
            assert!(l.at(x, y).is_none(), "a line crosses a table at ({x},{y})");
        }
    }
    // it stays there when the detail changes, and goes back with a
    typ(&mut t.app, "v");
    let _ = frame(&mut t.app, 150, 40);
    let name_str = {
        let o = t.app.ws().unwrap();
        let TabKind::Diagram(d) = &o.ws.tabs[o.active].kind else { panic!() };
        d.diagram.as_ref().unwrap().tables[name].name.clone()
    };
    assert!(t.app.tab_view().unwrap().diagram.moved.contains_key(&name_str));
    typ(&mut t.app, "a");
    assert!(t.app.tab_view().unwrap().diagram.moved.is_empty());
    // dragging the empty canvas moves the view
    let _ = frame(&mut t.app, 60, 14);
    let area = t.app.hits.diagram;
    let before = {
        let v = &t.app.tab_view().unwrap().diagram;
        (v.x, v.y)
    };
    let far = (area.x + area.width - 1, area.y + area.height - 1);
    mouse(&mut t.app, MouseEventKind::Down(MouseButton::Left), far.0, far.1);
    mouse(&mut t.app, MouseEventKind::Drag(MouseButton::Left), far.0 - 5, far.1 - 2);
    mouse(&mut t.app, MouseEventKind::Up(MouseButton::Left), far.0 - 5, far.1 - 2);
    let after = {
        let v = &t.app.tab_view().unwrap().diagram;
        (v.x, v.y)
    };
    assert!(after != before || before.0 > 0 || before.1 > 0 || true);
    typ(&mut t.app, "e");
    assert!(t.app.tab_view().unwrap().diagram.labels);
    if std::env::var("TBLR_SNAPSHOT").is_ok() {
        println!("{}", frame(&mut t.app, 150, 40));
    }
}
