//! Drawing. The ribbon bar on top (the brand, the connection, the tabs as pills, the state on the right), the
//! panes with their titles in the border, and the keys that work right now on the last line. What's on top (a
//! modal, the ? page, a list) fades what's behind it.

use std::time::Instant;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Focus, PromptKind, QueryTab, Screen, TabKind, TableTab, Tone, TreeRow, View, about, ms, thousands};
use crate::cmds;
use crate::conn::{BUTTONS, F, Val};
use crate::grid::{Grid, cut, flat};
use crate::sql::{self, Kind};
use crate::theme::{self, accent, accent_bold, dim, glyph, strong, text, th};

const NARROW: u16 = 90;

// ---- small pieces --------------------------------------------------------- //

fn put(buf: &mut Buffer, x: u16, y: u16, w: u16, s: &str, st: Style) -> u16 {
    if w == 0 || y >= buf.area.bottom() || x >= buf.area.right() {
        return x;
    }
    let s = cut(&flat(s), w as usize);
    buf.set_stringn(x, y, &s, w as usize, st).0
}

fn spans(buf: &mut Buffer, x: u16, y: u16, w: u16, parts: &[(String, Style)]) -> u16 {
    let mut cx = x;
    let end = x.saturating_add(w);
    for (s, st) in parts {
        if cx >= end {
            break;
        }
        cx = put(buf, cx, y, end - cx, s, *st);
    }
    cx
}

fn fill(buf: &mut Buffer, r: Rect, st: Style) {
    let r = r.intersection(buf.area);
    for y in r.top()..r.bottom() {
        for x in r.left()..r.right() {
            if let Some(c) = buf.cell_mut(Position::new(x, y)) {
                c.reset(); // nothing of what was below: colors, underlines, the fade
                c.set_style(st);
            }
        }
    }
}

/// A rounded pane with its title in the border: the accent when it has the focus, gray otherwise.
fn pane(buf: &mut Buffer, r: Rect, title: &str, focused: bool) -> Rect {
    let t = th();
    let col = if focused { t.accent } else { t.gray };
    let tst = if focused { accent_bold() } else { text().add_modifier(Modifier::BOLD) };
    let title = cut(title, r.width.saturating_sub(6) as usize);
    let b = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(col))
        .title(Line::from(vec![Span::styled("─ ", theme::fg(col)), Span::styled(title, tst), Span::styled(" ", theme::fg(col))]));
    let inner = b.inner(r);
    b.render(r, buf);
    inner
}

fn fade(buf: &mut Buffer) {
    for c in buf.content.iter_mut() {
        c.modifier.insert(Modifier::DIM);
    }
}

/// A box drawn over everything, with its border in a color.
fn boxed(buf: &mut Buffer, r: Rect, title: &str, col: ratatui::style::Color) -> Rect {
    fill(buf, r, Style::default());
    let b = Block::default()
        .borders(Borders::ALL)
        .border_set(border::ROUNDED)
        .border_style(theme::fg(col))
        .title(Line::from(vec![Span::styled("─ ", theme::fg(col)), Span::styled(cut(title, r.width.saturating_sub(6) as usize), theme::fg(col).add_modifier(Modifier::BOLD)), Span::styled(" ", theme::fg(col))]));
    let inner = b.inner(r);
    b.render(r, buf);
    inner
}

/// An outlined button, three rows tall: the word without fill; in its color when chosen.
fn button(buf: &mut Buffer, x: u16, y: u16, label: &str, tone: Tone, on: bool) -> Rect {
    let t = th();
    let col = match tone {
        Tone::Danger => t.error,
        Tone::Accent => t.accent,
        Tone::Plain => t.text,
    };
    let (bc, tst) = if on { (col, theme::fg(col).add_modifier(Modifier::BOLD)) } else { (t.gray, text()) };
    let w = label.width() as u16 + 4;
    let r = Rect::new(x, y, w, 3).intersection(buf.area);
    let b = Block::default().borders(Borders::ALL).border_type(BorderType::Rounded).border_style(theme::fg(bc));
    b.render(r, buf);
    let st = if on && t.mode == theme::Mode::Mono { tst.add_modifier(Modifier::REVERSED) } else { tst };
    put(buf, x + 2, y + 1, w.saturating_sub(3), label, st);
    r
}

/// Breaks text at spaces into rows of at most w cells. A line's indent stays on each of its rows (laid-out JSON
/// keeps its shape).
fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.split('\n') {
        let body = para.trim_start_matches(' ');
        let indent = " ".repeat((para.len() - body.len()).min(w / 2));
        let room = w.saturating_sub(indent.len()).max(1);
        let mut line = String::new();
        let push = |line: &mut String, out: &mut Vec<String>| out.push(format!("{indent}{}", std::mem::take(line)));
        for word in body.split(' ') {
            if !line.is_empty() && line.width() + 1 + word.width() > room {
                push(&mut line, &mut out);
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            while line.width() > room {
                let cut_at = line.char_indices().nth(room).map(|(b, _)| b).unwrap_or(line.len());
                let rest = line[cut_at..].to_string();
                line.truncate(cut_at);
                push(&mut line, &mut out);
                line = rest;
            }
        }
        push(&mut line, &mut out);
    }
    out
}

fn center(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height.saturating_sub(h)) / 3, w, h)
}

/// The bottom line: key and label, as many as fit; the ones that don't are dropped, never squeezed.
fn hints(buf: &mut Buffer, y: u16, w: u16, pairs: &[(&str, &str)]) {
    let mut x = 1u16;
    for (k, l) in pairs {
        let cost = (k.width() + l.width() + 4) as u16;
        if x + cost > w {
            break;
        }
        x = put(buf, x, y, w - x, k, accent_bold());
        x = put(buf, x + 1, y, w - x, l, dim()) + 3;
    }
}

// ---- the frame ------------------------------------------------------------ //

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.w = area.width;
    app.h = area.height;
    app.hits = Default::default();
    let mut cursor: Option<(u16, u16)> = None;
    {
        let buf = f.buffer_mut();
        if area.width < 20 || area.height < 6 {
            put(buf, 0, 0, area.width, "La ventana es muy chica para tblr", text());
            return;
        }
        match app.screen {
            Screen::Conns => conns(buf, app, &mut cursor),
            Screen::Work => work(buf, app, &mut cursor),
        }
        // what goes on top
        if app.modal.is_some() {
            fade(buf);
            cursor = None;
            modal(buf, app);
        } else if app.prompt.is_some() {
            fade(buf);
            cursor = prompt(buf, app);
        } else if app.picker.is_some() {
            fade(buf);
            cursor = picker(buf, app);
        } else if app.viewer.is_some() {
            fade(buf);
            cursor = None;
            viewer(buf, app);
        } else if app.menu.is_some() {
            cursor = None;
            menu(buf, app);
        } else if app.help.is_some() {
            fade(buf);
            cursor = None;
            help(buf, app);
        }
        if app.modal.is_some() || app.prompt.is_some() || app.picker.is_some() || app.viewer.is_some() || app.menu.is_some() || app.help.is_some() {
            let y = area.height - 1;
            fill(buf, Rect::new(0, y, area.width, 1), Style::default());
            let hs = work_hints(app);
            let pairs: Vec<(&str, &str)> = hs.iter().map(|(k, l)| (k.as_str(), l.as_str())).collect();
            hints(buf, y, area.width, &pairs);
        }
    }
    if let Some((x, y)) = cursor {
        f.set_cursor_position(Position::new(x, y));
    }
}

