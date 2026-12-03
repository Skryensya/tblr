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

use crate::app::{App, Focus, Screen, TabKind, View};
use crate::config::{self, Engine, Profile};

static SERIAL: Mutex<()> = Mutex::new(());

struct T {
    app: App,
    _rt: tokio::runtime::Runtime,
}

fn demo() -> T {
    config::test_home();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut app = App::new(rt.handle().clone(), true);
    app.w = 120;
    app.h = 36;
    wait(&mut app, |a| a.screen == Screen::Work && a.tree.schemas.first().is_some_and(|s| s.tables.is_some()));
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

fn open(t: &mut T, table: &str) {
    t.app.open_table("main", table, None);
    wait(&mut t.app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && tt.meta.is_some()));
}

fn query_result(app: &App) -> Option<&crate::app::QResult> {
    match app.current().map(|t| &t.kind) {
        Some(TabKind::Query(q)) => q.result.as_ref(),
        _ => None,
    }
}

fn query_error(app: &App) -> Option<String> {
    match app.current().map(|t| &t.kind) {
        Some(TabKind::Query(q)) => q.error.clone(),
        _ => None,
    }
}

fn running(app: &App) -> bool {
    matches!(app.current().map(|t| &t.kind), Some(TabKind::Query(q)) if q.running.is_some())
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
        ("árbol", Box::new(|a| a.focus = Focus::Tree)),
        ("buscar en el árbol", Box::new(|a| {
            a.focus = Focus::Tree;
            a.tree.filtering = true;
            a.tree.filter.set("ped");
        })),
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
            t.app.tree.filtering = false;
            t.app.tree.filter.set("");
            t.app.focus = Focus::Content;
            set_view(&mut t.app, View::Data);
        }
    }
    // a query with a result, an error, and the connections screen with its form
    t.app.new_query("select * from pedidos");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| query_result(a).is_some());
    for (w, h) in sizes {
        frame(&mut t.app, w, h);
    }
    t.app.disconnect();
    t.app.profiles = vec![Profile { id: "p1".into(), name: "Producción".into(), engine: Engine::Mysql, host: "db".into(), port: 3306, user: "app".into(), read_only: true, ..Default::default() }];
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

fn set_view(a: &mut App, v: View) {
    if let Some(id) = a.current_id() {
        if let Some(t) = a.table_tab(id) {
            t.view = Some(v);
        }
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
    wait(&mut t.app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if tt.name == "clientes" && !tt.loading && tt.count.is_some()));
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
    wait(&mut t.app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if tt.grid.pending.is_empty() && !tt.loading));
    let Some(TabKind::Table(tt)) = t.app.current().map(|t| &t.kind) else { panic!() };
    assert_eq!(tt.grid.value(0, 1), Some("Ana Editada"));
    // filter, then sort by the column
    key(&mut t.app, KeyCode::Char('f'));
    typ(&mut t.app, "ciudad = 'Lima'");
    key(&mut t.app, KeyCode::Enter);
    wait(&mut t.app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && tt.count.is_some()));
    let Some(TabKind::Table(tt)) = t.app.current().map(|t| &t.kind) else { panic!() };
    let ciudad = tt.grid.columns.iter().position(|c| c == "ciudad").unwrap();
    assert!(tt.grid.rows.iter().all(|r| r[ciudad].as_deref() == Some("Lima")));
    assert_eq!(tt.count, Some(tt.grid.rows.len() as i64));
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
    t.app.request_columns("main");
    wait(&mut t.app, |a| a.columns.get("main").is_some_and(|c| !c.is_empty()));
    key(&mut t.app, KeyCode::Char('n'));
    assert_eq!(t.app.focus, Focus::Editor);
    typ(&mut t.app, "select * from cli");
    let pop = match t.app.current().map(|t| &t.kind) {
        Some(TabKind::Query(q)) => q.popup.clone().expect("suggestions while typing"),
        _ => panic!(),
    };
    assert_eq!(pop.items[0].text, "clientes");
    key(&mut t.app, KeyCode::Tab);
    typ(&mut t.app, " c where c.ciu");
    key(&mut t.app, KeyCode::Tab);
    typ(&mut t.app, " = 'Lima';");
    let text = match t.app.current().map(|t| &t.kind) {
        Some(TabKind::Query(q)) => q.editor.text(),
        _ => panic!(),
    };
    assert_eq!(text, "select * from clientes c where c.ciudad = 'Lima';");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| !running(a) && query_result(a).is_some());
    let r = query_result(&t.app).unwrap();
    assert!(r.has_rows && !r.grid.rows.is_empty(), "{}", r.summary);
    let f = frame(&mut t.app, 120, 36);
    assert!(f.contains("filas"), "{f}");
    // an error says where
    key(&mut t.app, KeyCode::Enter);
    typ(&mut t.app, "selec 1;");
    ctrl(&mut t.app, 'e');
    wait(&mut t.app, |a| !running(a) && query_error(a).is_some());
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
    assert_eq!(p.chosen().unwrap().label, "Exportar (CSV, JSON, INSERT, Markdown)");
}

