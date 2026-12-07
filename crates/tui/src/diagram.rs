//! The diagram tab: a schema's tables as boxes and their foreign keys as lines, to move around, with the keys
//! and the mouse. The geometry is the domain's; this paints it and keeps where the person is looking.

use std::collections::HashMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use tblr_application::workspace::{DiagramTab, TabKind};
use tblr_domain::catalog::TableRef;
use tblr_domain::diagram::{self, Detail, Diagram, Layout, Routes};

use crate::app::{App, Focus, Hits, TabView, View};
use crate::grid::cut;
use crate::theme::{self, accent, accent_bold, dim, text, th};
use crate::ui::{pane, put};

/// Where the person is looking in a diagram.
#[derive(Debug, Default)]
pub struct DiagramView {
    pub detail: Detail,
    /// The table chosen.
    pub sel: Option<usize>,
    /// The cell of the diagram at the top left of the screen.
    pub x: i32,
    pub y: i32,
    /// The geometry, until what it depends on changes.
    pub layout: Option<Layout>,
    /// The lines for it.
    pub routes: Option<Routes>,
    /// Where the person put tables, by name: they stay there when the diagram is read again or the detail changes.
    pub moved: HashMap<String, (i32, i32)>,
    /// What the pointer is dragging.
    pub grab: Option<Grab>,
    /// Every line says its columns, not only the chosen table's.
    pub labels: bool,
    /// The size of the area it was drawn in.
    pub area: (u16, u16),
    /// The chosen table is brought into view at the next frame (after moving with the keys).
    pub follow: bool,
}

/// What a drag moves: the view (from the last place the pointer was), or a table (by where inside it it was taken).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Pan { x: u16, y: u16 },
    Table { table: usize, dx: i32, dy: i32, moved: bool },
}

impl DiagramView {
    pub fn invalidate(&mut self) {
        self.layout = None;
        self.routes = None;
    }

    /// Back to the arrangement the diagram chooses.
    pub fn arrange(&mut self) {
        self.moved.clear();
        self.invalidate();
    }

    fn ensure(&mut self, d: &Diagram) {
        if self.layout.is_none() {
            let mut l = diagram::layout(d, self.detail);
            for b in l.boxes.iter_mut() {
                if let Some(&(x, y)) = self.moved.get(&d.tables[b.table].name) {
                    (b.x, b.y) = (x, y);
                }
            }
            l.extent();
            self.layout = Some(l);
            self.routes = None;
        }
        if self.routes.is_none() {
            if let Some(l) = &self.layout {
                self.routes = Some(diagram::route(d, &l.boxes));
            }
        }
        if self.sel.is_none_or(|s| s >= d.tables.len()) {
            // start on the table with the most relations
            self.sel = (0..d.tables.len()).max_by_key(|&t| (d.links_of(t).len(), std::cmp::Reverse(t)));
            self.follow = true;
        }
    }

    fn clamp(&mut self) {
        let Some(l) = &self.layout else { return };
        let (w, h) = (self.area.0 as i32, self.area.1 as i32);
        self.x = self.x.clamp(0, (l.width - w).max(0));
        self.y = self.y.clamp(0, (l.height - h).max(0));
    }

    /// Pans so the chosen table is on screen.
    fn reveal(&mut self) {
        let (Some(l), Some(s)) = (&self.layout, self.sel) else { return };
        let Some(b) = l.of(s) else { return };
        let (w, h) = (self.area.0 as i32, self.area.1 as i32);
        let pad = 2;
        if b.x < self.x + pad || b.w + pad * 2 > w {
            self.x = b.x - pad;
        } else if b.x + b.w + pad > self.x + w {
            self.x = b.x + b.w + pad - w;
        }
        if b.y < self.y + 1 || b.h + 2 > h {
            self.y = b.y - 1;
        } else if b.y + b.h + 1 > self.y + h {
            self.y = b.y + b.h + 1 - h;
        }
        self.clamp();
    }
}