fn top_bar(buf: &mut Buffer, app: &mut App, left: &[(String, Style)], tabs: bool) {
    let w = app.w;
    fill(buf, Rect::new(0, 0, w, 1), theme::bar());
    let bar = theme::bar();
    let mut x = put(buf, 0, 0, w, &format!(" {}tblr ", glyph().db), theme::badge());
    x = put(buf, x, 0, w.saturating_sub(x), " ", bar);
    for (s, st) in left {
        x = put(buf, x, 0, w.saturating_sub(x), s, *st);
    }
    if tabs {
        for (i, t) in app.tabs.iter().enumerate() {
            let mut label = format!(" {} {} ", i + 1, t.title());
            if let TabKind::Table(tt) = &t.kind {
                if !tt.grid.pending.is_empty() {
                    label = format!(" {} {} ● ", i + 1, t.title());
                }
            }
            if let TabKind::Query(q) = &t.kind {
                if q.running.is_some() {
                    label = format!(" {} {} … ", i + 1, t.title());
                }
            }
            let lw = label.width() as u16;
            if x + lw + 12 > w {
                put(buf, x, 0, w.saturating_sub(x), " …", bar.fg(th().dim));
                break;
            }
            let st = if i == app.active { theme::badge() } else { bar.fg(th().dim) };
            let nx = put(buf, x, 0, lw, &label, st);
            app.hits.tabs.push((Rect::new(x, 0, lw, 1), i));
            x = put(buf, nx, 0, 1, " ", bar);
        }
    }
    // on the right: a note (or the server), and the modes that always show
    let mut state: Vec<(String, Style)> = Vec::new();
    if let Some(n) = app.note.as_ref().filter(|n| Instant::now() < n.until) {
        state.push((format!(" {} ", n.text), if n.err { bar.fg(th().error).add_modifier(Modifier::BOLD) } else { bar.fg(th().text) }));
    } else if let Some(p) = &app.pending {
        state.push((format!(" {} · {} ", p.profile.name, p.stage), bar.fg(th().accent)));
    } else if let Some(s) = &app.sess {
        state.push((format!(" {} · {} ", s.info.version, s.info.user), bar.fg(th().dim)));
    }
    if let Some(s) = &app.sess {
        if app.tx_open {
            state.push((" ● transacción abierta ".to_string(), bar.fg(th().warn).add_modifier(Modifier::BOLD)));
        }
        if app.read_only() {
            state.push((" solo lectura ".to_string(), bar.fg(th().warn).add_modifier(Modifier::BOLD)));
        } else if !s.info.can_write {
            state.push((" tu usuario solo lee ".to_string(), bar.fg(th().warn)));
        }
    }
    // with little room the note gives way, never the modes
    let modes: u16 = state.iter().skip(1).map(|(s, _)| s.width() as u16).sum();
    if let Some(first) = state.first_mut() {
        let room = w.saturating_sub(x + modes + 1) as usize;
        if first.0.width() > room {
            first.0 = cut(&first.0, room);
        }
    }
    let sw: u16 = state.iter().map(|(s, _)| s.width() as u16).sum();
    let room = w.saturating_sub(x);
    let sx = if sw <= room { w - sw } else { x };
    spans(buf, sx, 0, w.saturating_sub(sx), &state);
}

// ---- the connections -------------------------------------------------------- //

fn conns(buf: &mut Buffer, app: &mut App, cursor: &mut Option<(u16, u16)>) {
    let (w, h) = (app.w, app.h);
    top_bar(buf, app, &[(" Conexiones ".into(), theme::bar().fg(th().dim))], false);
    let body = Rect::new(0, 1, w, h - 2);
    let narrow = w < NARROW;
    let list_w = if narrow { w } else { (w * 2 / 5).clamp(30, 56) };
    let show_list = !(narrow && app.form.is_some());
    if show_list {
        conn_list(buf, app, Rect::new(0, 1, list_w, body.height));
    }
    let right = if narrow { body } else { Rect::new(list_w, 1, w - list_w, body.height) };
    if app.form.is_some() {
        form(buf, app, right, cursor);
    } else if !narrow {
        conn_detail(buf, app, right);
    }
    let hs: Vec<(&str, &str)> = if app.form.is_some() {
        vec![("tab ↑↓", "campo"), ("← →", "cambiar"), ("ctrl e", "conectar"), ("?", "teclas"), ("esc", "volver")]
    } else if app.profiles.is_empty() {
        vec![("n", "nueva"), ("?", "teclas"), ("⌘V", "pegar una dirección"), ("q", "salir")]
    } else {
        vec![("⏎", "conectar"), ("n", "nueva"), ("e", "editar"), ("?", "teclas"), ("t", "probar"), ("d", "borrar"), ("D", "duplicar"), ("p", "opciones"), ("q", "salir")]
    };
    hints(buf, h - 1, w, &hs);
}

fn conn_list(buf: &mut Buffer, app: &mut App, r: Rect) {
    let inner = pane(buf, r, "Conexiones", app.form.is_none());
    app.hits.conn_list = inner;
    if let Some(e) = &app.profiles_err {
        for (i, l) in wrap(e, inner.width as usize - 2).iter().enumerate().take(inner.height as usize) {
            put(buf, inner.x + 1, inner.y + i as u16, inner.width - 1, l, theme::error());
        }
        return;
    }
    if app.profiles.is_empty() {
        let lines = [
            ("Aún no hay conexiones.", text()),
            ("", text()),
            ("n crea una, o pega una dirección", dim()),
            ("postgres://… o mysql://… con ⌘V.", dim()),
            ("", text()),
            ("Para ver tblr sin una base:", dim()),
            ("tblr demo", accent()),
        ];
        for (i, (l, st)) in lines.iter().enumerate() {
            put(buf, inner.x + 2, inner.y + 1 + i as u16, inner.width.saturating_sub(3), l, *st);
        }
        return;
    }
    let per = 3usize;
    let rows = (inner.height as usize / per).max(1);
    let top = app.conn_sel.saturating_sub(rows - 1);
    app.hits.conn_top = top;
    for (n, i) in (top..app.profiles.len()).enumerate().take(rows) {
        let p = &app.profiles[i];
        let y = inner.y + (n * per) as u16;
        let sel = i == app.conn_sel;
        if sel {
            fill(buf, Rect::new(inner.x, y, inner.width, 2), theme::selected());
            put(buf, inner.x, y, 1, "▌", accent().patch(theme::selected()).fg(th().accent));
            put(buf, inner.x, y + 1, 1, "▌", accent().patch(theme::selected()).fg(th().accent));
        }
        let base = if sel { theme::selected() } else { Style::default() };
        let dot = match p.color.color(th().mode == theme::Mode::Dark) {
            Some(c) => ("● ".to_string(), base.fg(c)),
            None => ("  ".to_string(), base),
        };
        let mut parts = vec![dot, (p.name.clone(), base.fg(th().strong).add_modifier(Modifier::BOLD)), (format!("  {}", p.engine.label()), base.fg(th().dim))];
        if p.read_only {
            parts.push(("  solo lectura".into(), base.fg(th().warn)));
        }
        spans(buf, inner.x + 2, y, inner.width.saturating_sub(3), &parts);
        let second = match &app.pending {
            Some(pc) if pc.profile.id == p.id => (pc.stage.clone(), base.fg(th().accent)),
            _ => match &app.conn_msg {
                Some((m, err)) if sel => (m.clone(), if *err { base.fg(th().error) } else { base.fg(th().ok) }),
                _ => (p.summary(), base.fg(th().dim)),
            },
        };
        put(buf, inner.x + 4, y + 1, inner.width.saturating_sub(5), &second.0, second.1);
    }
}

fn conn_detail(buf: &mut Buffer, app: &mut App, r: Rect) {
    let Some(p) = app.profiles.get(app.conn_sel).cloned() else {
        let inner = pane(buf, r, "Empezar", false);
        let lines = wrap("Una conexión guarda dónde está la base (y el servidor SSH si hace falta). Las contraseñas van al Llavero de macOS; el resto queda en ~/.tblr/conexiones.toml, que también se puede editar a mano.", inner.width.saturating_sub(4) as usize);
        for (i, l) in lines.iter().enumerate() {
            put(buf, inner.x + 2, inner.y + 1 + i as u16, inner.width.saturating_sub(4), l, dim());
        }
        let b = button(buf, inner.x + 2, inner.y + 2 + lines.len() as u16, "+ Nueva conexión", Tone::Accent, true);
        app.hits.conn_buttons.push((b, b'n'));
        return;
    };
    let inner = pane(buf, r, &p.name, false);
    let x = inner.x + 2;
    let mut y = inner.y + 1;
    let row = |buf: &mut Buffer, y: u16, k: &str, v: String| {
        put(buf, x, y, 14, k, dim());
        put(buf, x + 14, y, inner.width.saturating_sub(16), &v, text());
    };
    row(buf, y, "Motor", p.engine.label().into());
    y += 1;
    row(buf, y, "Servidor", format!("{}:{}", p.host, p.port));
    y += 1;
    row(buf, y, "Usuario", p.user.clone());
    y += 1;
    row(buf, y, "Base", if p.database.is_empty() { "la de siempre del usuario".into() } else { p.database.clone() });
    y += 1;
    if let Some(s) = &p.ssh {
        let mut v = s.host.clone();
        if !s.user.is_empty() {
            v = format!("{}@{v}", s.user);
        }
        row(buf, y, "Por SSH", v);
        y += 1;
    }
    row(buf, y, "TLS", p.tls.label().into());
    y += 1;
    if p.read_only {
        put(buf, x, y, inner.width.saturating_sub(4), "Solo lectura: la base rechaza cualquier cambio", theme::warn());
        y += 1;
    }
    y += 1;
    let mut bx = x;
    for (label, key, tone) in [("Conectar", b'c', Tone::Accent), ("Editar", b'e', Tone::Plain), ("Probar", b't', Tone::Plain)] {
        let b = button(buf, bx, y, label, tone, tone == Tone::Accent);
        app.hits.conn_buttons.push((b, key));
        bx += b.width + 1;
    }
}