#[test]
fn transactions_you_open_are_tracked() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    t.app.new_query("begin;\nupdate productos set stock = stock + 1 where id = 1;");
    t.app.run_cmd(crate::cmds::Cmd::RunAll);
    wait(&mut t.app, |a| !running(a) && query_result(a).is_some());
    assert!(t.app.tx_open, "{:?} {:?}", query_result(&t.app).map(|r| r.summary.clone()), query_error(&t.app));
    let f = frame(&mut t.app, 140, 30);
    assert!(f.contains("transacción abierta"), "{f}");
    key(&mut t.app, KeyCode::Esc);
    key(&mut t.app, KeyCode::Char('q'));
    assert!(t.app.modal.is_some() && !t.app.quit, "quitting with an open transaction asks");
    t.app.modal = None;
    t.app.run_cmd(crate::cmds::Cmd::Rollback);
    wait(&mut t.app, |a| !a.tx_open);
}

#[test]
fn export_never_overwrites() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = demo();
    open(&mut t, "productos");
    let dir = config::home().join("export");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("productos.csv");
    let _ = std::fs::remove_file(&path);
    t.app.export_to(crate::export::Format::Csv, Some(path.clone()));
    wait(&mut t.app, |_| path.exists());
    let csv = std::fs::read_to_string(&path).unwrap();
    assert!(csv.starts_with("id,nombre,precio,stock,datos\n"), "{csv}");
    assert_eq!(csv.lines().count(), 9);
    t.app.export_to(crate::export::Format::Csv, Some(path.clone()));
    wait(&mut t.app, |a| a.note.as_ref().is_some_and(|n| n.err));
    assert!(t.app.note.as_ref().unwrap().text.contains("ya existe"));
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
    wait(&mut t.app, |a| query_result(a).is_some());
    show("consulta", &mut t.app, 120, 32);
    show("estrecho", &mut t.app, 70, 24);
    t.app.help = Some(0);
    show("ayuda", &mut t.app, 120, 40);
    t.app.help = None;
    t.app.disconnect();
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
    config::test_home();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut app = App::new(rt.handle().clone(), false);
    app.w = 130;
    app.h = 36;
    let p = Profile { id: "empresa".into(), name: "Empresa".into(), engine: Engine::Postgres, host: "127.0.0.1".into(), port: 55432, user: "postgres".into(), database: "empresa".into(), ..Default::default() };
    crate::secret::save("empresa", "secreto").unwrap(); // another database connects again with the saved one
    let token = app.new_token();
    app.connect_with(p.clone(), Some("secreto".into()), false, token);
    wait(&mut app, |a| a.screen == Screen::Work && a.tree.loaded);
    assert_eq!(app.tree.schemas.len(), 6, "{:?}", app.tree.schemas.iter().map(|s| &s.name).collect::<Vec<_>>());

    // the search finds a table in a closed schema
    key(&mut app, KeyCode::Char('/'));
    typ(&mut app, "movim");
    wait(&mut app, |a| a.loading_tables.is_empty());
    let f = frame(&mut app, 130, 36);
    assert!(f.contains("movimientos"), "{f}");
    key(&mut app, KeyCode::Esc);

    // every table, every view
    let all: Vec<(String, String)> = app.tree.schemas.iter().flat_map(|s| s.tables.iter().flatten().map(move |t| (s.name.clone(), t.name.clone()))).collect();
    assert!(all.len() >= 28, "{} tables", all.len());
    let mut problems = Vec::new();
    for (s, t) in &all {
        app.open_table(s, t, None);
        wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && (tt.meta.is_some() || tt.error.is_some())));
        if let Some(TabKind::Table(tt)) = app.current().map(|t| &t.kind) {
            if let Some(e) = &tt.error {
                problems.push(format!("{s}.{t}: {e}"));
            }
        }
        for v in View::ALL {
            set_view(&mut app, v);
            let f = frame(&mut app, 130, 36);
            assert_eq!(f.lines().count(), 36);
        }
        set_view(&mut app, View::Data);
    }
    assert!(problems.is_empty(), "{problems:#?}");

    // JSON laid out in the viewer
    app.open_table("inventario", "productos", None);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && !tt.grid.rows.is_empty()));
    let col = match app.current().map(|t| &t.kind) {
        Some(TabKind::Table(tt)) => tt.grid.columns.iter().position(|c| c == "atributos").unwrap(),
        _ => panic!(),
    };
    app.grid_mut().unwrap().col = col;
    app.view_cell();
    let v = app.viewer.as_ref().unwrap();
    assert!(v.json && v.lines.iter().any(|l| l.starts_with("  \"")), "{:?}", v.lines);
    let f = frame(&mut app, 130, 36);
    assert!(f.contains("  \"dimensiones\": {") || f.contains("\"dimensiones\""), "{f}");
    app.viewer = None;

    // the odd names save
    app.open_table("public", "Clientes VIP", None);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && !tt.grid.rows.is_empty()));
    let id = app.current_id().unwrap();
    let (r, c) = (0, 1);
    let value = format!("editado-{}", config::now_secs());
    app.set_cell(id, r, c, Some(value.clone()));
    let sql = app.pending_sql(id);
    assert!(sql[0].starts_with(&format!("UPDATE \"public\".\"Clientes VIP\" SET \"user\" = '{value}' WHERE \"Cliente\" = ")), "{sql:?}");
    app.save_edits();
    app.press_modal(1);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if tt.grid.pending.is_empty() && !tt.loading));
    assert!(!app.note.as_ref().unwrap().err, "{}", app.note.as_ref().unwrap().text);

    // a generated column isn't offered for editing: it says why
    app.open_table("ventas", "facturas", None);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && !tt.grid.rows.is_empty()));
    let iva = match app.current().map(|t| &t.kind) {
        Some(TabKind::Table(tt)) => tt.grid.columns.iter().position(|c| c == "iva").unwrap(),
        _ => panic!(),
    };
    app.grid_mut().unwrap().col = iva;
    app.edit_cell();
    assert!(app.prompt.is_none());
    assert!(app.note.as_ref().unwrap().text.contains("columna calculada"), "{}", app.note.as_ref().unwrap().text);

    // a change the server refuses: nothing is saved and the edit stays marked
    let id = app.current_id().unwrap();
    let neto = match app.current().map(|t| &t.kind) {
        Some(TabKind::Table(tt)) => tt.grid.columns.iter().position(|c| c == "neto").unwrap(),
        _ => panic!(),
    };
    app.set_cell(id, 0, neto, Some("no es un número".into()));
    app.save_edits();
    app.press_modal(1);
    wait(&mut app, |a| a.note.as_ref().is_some_and(|n| n.err));
    println!("rechazado: {}", app.note.as_ref().unwrap().text);
    assert!(matches!(app.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if tt.grid.pending.len() == 1));
    app.undo_edit();

    // a filter with a mistake says so, and F takes it away
    app.open_table("ventas", "pedidos", None);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && tt.meta.is_some()));
    let id = app.current_id().unwrap();
    app.set_filter(id, "estado = 'nada'".into());
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && tt.error.is_some()));
    let f = frame(&mut app, 130, 36);
    println!("{}", f.lines().take(6).collect::<Vec<_>>().join("\n"));
    app.run_cmd(crate::cmds::Cmd::ClearFilter);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading && tt.error.is_none() && !tt.grid.rows.is_empty()));

    // another database of the server, and back
    app.switch_database("tienda".into());
    wait(&mut app, |a| a.sess.as_ref().is_some_and(|s| s.info.database == "tienda") && a.tree.loaded);
    app.disconnect();

    // the read-only user: rrhh can't be opened, tickets can be changed, the rest only read
    let mut lector = p.clone();
    lector.id = "lector".into();
    lector.user = "lector_empresa".into();
    let token = app.new_token();
    app.connect_with(lector, Some("lector".into()), false, token);
    wait(&mut app, |a| a.screen == Screen::Work && a.tree.loaded);
    app.load_all_tables();
    wait(&mut app, |a| a.loading_tables.is_empty());
    let writable: Vec<String> = app.tree.schemas.iter().flat_map(|s| s.tables.iter().flatten().filter(|t| t.writable).map(move |t| format!("{}.{}", s.name, t.name))).collect();
    assert_eq!(writable, vec!["soporte.tickets"]);
    app.open_table("rrhh", "empleados", None);
    wait(&mut app, |a| matches!(a.current().map(|t| &t.kind), Some(TabKind::Table(tt)) if !tt.loading));
    let err = match app.current().map(|t| &t.kind) {
        Some(TabKind::Table(tt)) => tt.error.clone(),
        _ => None,
    };
    println!("rrhh: {err:?}");
    assert!(err.as_deref().is_some_and(|e| e.contains("permiso")), "{err:?}");
}