fn mark(buf: &mut Buffer, area: Rect, x: i32, y: i32, c: char, st: Style) {
    if x < area.x as i32 || y < area.y as i32 || x >= area.right() as i32 || y >= area.bottom() as i32 {
        return;
    }
    let cell = &mut buf[(x as u16, y as u16)];
    cell.set_char(c);
    cell.set_style(st);
}

fn write(buf: &mut Buffer, area: Rect, x: i32, y: i32, s: &str, st: Style) {
    for (i, c) in s.chars().enumerate() {
        mark(buf, area, x + i as i32, y, c, st);
    }
}

fn paint_lines(buf: &mut Buffer, area: Rect, v: &DiagramView, r: &Routes, links: &[usize], hide: Option<usize>, d: &Diagram, st: Style) {
    let shown = |p: &&diagram::Path| {
        links.contains(&p.link) && hide.is_none_or(|t| d.index(&d.links[p.link].from) != Some(t) && d.index(&d.links[p.link].to) != Some(t))
    };
    let mut masks: HashMap<(i32, i32), u8> = HashMap::new();
    for p in r.paths.iter().filter(shown) {
        for (c, m) in p.cells() {
            *masks.entry(c).or_default() |= m;
        }
    }
    for ((x, y), m) in masks {
        mark(buf, area, area.x as i32 + x - v.x, area.y as i32 + y - v.y, diagram::stroke(m), st);
    }
    // the arrow is on what the key points at, and N on the table that holds the key: many rows point at one
    for p in r.paths.iter().filter(shown) {
        if let Some(&(x, y)) = p.points.first() {
            mark(buf, area, area.x as i32 + x - v.x, area.y as i32 + y - v.y, if p.parent_right { '◀' } else { '▶' }, st);
        }
        if let Some(&(x, y)) = p.points.last() {
            mark(buf, area, area.x as i32 + x - v.x, area.y as i32 + y - v.y, 'N', st);
        }
    }
}

/// The columns a line joins, written along its longest straight part.
fn paint_label(buf: &mut Buffer, area: Rect, v: &DiagramView, l: &Layout, p: &diagram::Path, text: &str, st: Style) {
    let mut best: Option<(i32, i32, i32)> = None; // y, x from, x to
    for w in p.points.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if y0 == y1 {
            let (a, b) = (x0.min(x1), x0.max(x1));
            if best.is_none_or(|(_, ba, bb)| b - a > bb - ba) {
                best = Some((y0, a, b));
            }
        }
    }
    let Some((y, a, b)) = best else { return };
    let room = (b - a - 1).max(0) as usize;
    if room < 4 {
        return;
    }
    let label = cut(text, room);
    let x = a + 1 + ((room - label.chars().count()) / 2) as i32;
    // above the line, or below it when a table is there
    let ly = if (0..label.chars().count() as i32).all(|i| l.at(x + i, y - 1).is_none()) { y - 1 } else { y + 1 };
    if (0..label.chars().count() as i32).any(|i| l.at(x + i, ly).is_some()) {
        return;
    }
    write(buf, area, area.x as i32 + x - v.x, area.y as i32 + ly - v.y, &label, st);
}

/// The relations of a table, as a line: what it points at, then what points at it.
fn relations_line(d: &Diagram, t: usize) -> String {
    let name = &d.tables[t].name;
    let mut out = vec![name.clone()];
    for l in d.links.iter().filter(|l| l.from == *name) {
        out.push(format!("→ {} ({})", l.to, l.from_cols.join(", ")));
    }
    for l in d.links.iter().filter(|l| l.to == *name && l.from != *name) {
        out.push(format!("← {} ({})", l.from, l.from_cols.join(", ")));
    }
    if out.len() == 1 {
        out.push("sin relaciones".into());
    }
    out.join("   ")
}