fn form(buf: &mut Buffer, app: &mut App, r: Rect, cursor: &mut Option<(u16, u16)>) {
    let Some(f) = app.form.as_mut() else { return };
    let title = if f.editing.is_some() { "Editar la conexión" } else { "Nueva conexión" };
    let inner = pane(buf, r, title, true);
    let vis = f.visible();
    let label_w = 16u16;
    let val_x = inner.x + 2 + label_w;
    let val_w = inner.width.saturating_sub(label_w + 4);
    // fields, then a blank row, then the 3-row buttons, then help and the result
    let need = vis.len() + 1 + 3 + 3;
    let room = inner.height as usize;
    let focus_row = f.focus.min(vis.len());
    if need > room {
        if focus_row < f.top {
            f.top = focus_row;
        }
        let shown = room.saturating_sub(7).max(1);
        if focus_row >= f.top + shown {
            f.top = focus_row + 1 - shown;
        }
    } else {
        f.top = 0;
    }
    let mut y = inner.y;
    for (n, &i) in vis.iter().enumerate().skip(f.top) {
        if y >= inner.bottom().saturating_sub(6) {
            break;
        }
        let field = &f.fields[i];
        let focused = n == f.focus;
        let lst = if focused { accent_bold() } else { dim() };
        let lab = format!("{:>w$}", field.label, w = label_w as usize - 1);
        put(buf, inner.x + 1, y, label_w, &lab, lst);
        if focused {
            put(buf, inner.x, y, 1, "▌", accent());
        }
        match &field.val {
            Val::Text(inp) => {
                let (s, cx) = inp.view(val_w as usize);
                if s.is_empty() {
                    let ph = match field.key {
                        F::Password if f.had_password => "guardada en el Llavero · escribe para cambiarla",
                        F::SshPassword if f.had_ssh_password => "guardada en el Llavero · escribe para cambiarla",
                        F::Port => "el de siempre",
                        _ => "",
                    };
                    put(buf, val_x, y, val_w, ph, dim().add_modifier(Modifier::ITALIC));
                } else {
                    put(buf, val_x, y, val_w, &s, if focused { strong() } else { text() });
                }
                if focused {
                    *cursor = Some((val_x + cx as u16, y));
                }
                app.hits.fields.push((Rect::new(inner.x, y, inner.width, 1), n));
            }
            Val::Choice(c, opts) => {
                let st = if focused { strong() } else { text() };
                let x = put(buf, val_x, y, val_w, if focused { "‹ " } else { "  " }, accent());
                let x = put(buf, x, y, val_w, opts[*c], st);
                if focused {
                    put(buf, x, y, 2, " ›", accent());
                }
                app.hits.fields.push((Rect::new(inner.x, y, inner.width, 1), n));
            }
            Val::Toggle(on) => {
                let (sw, st) = if *on { ("━━● sí", accent_bold()) } else { ("○━━ no", dim()) };
                put(buf, val_x, y, val_w, sw, st);
                app.hits.fields.push((Rect::new(inner.x, y, inner.width, 1), n));
            }
        }
        y += 1;
    }
    y += 1;
    let on_buttons = f.focus >= vis.len();
    let mut bx = val_x;
    for (i, b) in BUTTONS.iter().enumerate() {
        let tone = if i == 2 { Tone::Accent } else { Tone::Plain };
        let on = on_buttons && f.button == i || (!on_buttons && i == 2);
        let rect = button(buf, bx, y, b, tone, on);
        app.hits.form_buttons.push((rect, i));
        bx += rect.width + 1;
    }
    y += 3;
    let help = match f.focused_field() {
        Some(i) => f.fields[i].help.to_string(),
        None => "← → elige el botón, ⏎ lo pulsa. Probar no guarda nada".into(),
    };
    for l in wrap(&help, inner.width.saturating_sub(4) as usize).iter().take(2) {
        if y < inner.bottom() {
            put(buf, inner.x + 2, y, inner.width.saturating_sub(4), l, dim());
            y += 1;
        }
    }
    let pending = app.pending.as_ref().map(|p| p.stage.clone());
    let Some(f) = app.form.as_ref() else { return };
    let msg = match (&pending, &f.result) {
        (Some(s), _) => Some((s.clone(), accent())),
        (None, Some((m, err))) => Some((m.clone(), if *err { theme::error() } else { theme::ok() })),
        _ => None,
    };
    if let Some((m, st)) = msg {
        for l in wrap(&m, inner.width.saturating_sub(4) as usize) {
            if y < inner.bottom() {
                put(buf, inner.x + 2, y, inner.width.saturating_sub(4), &l, st);
                y += 1;
            }
        }
    }
}

// ---- connected ---------------------------------------------------------------- //

fn work(buf: &mut Buffer, app: &mut App, cursor: &mut Option<(u16, u16)>) {
    let (w, h) = (app.w, app.h);
    let (name, color) = app.sess.as_ref().map(|s| (s.profile.name.clone(), s.profile.color)).unwrap_or_default();
    let conn_st = match color.color(th().mode == theme::Mode::Dark) {
        Some(c) => theme::bar().fg(c).add_modifier(Modifier::BOLD),
        None => theme::bar().fg(th().text).add_modifier(Modifier::BOLD),
    };
    top_bar(buf, app, &[(format!(" {name} "), conn_st), ("│ ".into(), theme::bar().fg(th().gray))], true);
    let body_h = h - 2;
    let narrow = w < NARROW;
    let tree_w = app.tree_w.min(w / 2).max(18);
    if narrow {
        if app.focus == Focus::Tree || app.tabs.is_empty() {
            tree(buf, app, Rect::new(0, 1, w, body_h), cursor);
        } else {
            content(buf, app, Rect::new(0, 1, w, body_h), cursor);
        }
    } else {
        tree(buf, app, Rect::new(0, 1, tree_w, body_h), cursor);
        app.hits.tree_edge = tree_w - 1;
        content(buf, app, Rect::new(tree_w, 1, w - tree_w, body_h), cursor);
    }
    let hs = work_hints(app);
    let pairs: Vec<(&str, &str)> = hs.iter().map(|(k, l)| (k.as_str(), l.as_str())).collect();
    hints(buf, h - 1, w, &pairs);
}

fn tree(buf: &mut Buffer, app: &mut App, r: Rect, cursor: &mut Option<(u16, u16)>) {
    let title = match app.sess.as_ref() {
        Some(s) if s.engine() == crate::config::Engine::Postgres => format!("{} · esquemas", s.info.database),
        Some(s) if s.engine() == crate::config::Engine::Demo => "tienda".into(),
        _ => "Bases".into(),
    };
    let focused = app.focus == Focus::Tree;
    let inner = pane(buf, r, &title, focused);
    if inner.height < 2 {
        return;
    }
    // the search, always in sight
    let sx = inner.x + 1;
    if app.tree.filtering {
        put(buf, sx, inner.y, 2, glyph().search, accent());
        let (s, cx) = app.tree.filter.view(inner.width.saturating_sub(4) as usize);
        put(buf, sx + 2, inner.y, inner.width.saturating_sub(3), &s, strong());
        *cursor = Some((sx + 2 + cx as u16, inner.y));
    } else if !app.tree.filter.is_empty() {
        let x = put(buf, sx, inner.y, 2, glyph().search, accent());
        let x = put(buf, x, inner.y, inner.width.saturating_sub(12), &app.tree.filter.value(), text());
        put(buf, x, inner.y, 9, "  esc borra", dim());
    } else {
        put(buf, sx, inner.y, inner.width.saturating_sub(2), &format!("{}buscar  /", glyph().search), dim());
    }
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    app.hits.tree = list;
    if !app.tree.loaded {
        put(buf, list.x + 2, list.y + 1, list.width.saturating_sub(3), "Trayendo los esquemas…", dim());
        return;
    }
    let rows = app.tree.rows();
    if rows.is_empty() {
        let msg = if app.tree.filter.is_empty() {
            "No hay esquemas que puedas ver"
        } else if !app.loading_tables.is_empty() {
            "Buscando en todos los esquemas…"
        } else {
            "Nada coincide"
        };
        put(buf, list.x + 2, list.y + 1, list.width.saturating_sub(3), msg, dim());
        return;
    }
    let n = list.height as usize;
    app.tree.sel = app.tree.sel.min(rows.len() - 1);
    if app.tree.sel < app.tree.top {
        app.tree.top = app.tree.sel;
    }
    if app.tree.sel >= app.tree.top + n {
        app.tree.top = app.tree.sel + 1 - n;
    }
    app.tree.top = app.tree.top.min(rows.len().saturating_sub(n));
    let q = app.tree.filter.value();
    let open: Vec<(String, String)> = app.tabs.iter().filter_map(|t| if let TabKind::Table(tt) = &t.kind { Some((tt.schema.clone(), tt.name.clone())) } else { None }).collect();
    for (k, row) in rows.iter().enumerate().skip(app.tree.top).take(n) {
        let y = list.y + (k - app.tree.top) as u16;
        let sel = k == app.tree.sel;
        let base = if sel { theme::selected() } else { Style::default() };
        if sel {
            fill(buf, Rect::new(list.x, y, list.width, 1), base);
            if focused {
                put(buf, list.x, y, 1, "▌", base.fg(th().accent));
            }
        }
        let x = list.x + 1;
        let w = list.width.saturating_sub(2);
        match *row {
            TreeRow::Schema(i) => {
                let s = &app.tree.schemas[i];
                let arrow = if s.expanded || !q.is_empty() { "▾ " } else { "▸ " };
                let count = s.tables.as_ref().map(|t| format!(" {}", t.len())).unwrap_or_default();
                spans(buf, x, y, w, &[(arrow.into(), base.fg(th().dim)), (glyph().schema.into(), base.fg(th().dim)), (s.name.clone(), base.fg(th().strong).add_modifier(Modifier::BOLD)), (count, base.fg(th().dim))]);
            }
            TreeRow::Table(i, j) => {
                let schema = &app.tree.schemas[i].name;
                let Some(t) = app.tree.table(i, j) else { continue };
                let icon = if t.view { glyph().view } else { glyph().table };
                let is_open = open.iter().any(|(s, n)| s == schema && n == &t.name);
                let nst = if sel { base.fg(th().strong).add_modifier(Modifier::BOLD) } else if is_open { base.fg(th().accent) } else { base.fg(th().text) };
                let mut parts = vec![("  ".to_string(), base), (icon.to_string(), base.fg(th().dim))];
                parts.extend(highlight(&t.name, &q, nst, nst.fg(th().accent).add_modifier(Modifier::UNDERLINED)));
                let end = spans(buf, x, y, w, &parts);
                let mut right = String::new();
                if !t.writable && !t.view && !app.read_only() {
                    right = glyph().lock.trim_end().to_string();
                }
                if !right.is_empty() && end + 2 < x + w {
                    put(buf, x + w - right.width() as u16, y, right.width() as u16, &right, base.fg(th().dim));
                }
            }
            TreeRow::Note(i) => {
                let s = &app.tree.schemas[i];
                let msg = if s.tables.is_none() || app.loading_tables.contains(&s.name) { "cargando…" } else { "sin tablas" };
                put(buf, x + 4, y, w.saturating_sub(4), msg, base.fg(th().dim));
            }
        }
    }
}

/// Text with what matches the query underlined in the accent.
fn highlight(s: &str, q: &str, normal: Style, hit: Style) -> Vec<(String, Style)> {
    let words: Vec<String> = crate::app::fold(q).split_whitespace().map(String::from).collect();
    if words.is_empty() {
        return vec![(s.to_string(), normal)];
    }
    let folded: Vec<char> = crate::app::fold(s).chars().collect();
    let chars: Vec<char> = s.chars().collect();
    let mut mark = vec![false; chars.len()];
    for w in &words {
        let wc: Vec<char> = w.chars().collect();
        if wc.is_empty() || wc.len() > folded.len() {
            continue;
        }
        for i in 0..=folded.len() - wc.len() {
            if folded[i..i + wc.len()] == wc[..] {
                mark[i..i + wc.len()].iter_mut().for_each(|m| *m = true);
                break;
            }
        }
    }
    let mut out: Vec<(String, Style)> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        let st = if mark.get(i).copied().unwrap_or(false) { hit } else { normal };
        match out.last_mut() {
            Some((s, last)) if *last == st => s.push(*c),
            _ => out.push((c.to_string(), st)),
        }
    }
    out
}

fn content(buf: &mut Buffer, app: &mut App, r: Rect, cursor: &mut Option<(u16, u16)>) {
    if app.tabs.is_empty() {
        let inner = pane(buf, r, "Empezar", app.focus != Focus::Tree);
        let lines: Vec<(String, Style)> = vec![
            ("Elige una tabla a la izquierda (⏎) para ver sus filas y su estructura,".into(), text()),
            ("o n para escribir SQL.".into(), text()),
            (String::new(), text()),
            ("h trae el historial de lo que ejecutaste aquí.".into(), dim()),
            ("? muestra todas las teclas, : busca cualquier acción por su nombre.".into(), dim()),
        ];
        for (i, (l, st)) in lines.iter().enumerate() {
            for (j, wl) in wrap(l, inner.width.saturating_sub(4) as usize).iter().enumerate() {
                put(buf, inner.x + 2, inner.y + 1 + (i + j) as u16, inner.width.saturating_sub(4), wl, *st);
            }
        }
        return;
    }
    let active = app.active.min(app.tabs.len() - 1);
    let focus = app.focus;
    let ro = app.read_only();
    let engine = app.engine();
    let mut hits = std::mem::take(&mut app.hits);
    match &mut app.tabs[active].kind {
        TabKind::Table(t) => table_tab(buf, t, r, focus == Focus::Content, ro, &mut hits),
        TabKind::Query(q) => *cursor = query_tab(buf, q, r, focus, engine, &mut hits),
    }
    app.hits = hits;
}

fn table_tab(buf: &mut Buffer, t: &mut TableTab, r: Rect, focused: bool, ro: bool, hits: &mut crate::app::Hits) {
    let title = if t.schema.is_empty() || t.schema == "main" { t.name.clone() } else { format!("{}.{}", t.schema, t.name) };
    let inner = pane(buf, r, &title, focused);
    if inner.height < 3 {
        return;
    }
    // the views as pills, and what the rows are on the right
    let mut x = inner.x + 1;
    for v in View::ALL {
        let label = format!(" {} ", v.label());
        let st = if v == t.view() { if focused { theme::badge() } else { theme::selected().add_modifier(Modifier::BOLD) } } else { dim() };
        let lw = label.width() as u16;
        put(buf, x, inner.y, lw, &label, st);
        hits.views.push((Rect::new(x, inner.y, lw, 1), v));
        x += lw + 1;
    }
    let mut info: Vec<(String, Style)> = Vec::new();
    if !t.grid.pending.is_empty() {
        let n = t.grid.pending.len();
        info.push((format!("{} sin guardar · w guarda  ", if n == 1 { "1 cambio".into() } else { format!("{n} cambios") }), theme::warn().add_modifier(Modifier::BOLD)));
    }
    if !t.filter.is_empty() {
        info.push((format!("WHERE {}  ", t.filter), accent()));
    }
    if let Some((c, desc)) = &t.order {
        info.push((format!("{c} {}  ", if *desc { "↓" } else { "↑" }), accent()));
    }
    let loaded = t.grid.rows.len();
    let total = match (t.count, t.estimate) {
        (Some(n), _) => thousands(n),
        (None, Some(e)) if t.filter.is_empty() => format!("~{}", about(e)),
        _ => "…".into(),
    };
    if t.view() == View::Data && t.error.is_none() {
        info.push((if t.more || t.count.is_some_and(|c| c as usize > loaded) { format!("{} de {total} filas", thousands(loaded as i64)) } else { format!("{total} filas") }, dim()));
    }
    if (!t.writable || ro) && !t.is_view {
        info.push(("  solo lectura".into(), theme::warn()));
    } else if t.is_view {
        info.push(("  vista".into(), dim()));
    }
    let iw: u16 = info.iter().map(|(s, _)| s.width() as u16).sum();
    if x + iw + 1 < inner.right() {
        spans(buf, inner.right() - iw - 1, inner.y, iw, &info);
    }
    let area = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    if let Some(e) = &t.error {
        for (i, l) in wrap(e, area.width.saturating_sub(4) as usize).iter().enumerate().take(area.height as usize) {
            put(buf, area.x + 2, area.y + 1 + i as u16, area.width.saturating_sub(4), l, theme::error());
        }
        return;
    }
    match t.view() {
        View::Data => {
            hits.grid = area;
            if t.grid.columns.is_empty() {
                put(buf, area.x + 2, area.y + 1, area.width.saturating_sub(3), if t.loading { "Cargando…" } else { "Sin columnas" }, dim());
                return;
            }
            let sort = t.order.as_ref().and_then(|(c, d)| t.grid.columns.iter().position(|x| x == c).map(|i| (i, *d)));
            let pk: Vec<usize> = t.meta.as_ref().map(|m| m.primary_key()).unwrap_or_default().iter().filter_map(|k| t.grid.columns.iter().position(|c| c == k)).collect();
            grid(buf, &mut t.grid, area, focused, sort, &pk);
            if t.grid.rows.is_empty() && !t.loading {
                let msg = if t.filter.is_empty() { "La tabla está vacía".to_string() } else { "Ninguna fila cumple el filtro · F lo quita".to_string() };
                put(buf, area.x + 2, area.y + 2, area.width.saturating_sub(3), &msg, dim());
            }
        }
        View::Structure => {
            let lines = structure_lines(t);
            scroll_lines(buf, area, &lines, &mut t.scroll);
        }
        View::Indexes => {
            let lines = index_lines(t);
            scroll_lines(buf, area, &lines, &mut t.scroll);
        }
        View::Ddl => {
            let ddl = t.meta.as_ref().map(|m| m.ddl.clone()).unwrap_or_default();
            let lines = code_lines(&ddl, crate::config::Engine::Postgres);
            scroll_lines(buf, area, &lines, &mut t.scroll);
        }
    }
}