pub fn draw(buf: &mut Buffer, tab: &DiagramTab, v: &mut TabView, r: Rect, focused: bool, hits: &mut Hits) {
    let title = format!("Diagrama · {}", tab.schema);
    let inner = pane(buf, r, &title, focused);
    if inner.height < 4 || inner.width < 10 {
        return;
    }
    let msg = |buf: &mut Buffer, s: &str, st: Style| {
        put(buf, inner.x + 2, inner.y + 1, inner.width.saturating_sub(4), s, st);
    };
    if let Some(e) = &tab.error {
        msg(buf, &format!("No se pudo leer el esquema: {e}"), theme::error());
        return;
    }
    let Some(d) = &tab.diagram else {
        msg(buf, "Leyendo tablas y relaciones…", dim());
        return;
    };
    if d.tables.is_empty() {
        msg(buf, "Este esquema no tiene tablas.", dim());
        return;
    }
    let dv = &mut v.diagram;
    let canvas = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 2);
    dv.area = (canvas.width, canvas.height);
    dv.ensure(d);
    if dv.follow {
        dv.reveal();
        dv.follow = false;
    }
    dv.clamp();
    hits.diagram = canvas;
    let (Some(l), Some(routes)) = (dv.layout.as_ref(), dv.routes.as_ref()) else { return };

    // the top line: what is shown and how to move
    let tables = d.tables.len();
    let links = d.links.len();
    let info = format!(
        "{} {} · {} {} · mostrando {} (v) · arrastra para mover · N = muchas filas apuntan a una",
        tables,
        if tables == 1 { "tabla" } else { "tablas" },
        links,
        if links == 1 { "relación" } else { "relaciones" },
        dv.detail.label()
    );
    put(buf, inner.x + 1, inner.y, inner.width.saturating_sub(2), &info, dim());

    // lines under boxes; the chosen table's lines on top, in color
    let hot = dv.sel.map(|s| d.links_of(s)).unwrap_or_default();
    let rest: Vec<usize> = (0..d.links.len()).filter(|i| !hot.contains(i)).collect();
    let held = match dv.grab {
        Some(Grab::Table { table, moved: true, .. }) => Some(table),
        _ => None,
    };
    paint_lines(buf, canvas, dv, routes, &rest, held, d, theme::fg(th().gray));
    paint_lines(buf, canvas, dv, routes, &hot, held, d, accent_bold());
    for p in &routes.paths {
        let is_hot = hot.contains(&p.link);
        if held.is_some() || !(is_hot || dv.labels) {
            continue;
        }
        let k = &d.links[p.link];
        let label = k.label();
        paint_label(buf, canvas, dv, l, p, &label, if is_hot { accent() } else { dim() });
    }

    let related: Vec<usize> = dv
        .sel
        .map(|s| {
            let name = &d.tables[s].name;
            d.links.iter().flat_map(|k| [k.from.clone(), k.to.clone()]).filter(|n| n != name).filter(|n| hot.iter().any(|&h| d.links[h].from == *n || d.links[h].to == *n)).filter_map(|n| d.index(&n)).collect()
        })
        .unwrap_or_default();

    for b in &l.boxes {
        let t = &d.tables[b.table];
        let (sx, sy) = (canvas.x as i32 + b.x - dv.x, canvas.y as i32 + b.y - dv.y);
        if sx >= canvas.right() as i32 || sx + b.w <= canvas.x as i32 || sy >= canvas.bottom() as i32 || sy + b.h <= canvas.y as i32 {
            continue;
        }
        let chosen = dv.sel == Some(b.table);
        let edge = if chosen {
            accent_bold()
        } else if related.contains(&b.table) {
            accent()
        } else {
            theme::fg(th().gray)
        };
        let body = Style::default();
        // clear what's under the box, so lines never show through it
        for yy in 0..b.h {
            for xx in 0..b.w {
                mark(buf, canvas, sx + xx, sy + yy, ' ', body);
            }
        }
        let inner_w = (b.w - 2) as usize;
        let name = cut(&t.name, inner_w.saturating_sub(3));
        let title_st = if chosen { theme::badge() } else { text().add_modifier(Modifier::BOLD) };
        mark(buf, canvas, sx, sy, '┌', edge);
        mark(buf, canvas, sx + b.w - 1, sy, '┐', edge);
        for xx in 1..b.w - 1 {
            mark(buf, canvas, sx + xx, sy, '─', edge);
        }
                write(buf, canvas, sx + 2, sy, &format!(" {name} "), title_st);
        for yy in 1..b.h - 1 {
            mark(buf, canvas, sx, sy + yy, '│', edge);
            mark(buf, canvas, sx + b.w - 1, sy + yy, '│', edge);
        }
        mark(buf, canvas, sx, sy + b.h - 1, '└', edge);
        mark(buf, canvas, sx + b.w - 1, sy + b.h - 1, '┘', edge);
        for xx in 1..b.w - 1 {
            mark(buf, canvas, sx + xx, sy + b.h - 1, '─', edge);
        }
        let name_w = diagram::name_width(t, &b.rows);
        let typed = dv.detail == Detail::Columns;
        for (i, row) in b.rows.iter().enumerate() {
            let y = sy + 1 + i as i32;
            match row {
                Some(ci) => {
                    let c = &t.columns[*ci];
                    let line = diagram::row_text(c, typed, name_w);
                    let mut chars = line.chars();
                    let lead: String = chars.by_ref().take(3).collect(); // " ◆ "
                    let rest: String = chars.collect();
                    let mst = if c.pk { theme::warn() } else { accent() };
                    write(buf, canvas, sx + 1, y, &lead, mst);
                    let (n, ty) = rest.split_at(rest.char_indices().nth(name_w.min(rest.chars().count())).map(|x| x.0).unwrap_or(rest.len()));
                    let nst = if c.pk || c.fk { text().add_modifier(Modifier::BOLD) } else { text() };
                    write(buf, canvas, sx + 4, y, n, nst);
                    write(buf, canvas, sx + 4 + n.chars().count() as i32, y, ty, dim());
                }
                None => write(buf, canvas, sx + 1, y, &format!("   … {} más", b.more), dim()),
            }
        }
        if t.view {
            let tag = " vista ";
            write(buf, canvas, sx + b.w - 1 - tag.chars().count() as i32, sy, tag, dim());
        }
    }

    // the bottom line: the chosen table and what it relates to
    if let Some(s) = dv.sel {
        let line = relations_line(d, s);
        put(buf, inner.x + 1, inner.y + inner.height - 1, inner.width.saturating_sub(2), &line, accent());
    }
}