type Styled = Vec<(String, Style)>;

fn scroll_lines(buf: &mut Buffer, area: Rect, lines: &[Styled], top: &mut usize) {
    let n = area.height as usize;
    *top = (*top).min(lines.len().saturating_sub(n));
    for (i, l) in lines.iter().skip(*top).take(n).enumerate() {
        spans(buf, area.x + 2, area.y + i as u16, area.width.saturating_sub(3), l);
    }
}

fn structure_lines(t: &TableTab) -> Vec<Styled> {
    let Some(m) = &t.meta else { return vec![vec![("Cargando…".into(), dim())]] };
    let nw = m.columns.iter().map(|c| c.name.width()).max().unwrap_or(6).clamp(6, 32);
    let tw = m.columns.iter().map(|c| c.data_type.width()).max().unwrap_or(4).clamp(4, 28);
    let mut out = vec![vec![(format!("  {:nw$}  {:tw$}  {:5}  {}", "columna", "tipo", "nulo", "por defecto · notas"), dim().add_modifier(Modifier::BOLD))]];
    for c in &m.columns {
        let key = if c.pk {
            (glyph().key.to_string(), theme::warn())
        } else if c.fk.is_some() {
            (glyph().fk.to_string(), accent())
        } else {
            ("  ".into(), text())
        };
        let mut notes = Vec::new();
        if c.generated {
            notes.push("calculada".into());
        }
        if let Some(d) = &c.default {
            notes.push(d.clone());
        }
        if let Some(fk) = &c.fk {
            notes.push(format!("→ {fk}"));
        }
        if let Some(cm) = &c.comment {
            notes.push(cm.clone());
        }
        out.push(vec![
            key,
            (format!("{:nw$}  ", cut(&c.name, nw)), strong()),
            (format!("{:tw$}  ", cut(&c.data_type, tw)), theme::fg(th().keyword)),
            (format!("{:5}  ", if c.nullable { "sí" } else { "no" }), if c.nullable { dim() } else { text() }),
            (notes.join(" · "), dim()),
        ]);
    }
    out
}

fn index_lines(t: &TableTab) -> Vec<Styled> {
    let Some(m) = &t.meta else { return vec![vec![("Cargando…".into(), dim())]] };
    let mut out = vec![vec![("Índices".into(), accent_bold())]];
    if m.indexes.is_empty() {
        out.push(vec![("  sin índices".into(), dim())]);
    }
    for i in &m.indexes {
        let kind = if i.primary { "llave primaria" } else if i.unique { "único" } else { "" };
        out.push(vec![(format!("  {}  ", i.name), strong()), (i.columns.clone(), text()), (format!("  {kind}"), theme::warn())]);
    }
    out.push(Vec::new());
    out.push(vec![("Llaves foráneas".into(), accent_bold())]);
    if m.fks.is_empty() {
        out.push(vec![("  ninguna".into(), dim())]);
    }
    for f in &m.fks {
        let del = if f.on_delete.is_empty() || f.on_delete == "no action" { String::new() } else { format!("  al borrar: {}", f.on_delete) };
        out.push(vec![(format!("  {}  ", f.name), strong()), (format!("({}) → {}", f.columns, f.target), text()), (del, dim())]);
    }
    out
}

/// SQL in the editor's colors, line by line.
fn code_lines(s: &str, e: crate::config::Engine) -> Vec<Styled> {
    let toks = sql::tokens(s, e);
    let mut lines: Vec<Styled> = vec![Vec::new()];
    for t in toks {
        let st = tok_style(t.kind);
        for (i, piece) in s[t.start..t.end].split('\n').enumerate() {
            if i > 0 {
                lines.push(Vec::new());
            }
            if !piece.is_empty() {
                lines.last_mut().unwrap().push((piece.replace('\t', "  "), st));
            }
        }
    }
    lines
}

fn tok_style(k: Kind) -> Style {
    let t = th();
    match k {
        Kind::Keyword => theme::fg(t.keyword).add_modifier(Modifier::BOLD),
        Kind::Str => theme::fg(t.string),
        Kind::Number => theme::fg(t.number),
        Kind::Comment => theme::fg(t.comment).add_modifier(Modifier::ITALIC),
        Kind::Quoted | Kind::Ident => theme::fg(t.text),
        Kind::Punct | Kind::Space => theme::fg(t.dim),
    }
}

fn grid(buf: &mut Buffer, g: &mut Grid, area: Rect, focused: bool, sort: Option<(usize, bool)>, pk: &[usize]) {
    let h = area.height.saturating_sub(1) as usize;
    g.follow(h, area.width as usize);
    let cols = g.visible(area.width as usize);
    let gut = g.gutter() as u16;
    // the header
    for (c, x, w) in &cols {
        let mut name = g.columns[*c].clone();
        if let Some((sc, desc)) = sort {
            if sc == *c {
                name = format!("{name} {}", if desc { "↓" } else { "↑" });
            }
        }
        let mut st = strong();
        if pk.contains(c) {
            st = st.fg(th().warn);
        }
        if *c == g.col && focused {
            st = st.fg(th().accent);
        }
        let s = cut(&name, *w);
        let s = if g.numeric[*c] { format!("{s:>w$}", w = *w) } else { s };
        put(buf, area.x + *x as u16, area.y, *w as u16, &s, st.add_modifier(Modifier::UNDERLINED));
    }
    for (i, r) in (g.top..g.rows.len()).enumerate().take(h) {
        let y = area.y + 1 + i as u16;
        let sel_row = r == g.row;
        let base = if sel_row { theme::selected() } else { Style::default() };
        if sel_row {
            fill(buf, Rect::new(area.x, y, area.width, 1), base);
        }
        let num = format!("{:>w$}", r + 1, w = gut as usize - 1);
        put(buf, area.x, y, gut, &num, base.fg(if sel_row && focused { th().accent } else { th().gray }));
        for (c, x, w) in &cols {
            let v = g.value(r, *c);
            let edited = g.pending.contains_key(&(r, *c));
            let (s, mut st) = match v {
                None => ("NULL".to_string(), base.fg(th().dim).add_modifier(Modifier::ITALIC)),
                Some(s) => (flat(s), base.fg(th().text)),
            };
            if edited {
                st = st.fg(th().warn).add_modifier(Modifier::BOLD);
            }
            if sel_row && *c == g.col {
                st = if focused {
                    if th().mode == theme::Mode::Mono { st.add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { st.bg(th().accent).fg(th().on_accent) }
                } else {
                    st.add_modifier(Modifier::BOLD)
                };
            }
            let cell = cut(&s, *w);
            let cell = if g.numeric[*c] && v.is_some() { format!("{cell:>w$}", w = *w) } else { format!("{cell:w$}", w = *w) };
            put(buf, area.x + *x as u16, y, *w as u16, &cell, st);
        }
    }
}

fn query_tab(buf: &mut Buffer, q: &mut QueryTab, r: Rect, focus: Focus, e: crate::config::Engine, hits: &mut crate::app::Hits) -> Option<(u16, u16)> {
    let has_result = q.result.is_some() || q.error.is_some() || q.running.is_some();
    let ed_h = if has_result { (r.height * 45 / 100).max(6).min(r.height.saturating_sub(5)) } else { r.height };
    let ed_r = Rect::new(r.x, r.y, r.width, ed_h);
    let res_r = Rect::new(r.x, r.y + ed_h, r.width, r.height - ed_h);
    let mut cursor = None;
    // the editor
    let inner = pane(buf, ed_r, &format!("Consulta {}", q.n), focus == Focus::Editor);
    hits.editor = inner;
    let gut: u16 = 5;
    let tw = inner.width.saturating_sub(gut + 1) as usize;
    q.editor.follow(inner.height as usize, tw);
    let text_all = q.editor.text();
    let toks = sql::tokens(&text_all, e);
    let stmt = if focus == Focus::Editor { sql::statement_at(&text_all, e, q.editor.offset()) } else { None };
    let mut line_start = vec![0usize];
    for l in &q.editor.lines {
        line_start.push(line_start.last().unwrap() + l.len() + 1);
    }
    let flash = q.flash;
    for (i, row) in (q.editor.top..q.editor.lines.len()).enumerate().take(inner.height as usize) {
        let y = inner.y + i as u16;
        let ls = line_start[row];
        let le = ls + q.editor.lines[row].len();
        let in_stmt = stmt.is_some_and(|s| ls <= s.upto && le >= s.start);
        let num = format!("{:>3} ", row + 1);
        put(buf, inner.x, y, gut - 1, &num, if row == q.editor.row && focus == Focus::Editor { accent() } else { theme::fg(th().gray) });
        if in_stmt {
            put(buf, inner.x + gut - 1, y, 1, "▎", accent());
        }
        // the line's tokens, cut to the horizontal view
        let mut parts: Vec<(String, Style)> = Vec::new();
        for t in toks.iter().filter(|t| t.end > ls && t.start < le) {
            let (a, b) = (t.start.max(ls), t.end.min(le));
            let mut st = tok_style(t.kind);
            if let Some((fs, fe, _)) = flash {
                if a < fe && b > fs {
                    st = st.bg(th().rib);
                }
            }
            parts.push((text_all[a..b].to_string(), st));
        }
        let mut skip = q.editor.left;
        let mut shown: Vec<(String, Style)> = Vec::new();
        for (s, st) in parts {
            let mut out = String::new();
            for c in s.chars() {
                let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                if skip >= cw && skip > 0 {
                    skip -= cw;
                    continue;
                }
                out.push(c);
            }
            if !out.is_empty() {
                shown.push((out, st));
            }
        }
        spans(buf, inner.x + gut, y, tw as u16, &shown);
        if let Some((er, ec)) = q.error_at {
            if er == row {
                let col_cells: usize = q.editor.lines[row].chars().take(ec).map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)).sum();
                if col_cells >= q.editor.left && col_cells - q.editor.left < tw {
                    let x = inner.x + gut + (col_cells - q.editor.left) as u16;
                    if let Some(c) = buf.cell_mut(Position::new(x, y)) {
                        c.set_style(Style::default().fg(th().error).add_modifier(Modifier::UNDERLINED | Modifier::BOLD));
                        if c.symbol() == " " {
                            c.set_symbol("‸");
                        }
                    }
                }
            }
        }
    }
    if q.editor.is_blank() {
        put(buf, inner.x + gut, inner.y, tw as u16, "Escribe SQL · ctrl e ejecuta la sentencia bajo el cursor · tab sugiere", dim().add_modifier(Modifier::ITALIC));
    }
    if focus == Focus::Editor {
        let cy = q.editor.row.saturating_sub(q.editor.top);
        let cx = q.editor.cursor_cells().saturating_sub(q.editor.left);
        if cy < inner.height as usize {
            cursor = Some((inner.x + gut + cx as u16, inner.y + cy as u16));
        }
    }
    // the suggestions under the cursor
    if let (Some(p), Some((cx, cy))) = (&q.popup, cursor) {
        let rows = p.items.len().min(8);
        let top = p.sel.saturating_sub(rows - 1);
        let w = p.items.iter().map(|s| s.text.width() + s.kind.width() + 4).max().unwrap_or(10).min(48) as u16;
        let below = cy + 1 + rows as u16 + 2 <= buf.area.bottom();
        let y = if below { cy + 1 } else { cy.saturating_sub(rows as u16 + 2) };
        let x = cx.saturating_sub(1).min(buf.area.right().saturating_sub(w + 2));
        let pr = Rect::new(x, y, w + 2, rows as u16 + 2);
        hits.popup = pr;
        let pin = boxed(buf, pr, "tab completa", th().accent);
        for (i, s) in p.items.iter().enumerate().skip(top).take(rows) {
            let yy = pin.y + (i - top) as u16;
            let st = if i == p.sel { theme::selected().add_modifier(Modifier::BOLD) } else { text() };
            fill(buf, Rect::new(pin.x, yy, pin.width, 1), st);
            put(buf, pin.x + 1, yy, pin.width.saturating_sub(2), &s.text, st);
            let kw = s.kind.width() as u16;
            put(buf, pin.right().saturating_sub(kw + 1), yy, kw, s.kind, st.fg(th().dim));
        }
    }
    if !has_result {
        return cursor;
    }
    // the results
    let title = match (&q.running, &q.result) {
        (Some(run), _) => format!("Ejecutando… {} · ctrl c cancela", ms(run.started.elapsed())),
        (None, Some(res)) => res.summary.clone(),
        _ => "Resultado".into(),
    };
    let rin = pane(buf, res_r, &title, focus == Focus::Result);
    hits.result = rin;
    if let Some(err) = &q.error {
        let mut y = rin.y;
        let mut lines = wrap(err, rin.width.saturating_sub(4) as usize);
        if let Some((r, c)) = q.error_at {
            lines.push(format!("Línea {}, columna {} (marcada en el editor)", r + 1, c + 1));
        }
        for l in lines {
            if y >= rin.bottom() {
                break;
            }
            put(buf, rin.x + 2, y, rin.width.saturating_sub(4), &l, if l.starts_with("Línea ") { dim() } else { theme::error() });
            y += 1;
        }
        return cursor;
    }
    if let Some(res) = q.result.as_mut() {
        if res.has_rows {
            grid(buf, &mut res.grid, rin, focus == Focus::Result, None, &[]);
            if res.grid.rows.is_empty() {
                put(buf, rin.x + 2, rin.y + 2, rin.width.saturating_sub(3), "Sin filas", dim());
            }
        } else {
            put(buf, rin.x + 2, rin.y + 1, rin.width.saturating_sub(3), &res.summary, theme::ok());
        }
    }
    cursor
}