impl App {
    /// The schema a diagram should be of: the one the person is looking at.
    fn schema_here(&self) -> Option<String> {
        let o = self.ws()?;
        if o.focus == Focus::Tree {
            if let Some(s) = o.tree_selected().and_then(|r| o.tree_schema(r)) {
                return Some(s);
            }
        }
        if let Some(id) = o.active_id() {
            match o.ws.tab(id).map(|t| &t.kind) {
                Some(TabKind::Table(t)) if !t.table.schema.is_empty() => return Some(t.table.schema.clone()),
                Some(TabKind::Diagram(d)) => return Some(d.schema.clone()),
                _ => {}
            }
        }
        let cat = &o.ws.catalog;
        o.ws.using
            .clone()
            .or_else(|| cat.schemas.iter().find(|s| s.expanded).map(|s| s.name.clone()))
            .or_else(|| o.tree_selected().and_then(|r| o.tree_schema(r)))
            .or_else(|| cat.schemas.first().map(|s| s.name.clone()))
    }

    /// d: the diagram of the schema in view.
    pub fn open_diagram(&mut self) {
        let Some(schema) = self.schema_here() else {
            self.say("Todavía no hay esquemas: espera a que cargue el árbol");
            return;
        };
        let Some(o) = self.ws_mut() else { return };
        let id = o.ws.open_diagram(&schema);
        o.view(id);
        o.active = o.ws.index_of(id).unwrap_or(0);
        o.focus = Focus::Content;
    }