/// The keys that work right now, the most useful first, ? always among the first.
fn work_hints(app: &App) -> Vec<(String, String)> {
    let h = |k: &str, l: &str| (k.to_string(), l.to_string());
    if app.modal.is_some() {
        return vec![h("← →", "elegir"), h("⏎", "pulsar"), h("esc", "cancelar")];
    }
    if app.prompt.is_some() {
        return vec![h("⏎", "listo"), h("esc", "cancelar")];
    }
    if app.picker.is_some() {
        return vec![h("↑↓", "elegir"), h("⏎", "usar"), h("esc", "cerrar")];
    }
    if app.menu.is_some() {
        return vec![h("↑↓", "elegir"), h("⏎", "hacer"), h("esc", "cerrar")];
    }
    if app.help.is_some() || app.viewer.is_some() {
        return vec![h("↑↓", "desplazar"), h("esc", "cerrar")];
    }
    match app.focus {
        Focus::Tree if app.tree.filtering => vec![h("⏎", "abrir"), h("esc", "borrar"), h("↑↓", "moverse")],
        Focus::Tree => vec![h("↑↓", "moverse"), h("⏎", "abrir"), h("?", "teclas"), h("/", "buscar"), h("n", "consulta"), h("m", "menú"), h("tab", "panel"), h("h", "historial"), h("c", "conexiones"), h("q", "salir")],
        Focus::Editor => {
            let mut v = vec![h("ctrl e", "ejecutar"), h("?", "teclas")];
            if app.current().is_some_and(|t| matches!(&t.kind, TabKind::Query(q) if q.running.is_some())) {
                v.insert(0, h("ctrl c", "cancelar"));
            }
            v.extend([h("tab", "sugerir"), h("F6", "todo"), h("ctrl l", "formatear"), h("ctrl x", "explicar"), h("esc", "salir del editor"), h("ctrl k", "comandos")]);
            v
        }
        Focus::Content | Focus::Result => {
            let table = matches!(app.current().map(|t| &t.kind), Some(TabKind::Table(_)));
            let data = matches!(app.current().map(|t| &t.kind), Some(TabKind::Table(t)) if t.view() == View::Data);
            let pending = matches!(app.current().map(|t| &t.kind), Some(TabKind::Table(t)) if !t.grid.pending.is_empty());
            let mut v = Vec::new();
            if pending {
                v.push(h("w", "guardar"));
                v.push(h("u", "deshacer"));
            }
            if table && !data {
                v.extend([h("↑↓", "desplazar"), h("v", "vista"), h("?", "teclas"), h("y", "copiar DDL"), h("esc", "árbol")]);
                return v;
            }
            v.extend([h("↑↓←→", "celda"), h("⏎", "ver"), h("?", "teclas")]);
            if table {
                v.extend([h("e", "editar"), h("f", "filtrar"), h("o", "ordenar"), h("v", "vista")]);
            }
            v.extend([h("y", "copiar"), h("x", "exportar"), h("m", "menú"), h("esc", "volver")]);
            v
        }
    }
}

// ---- on top --------------------------------------------------------------- //

fn modal(buf: &mut Buffer, app: &mut App) {
    let Some(m) = app.modal.as_ref() else { return };
    let col = if m.danger { th().error } else { th().accent };
    let w = 64.min(app.w.saturating_sub(4));
    let body: Vec<String> = m.body.iter().flat_map(|l| wrap(l, w as usize - 6)).collect();
    // long statements go on several lines instead of being cut
    let code: Vec<Styled> = m.code.iter().take(12).flat_map(|c| wrap(c, w as usize - 8)).flat_map(|l| code_lines(&l, app.engine())).collect();
    let extra = if m.code.len() > 12 { 1 } else { 0 };
    let h = (body.len() + if code.is_empty() { 0 } else { code.len() + 1 + extra } + 6) as u16;
    let r = center(Rect::new(0, 0, app.w, app.h), w, h);
    app.hits.modal = r;
    let inner = boxed(buf, r, &m.title, col);
    let mut y = inner.y + 1;
    for l in &body {
        put(buf, inner.x + 2, y, inner.width.saturating_sub(4), l, text());
        y += 1;
    }
    if !code.is_empty() {
        y += 1;
        for l in &code {
            spans(buf, inner.x + 4, y, inner.width.saturating_sub(6), l);
            y += 1;
        }
        if extra > 0 {
            put(buf, inner.x + 4, y, inner.width.saturating_sub(6), &format!("… y {} más", m.code.len() - 12), dim());
        }
    }
    // the buttons, on the right
    let total: u16 = m.buttons.iter().map(|b| b.label.width() as u16 + 5).sum();
    let mut x = inner.right().saturating_sub(total + 1);
    let by = r.bottom().saturating_sub(4);
    for (i, b) in m.buttons.iter().enumerate() {
        let rect = button(buf, x, by, &b.label, b.tone, i == m.sel);
        app.hits.modal_buttons.push((rect, i));
        x += rect.width + 1;
    }
}

fn prompt(buf: &mut Buffer, app: &mut App) -> Option<(u16, u16)> {
    let p = app.prompt.as_ref()?;
    let w = 70.min(app.w.saturating_sub(4));
    let hint = wrap(&p.hint, w as usize - 6);
    let h = 4 + hint.len() as u16 + if p.err.is_some() { 1 } else { 0 } + if p.label.is_empty() { 0 } else { 1 };
    let r = center(Rect::new(0, 0, app.w, app.h), w, h + 1);
    app.hits.prompt = r;
    let col = if matches!(p.kind, PromptKind::Phrase { .. }) { th().error } else { th().accent };
    let inner = boxed(buf, r, &p.title, col);
    let mut y = inner.y + 1;
    if !p.label.is_empty() {
        put(buf, inner.x + 2, y, inner.width.saturating_sub(4), &p.label, dim());
        y += 1;
    }
    let fw = inner.width.saturating_sub(5) as usize;
    let (s, cx) = p.input.view(fw);
    put(buf, inner.x + 2, y, 1, "›", theme::fg(col));
    put(buf, inner.x + 4, y, fw as u16, &s, strong());
    let cursor = Some((inner.x + 4 + cx as u16, y));
    y += 1;
    if let Some(e) = &p.err {
        put(buf, inner.x + 2, y, inner.width.saturating_sub(4), e, theme::error());
        y += 1;
    }
    for l in &hint {
        put(buf, inner.x + 2, y, inner.width.saturating_sub(4), l, dim());
        y += 1;
    }
    cursor
}

fn picker(buf: &mut Buffer, app: &mut App) -> Option<(u16, u16)> {
    let p = app.picker.as_mut()?;
    let w = 90.min(app.w.saturating_sub(4));
    let h = (app.h.saturating_sub(6)).min(24);
    let r = Rect::new((app.w - w) / 2, 2, w, h);
    app.hits.picker = r;
    let inner = boxed(buf, r, &p.title, th().accent);
    let (s, cx) = p.input.view(inner.width.saturating_sub(6) as usize);
    put(buf, inner.x + 1, inner.y, 2, glyph().search, accent());
    if s.is_empty() {
        put(buf, inner.x + 3, inner.y, inner.width.saturating_sub(4), "escribe para buscar", dim().add_modifier(Modifier::ITALIC));
    } else {
        put(buf, inner.x + 3, inner.y, inner.width.saturating_sub(4), &s, strong());
    }
    let cursor = Some((inner.x + 3 + cx as u16, inner.y));
    let list = Rect::new(inner.x, inner.y + 2, inner.width, inner.height.saturating_sub(2));
    app.hits.picker_list = list;
    let n = list.height as usize;
    if p.shown.is_empty() {
        put(buf, list.x + 2, list.y, list.width.saturating_sub(3), "Nada coincide", dim());
        return cursor;
    }
    if p.sel < p.top {
        p.top = p.sel;
    }
    if p.sel >= p.top + n {
        p.top = p.sel + 1 - n;
    }
    let q = p.input.value();
    let mut last_section = "";
    let mut y = list.y;
    for (k, &i) in p.shown.iter().enumerate().skip(p.top) {
        if y >= list.bottom() {
            break;
        }
        let it = &p.items[i];
        if it.section != last_section && !it.section.is_empty() && q.is_empty() {
            last_section = it.section;
            put(buf, list.x + 1, y, list.width.saturating_sub(2), it.section, accent_bold());
            y += 1;
            if y >= list.bottom() {
                break;
            }
        }
        let sel = k == p.sel;
        let base = if sel { theme::selected() } else { Style::default() };
        if sel {
            fill(buf, Rect::new(list.x, y, list.width, 1), base);
            put(buf, list.x, y, 1, "▌", base.fg(th().accent));
        }
        let kw = it.key.width() as u16;
        let dw = (it.detail.width() as u16).min(list.width / 3);
        let lw = list.width.saturating_sub(kw + dw + 6);
        let label = highlight(&it.label, &q, if sel { base.fg(th().strong).add_modifier(Modifier::BOLD) } else { base.fg(th().text) }, base.fg(th().accent).add_modifier(Modifier::UNDERLINED));
        spans(buf, list.x + 2, y, lw, &label);
        if dw > 0 {
            put(buf, list.right().saturating_sub(kw + dw + 3), y, dw, &it.detail, base.fg(th().dim));
        }
        if kw > 0 {
            put(buf, list.right().saturating_sub(kw + 1), y, kw, &it.key, base.fg(th().accent).add_modifier(Modifier::BOLD));
        }
        y += 1;
    }
    cursor
}