    fn diagram_ctx(&mut self) -> Option<(&mut DiagramView, Option<&Diagram>, String)> {
        let o = self.ws_mut()?;
        let id = o.active_id()?;
        let (d, schema) = match &o.ws.tab(id)?.kind {
            TabKind::Diagram(d) => (d.diagram.as_ref(), d.schema.clone()),
            _ => return None,
        };
        Some((&mut o.views.entry(id).or_default().diagram, d, schema))
    }

    /// The keys of a diagram; false when it isn't one of them.
    pub fn diagram_key(&mut self, key: &str) -> bool {
        let Some(id) = self.current_id() else { return false };
        let (dx, dy) = match key {
            "left" | "h" => (-1, 0),
            "right" | "l" => (1, 0),
            "up" | "k" => (0, -1),
            "down" | "j" => (0, 1),
            _ => (0, 0),
        };
        if (dx, dy) != (0, 0) {
            if let Some((v, Some(_), _)) = self.diagram_ctx() {
                if let (Some(l), Some(s)) = (&v.layout, v.sel) {
                    if let Some(n) = l.neighbor(s, dx, dy) {
                        v.sel = Some(n);
                        v.follow = true;
                    }
                }
            }
            return true;
        }
        match key {
            "H" | "J" | "K" | "L" | "pgup" | "pgdn" | " " | "home" | "end" => {
                if let Some((v, _, _)) = self.diagram_ctx() {
                    let page = v.area.1 as i32 - 2;
                    match key {
                        "H" => v.x -= 8,
                        "L" => v.x += 8,
                        "K" => v.y -= 3,
                        "J" => v.y += 3,
                        "pgup" => v.y -= page,
                        "pgdn" | " " => v.y += page,
                        "home" => (v.x, v.y) = (0, 0),
                        _ => v.y = i32::MAX / 2,
                    }
                    v.clamp();
                }
                true
            }
            "v" | "V" => {
                if let Some((v, _, _)) = self.diagram_ctx() {
                    v.detail = v.detail.next();
                    v.invalidate();
                    v.follow = true;
                }
                true
            }
            "enter" | "s" => {
                let table = self.diagram_ctx().and_then(|(v, d, schema)| Some(TableRef::new(&schema, &d?.tables.get(v.sel?)?.name)));
                if let Some(t) = table {
                    self.open_table(&t, (key == "s").then_some(View::Structure));
                }
                true
            }
            "r" | "R" => {
                if let Some(o) = self.ws_mut() {
                    o.ws.load_diagram(id);
                    if let Some(v) = o.views.get_mut(&id) {
                        v.diagram.invalidate();
                    }
                }
                true
            }
            "a" | "A" => {
                if let Some((v, _, _)) = self.diagram_ctx() {
                    v.arrange();
                    v.follow = true;
                }
                self.say("Tablas ordenadas otra vez");
                true
            }
            "e" | "E" => {
                if let Some((v, _, _)) = self.diagram_ctx() {
                    v.labels = !v.labels;
                }
                true
            }
            "esc" => {
                self.set_focus(Focus::Tree);
                true
            }
            _ => false,
        }
    }

    /// The pointer goes down in the diagram: on a table it chooses it and takes it (a second click opens it); on
    /// the empty canvas it takes the canvas, to move the view.
    pub fn diagram_click(&mut self, x: u16, y: u16, double: bool) {
        self.set_focus(Focus::Content);
        let area = self.hits.diagram;
        let Some((v, Some(_), _)) = self.diagram_ctx() else { return };
        let (cx, cy) = ((x - area.x) as i32 + v.x, (y - area.y) as i32 + v.y);
        let hit = v.layout.as_ref().and_then(|l| l.at(cx, cy).and_then(|t| l.of(t).map(|b| (t, cx - b.x, cy - b.y))));
        match hit {
            Some((t, dx, dy)) => {
                v.sel = Some(t);
                v.grab = Some(Grab::Table { table: t, dx, dy, moved: false });
                if double {
                    v.grab = None;
                    self.diagram_key("enter");
                }
            }
            None => v.grab = Some(Grab::Pan { x, y }),
        }
    }

    /// Dragging with the button down: the canvas follows the pointer, or the table does (its lines come back when
    /// it's let go).
    pub fn diagram_drag(&mut self, x: u16, y: u16) {
        let area = self.hits.diagram;
        let Some((v, d, _)) = self.diagram_ctx() else { return };
        let Some(grab) = v.grab else { return };
        match grab {
            Grab::Pan { x: lx, y: ly } => {
                v.x -= x as i32 - lx as i32;
                v.y -= y as i32 - ly as i32;
                v.grab = Some(Grab::Pan { x, y });
                v.clamp();
            }
            Grab::Table { table, dx, dy, .. } => {
                let (nx, ny) = (((x as i32 - area.x as i32) + v.x - dx).max(1), ((y as i32 - area.y as i32) + v.y - dy).max(1));
                if let (Some(l), Some(d)) = (v.layout.as_mut(), d) {
                    if let Some(b) = l.boxes.iter_mut().find(|b| b.table == table) {
                        (b.x, b.y) = (nx, ny);
                        v.moved.insert(d.tables[table].name.clone(), (nx, ny));
                    }
                    l.extent();
                }
                v.grab = Some(Grab::Table { table, dx, dy, moved: true });
                // near an edge the view follows
                if (x as i32) <= area.x as i32 + 1 {
                    v.x -= 2;
                } else if x as i32 >= area.right() as i32 - 2 {
                    v.x += 2;
                }
                if (y as i32) <= area.y as i32 {
                    v.y -= 1;
                } else if y as i32 >= area.bottom() as i32 - 1 {
                    v.y += 1;
                }
                v.clamp();
            }
        }
    }

    /// The button comes up: a table that moved gets its lines again.
    pub fn diagram_release(&mut self) {
        let Some((v, _, _)) = self.diagram_ctx() else { return };
        if let Some(Grab::Table { moved: true, .. }) = v.grab {
            v.routes = None;
        }
        v.grab = None;
    }

    /// The wheel over a diagram moves the view: up and down, or sideways with shift.
    pub fn diagram_wheel(&mut self, d: isize, sideways: bool) {
        if let Some((v, _, _)) = self.diagram_ctx() {
            if sideways {
                v.x += d as i32 * 6;
            } else {
                v.y += d as i32 * 3;
            }
            v.clamp();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tblr_domain::diagram::{ErColumn, ErLink, ErTable};

    fn small() -> Diagram {
        let t = |n: &str, cols: &[(&str, bool, bool)]| ErTable {
            name: n.into(),
            view: false,
            columns: cols.iter().map(|(c, pk, fk)| ErColumn { name: (*c).into(), data_type: "int".into(), pk: *pk, fk: *fk }).collect(),
        };
        Diagram {
            tables: vec![t("a", &[("id", true, false)]), t("b", &[("id", true, false), ("a_id", false, true)])],
            links: vec![ErLink { from: "b".into(), from_cols: vec!["a_id".into()], to: "a".into(), to_cols: vec!["id".into()] }],
        }
    }

    #[test]
    fn the_view_starts_on_the_table_with_the_most_relations_and_never_leaves_the_diagram() {
        let d = small();
        let mut v = DiagramView { area: (40, 10), ..Default::default() };
        v.ensure(&d);
        assert!(v.sel.is_some());
        v.x = 9999;
        v.y = -50;
        v.clamp();
        let l = v.layout.as_ref().unwrap();
        assert!(v.x <= (l.width - 40).max(0) && v.y == 0);
    }

    #[test]
    fn the_relations_of_a_table_are_said_both_ways() {
        let d = small();
        assert_eq!(relations_line(&d, 1), "b   → a (a_id)");
        assert_eq!(relations_line(&d, 0), "a   ← b (a_id)");
    }
}