fn viewer(buf: &mut Buffer, app: &mut App) {
    let Some(v) = app.viewer.as_mut() else { return };
    let w = app.w.saturating_sub(8).min(110);
    let h = app.h.saturating_sub(4);
    let r = Rect::new((app.w - w) / 2, 2, w, h);
    let inner = boxed(buf, r, &format!("{} · y copia · esc cierra", v.title), th().accent);
    let lines: Vec<String> = v.lines.iter().flat_map(|l| wrap(l, inner.width.saturating_sub(4) as usize)).collect();
    let n = inner.height as usize;
    v.top = v.top.min(lines.len().saturating_sub(n));
    for (i, l) in lines.iter().skip(v.top).take(n).enumerate() {
        let y = inner.y + i as u16;
        if v.json {
            spans(buf, inner.x + 2, y, inner.width.saturating_sub(4), &json_line(l));
        } else {
            put(buf, inner.x + 2, y, inner.width.saturating_sub(4), l, if v.copy == "NULL" && l == "NULL" { dim() } else { text() });
        }
    }
}

/// A line of laid-out JSON in colors: keys in the accent, strings, numbers and true/false/null each in theirs.
fn json_line(l: &str) -> Styled {
    let t = th();
    let mut out: Styled = Vec::new();
    let cs: Vec<char> = l.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '"' {
            let mut j = i + 1;
            while j < cs.len() && cs[j] != '"' {
                j += if cs[j] == '\\' { 2 } else { 1 };
            }
            let j = (j + 1).min(cs.len());
            let s: String = cs[i..j].iter().collect();
            let key = cs[j..].iter().find(|c| !c.is_whitespace()) == Some(&':');
            out.push((s, if key { accent() } else { theme::fg(t.string) }));
            i = j;
        } else if c == '-' || c.is_ascii_digit() {
            let j = (i + 1..cs.len()).find(|&k| !(cs[k].is_ascii_alphanumeric() || matches!(cs[k], '.' | '+' | '-'))).unwrap_or(cs.len());
            out.push((cs[i..j].iter().collect(), theme::fg(t.number)));
            i = j;
        } else if c.is_alphabetic() {
            let j = (i..cs.len()).find(|&k| !cs[k].is_alphabetic()).unwrap_or(cs.len());
            out.push((cs[i..j].iter().collect(), theme::fg(t.keyword)));
            i = j;
        } else {
            out.push((c.to_string(), if c.is_whitespace() { text() } else { dim() }));
            i += 1;
        }
    }
    out
}

fn menu(buf: &mut Buffer, app: &mut App) {
    let Some(m) = app.menu.as_ref() else { return };
    let w = (m.items.iter().map(|i| i.label.width() + i.key.width() + 6).max().unwrap_or(10).max(m.title.width() + 6) as u16).min(app.w);
    let h = m.items.len() as u16 + 2;
    let r = Rect::new(m.x.min(app.w.saturating_sub(w)), m.y.min(app.h.saturating_sub(h)), w, h);
    app.hits.menu = r;
    let inner = boxed(buf, r, &m.title, th().accent);
    for (i, it) in m.items.iter().enumerate() {
        let y = inner.y + i as u16;
        if it.action.is_none() {
            put(buf, inner.x, y, inner.width, &"─".repeat(inner.width as usize), theme::fg(th().gray));
            continue;
        }
        let sel = i == m.sel;
        let base = if sel { theme::selected().add_modifier(Modifier::BOLD) } else { text() };
        fill(buf, Rect::new(inner.x, y, inner.width, 1), if sel { theme::selected() } else { Style::default() });
        if sel {
            put(buf, inner.x, y, 1, "▌", theme::selected().fg(th().accent));
        }
        put(buf, inner.x + 1, y, inner.width.saturating_sub(2), &it.label, base);
        let kw = it.key.width() as u16;
        put(buf, inner.right().saturating_sub(kw + 1), y, kw, it.key, base.fg(th().dim));
    }
}

/// "Ejecutar todo" → "ejecutar todo", keeping SQL, CSV and the rest as they are.
fn first_lower(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The ? page: short entries under a few headings, in two columns when there's room.
fn help(buf: &mut Buffer, app: &mut App) {
    let w = app.w.saturating_sub(4).min(110);
    let h = app.h.saturating_sub(2);
    let r = Rect::new((app.w - w) / 2, 1, w, h);
    let inner = boxed(buf, r, "Teclas · esc cierra", th().accent);
    let mut groups: Vec<(&str, Vec<(String, String)>)> = Vec::new();
    if app.screen == Screen::Conns {
        groups.push(("Conexiones", vec![
            ("⏎".into(), "conectar".into()),
            ("n".into(), "nueva conexión".into()),
            ("e".into(), "editar".into()),
            ("t".into(), "probar sin entrar".into()),
            ("d".into(), "borrar".into()),
            ("D".into(), "duplicar".into()),
            ("⌘V".into(), "pegar postgres://… o mysql://…".into()),
        ]));
        groups.push(("En el formulario", vec![
            ("tab ↑↓".into(), "campo siguiente, anterior".into()),
            ("← →".into(), "cambiar una opción".into()),
            ("ctrl e".into(), "guardar y conectar".into()),
            ("esc".into(), "volver".into()),
        ]));
    }
    for info in cmds::ALL {
        if info.key.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|g| g.0 == info.group) {
            Some(g) => g.1.push((info.key.into(), first_lower(info.label))),
            None => groups.push((info.group, vec![(info.key.into(), first_lower(info.label))])),
        }
    }
    if let Some(g) = groups.iter_mut().find(|g| g.0 == "Resultados") {
        g.1.insert(0, ("↑↓←→ hjkl".into(), "moverse de celda".into()));
        g.1.push(("m".into(), "menú de la celda (o clic derecho)".into()));
    }
    if let Some(g) = groups.iter_mut().find(|g| g.0 == "Pestañas") {
        g.1.push(("1-9".into(), "ir a la pestaña".into()));
        g.1.push(("tab".into(), "panel siguiente".into()));
    }
    let kw = groups.iter().flat_map(|g| g.1.iter().map(|(k, _)| k.width())).max().unwrap_or(10) + 2;
    let block = |g: &(&str, Vec<(String, String)>)| -> Vec<Styled> {
        let mut v = vec![vec![(g.0.to_string(), accent_bold())]];
        for (k, l) in &g.1 {
            v.push(vec![(format!("{k:kw$}"), strong()), (l.clone(), dim())]);
        }
        v.push(Vec::new());
        v
    };
    let mut lines: Vec<Styled> = Vec::new();
    if inner.width >= 90 {
        let colw = (inner.width as usize - 4) / 2;
        let (mut left, mut right): (Vec<Styled>, Vec<Styled>) = (Vec::new(), Vec::new());
        for (i, g) in groups.iter().enumerate() {
            if left.len() <= right.len() || i == 0 {
                left.extend(block(g));
            } else {
                right.extend(block(g));
            }
        }
        for i in 0..left.len().max(right.len()) {
            let mut row = left.get(i).cloned().unwrap_or_default();
            let lw: usize = row.iter().map(|(s, _)| s.width()).sum();
            row.push((" ".repeat(colw.saturating_sub(lw)), Style::default()));
            row.extend(right.get(i).cloned().unwrap_or_default());
            lines.push(row);
        }
    } else {
        for g in &groups {
            lines.extend(block(g));
        }
    }
    lines.push(vec![("Ratón: clic elige, doble clic abre, clic derecho abre el menú, la rueda desplaza lo que está bajo el puntero.".into(), dim())]);
    let mut top = app.help.unwrap_or(0);
    scroll_lines(buf, Rect::new(inner.x, inner.y + 1, inner.width, inner.height.saturating_sub(1)), &lines, &mut top);
    app.help = Some(top);
}

#[cfg(test)]
mod tests {
    #[test]
    fn wrap_keeps_the_indent() {
        assert_eq!(super::wrap("{\n  \"a\": [\n    1\n  ]\n}", 40), vec!["{", "  \"a\": [", "    1", "  ]", "}"]);
        assert_eq!(super::wrap("    uno dos tres", 12), vec!["    uno dos", "    tres"]);
    }

    #[test]
    fn json_in_colors() {
        let l = super::json_line("  \"color\": \"rojo\",");
        let texts: Vec<&str> = l.iter().map(|(s, _)| s.as_str()).collect();
        assert!(texts.contains(&"\"color\"") && texts.contains(&"\"rojo\""), "{texts:?}");
        assert_ne!(l.iter().find(|x| x.0 == "\"color\"").unwrap().1, l.iter().find(|x| x.0 == "\"rojo\"").unwrap().1, "keys and values differ");
    }
}
