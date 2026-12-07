//! The diagram of a schema: its tables as boxes and their foreign keys as lines. Everything here is geometry in
//! character cells, so the terminal only has to paint it: where each box goes, which cells each line crosses, and
//! which box is next to which.
//!
//! Tables go in columns by how they depend on each other: the ones that point at nobody on the left, and each
//! table to the right of everything it points at. A line goes from the column that holds the foreign key to the
//! key it references, through the gaps between columns (and the empty rows between boxes when it skips one).

use std::collections::HashMap;

/// How much of each table the diagram shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Detail {
    /// Only the name.
    Names,
    /// The name and its keys.
    Keys,
    /// Every column, with its type.
    #[default]
    Columns,
}

impl Detail {
    pub fn next(self) -> Detail {
        match self {
            Detail::Columns => Detail::Keys,
            Detail::Keys => Detail::Names,
            Detail::Names => Detail::Columns,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Detail::Names => "nombres",
            Detail::Keys => "llaves",
            Detail::Columns => "columnas",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ErColumn {
    pub name: String,
    pub data_type: String,
    pub pk: bool,
    pub fk: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ErTable {
    pub name: String,
    pub view: bool,
    pub columns: Vec<ErColumn>,
}

/// A foreign key: `from` points at `to`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ErLink {
    pub from: String,
    pub from_cols: Vec<String>,
    pub to: String,
    pub to_cols: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diagram {
    pub tables: Vec<ErTable>,
    pub links: Vec<ErLink>,
}

impl ErLink {
    /// What a line says along it: the columns it joins.
    pub fn label(&self) -> String {
        format!("{} → {}", self.from_cols.join(", "), self.to_cols.join(", "))
    }
}

impl Diagram {
    pub fn index(&self, name: &str) -> Option<usize> {
        self.tables.iter().position(|t| t.name == name)
    }

    /// The links of a table, both the ones it makes and the ones that reach it.
    pub fn links_of(&self, table: usize) -> Vec<usize> {
        let name = &self.tables[table].name;
        self.links.iter().enumerate().filter(|(_, l)| l.from == *name || l.to == *name).map(|(i, _)| i).collect()
    }

    /// Drops what can't be drawn (links to a table that isn't in the schema) and orders the tables by name.
    pub fn tidy(mut self) -> Diagram {
        self.tables.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let known: Vec<String> = self.tables.iter().map(|t| t.name.clone()).collect();
        self.links.retain(|l| known.contains(&l.from) && known.contains(&l.to));
        self
    }
}

const MAX_ROWS: usize = 14;
const MAX_NAME: usize = 30;
const MAX_TYPE: usize = 18;
const ROW_GAP: i32 = 2;
const MARGIN: i32 = 2;

/// Where one table goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Boxed {
    pub table: usize,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// What its rows say, top to bottom: the column it is, or None for the "… n more" row.
    pub rows: Vec<Option<usize>>,
    pub more: usize,
}

/// A line, as the corners it turns at. It starts next to the table it points at (where the arrow goes) and ends
/// next to the one that holds the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub link: usize,
    pub points: Vec<(i32, i32)>,
    /// It leaves the table it points at through its right side (else its left): the arrow looks back at it.
    pub parent_right: bool,
    /// It reaches the table with the key through its left side (else its right).
    pub child_left: bool,
}

pub const UP: u8 = 1;
pub const DOWN: u8 = 2;
pub const LEFT: u8 = 4;
pub const RIGHT: u8 = 8;

/// The rounded line that has these directions.
pub fn stroke(mask: u8) -> char {
    match mask {
        0 => ' ',
        m if m == UP | DOWN || m == UP || m == DOWN => '│',
        m if m == LEFT | RIGHT || m == LEFT || m == RIGHT => '─',
        m if m == UP | RIGHT => '╰',
        m if m == UP | LEFT => '╯',
        m if m == DOWN | RIGHT => '╭',
        m if m == DOWN | LEFT => '╮',
        m if m == UP | DOWN | RIGHT => '├',
        m if m == UP | DOWN | LEFT => '┤',
        m if m == LEFT | RIGHT | DOWN => '┬',
        m if m == LEFT | RIGHT | UP => '┴',
        _ => '┼',
    }
}

impl Path {
    /// The cells it crosses, each with the directions it leaves through. The first one is where the arrow goes.
    pub fn cells(&self) -> Vec<((i32, i32), u8)> {
        let mut out: Vec<((i32, i32), u8)> = Vec::new();
        let mut add = |p: (i32, i32), m: u8| match out.iter_mut().find(|(q, _)| *q == p) {
            Some((_, old)) => *old |= m,
            None => out.push((p, m)),
        };
        for w in self.points.windows(2) {
            let ((x0, y0), (x1, y1)) = (w[0], w[1]);
            let (dx, dy) = ((x1 - x0).signum(), (y1 - y0).signum());
            let (fwd, back) = match (dx, dy) {
                (1, _) => (RIGHT, LEFT),
                (-1, _) => (LEFT, RIGHT),
                (_, 1) => (DOWN, UP),
                _ => (UP, DOWN),
            };
            let (mut x, mut y) = (x0, y0);
            add((x, y), fwd);
            while (x, y) != (x1, y1) {
                x += dx;
                y += dy;
                add((x, y), if (x, y) == (x1, y1) { back } else { fwd | back });
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub boxes: Vec<Boxed>,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Routes {
    pub paths: Vec<Path>,
    /// Links with no line (no way through): the box and the list below say them instead.
    pub unrouted: Vec<usize>,
}

impl Layout {
    /// The size of the canvas after boxes moved.
    pub fn extent(&mut self) {
        self.width = self.boxes.iter().map(|b| b.x + b.w).max().unwrap_or(0) + MARGIN;
        self.height = self.boxes.iter().map(|b| b.y + b.h).max().unwrap_or(0) + MARGIN;
    }

    pub fn of(&self, table: usize) -> Option<&Boxed> {
        self.boxes.iter().find(|b| b.table == table)
    }

    /// The table at a cell.
    pub fn at(&self, x: i32, y: i32) -> Option<usize> {
        self.boxes.iter().find(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h).map(|b| b.table)
    }

    /// The table nearest to this one in a direction (dx, dy), if there is one that way.
    pub fn neighbor(&self, from: usize, dx: i32, dy: i32) -> Option<usize> {
        let a = self.of(from)?;
        let (ax, ay) = (a.x * 2 + a.w, a.y * 2 + a.h); // centres, doubled
        self.boxes
            .iter()
            .filter(|b| b.table != from)
            .filter_map(|b| {
                let (bx, by) = (b.x * 2 + b.w - ax, b.y * 2 + b.h - ay);
                let (along, across) = if dx != 0 { (bx * dx, by.abs()) } else { (by * dy, bx.abs()) };
                // it must be mostly that way, and not on top
                (along > 0 && along >= across / 2).then_some((along + across * 2, b.table))
            })
            .min()
            .map(|(_, t)| t)
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The row of a box that says a column: marker, name, type.
pub fn row_text(c: &ErColumn, with_type: bool, name_w: usize) -> String {
    let mark = if c.pk {
        '◆'
    } else if c.fk {
        '→'
    } else {
        ' '
    };
    let name = clip(&c.name, MAX_NAME);
    if with_type {
        format!(" {mark} {name:<name_w$}  {}", clip(&c.data_type, MAX_TYPE))
    } else {
        format!(" {mark} {name}")
    }
}

fn visible(t: &ErTable, detail: Detail) -> (Vec<Option<usize>>, usize) {
    let wanted: Vec<usize> = match detail {
        Detail::Names => Vec::new(),
        Detail::Keys => t.columns.iter().enumerate().filter(|(_, c)| c.pk || c.fk).map(|(i, _)| i).collect(),
        Detail::Columns => (0..t.columns.len()).collect(),
    };
    let total = match detail {
        Detail::Names => 0,
        Detail::Keys => wanted.len(),
        Detail::Columns => t.columns.len(),
    };
    if wanted.len() <= MAX_ROWS {
        return (wanted.into_iter().map(Some).collect(), 0);
    }
    // a long table shows its keys first, then the rest in order, and says how many it hides
    let mut shown: Vec<usize> = wanted.iter().copied().filter(|&i| t.columns[i].pk || t.columns[i].fk).take(MAX_ROWS - 1).collect();
    for &i in &wanted {
        if shown.len() >= MAX_ROWS - 1 {
            break;
        }
        if !shown.contains(&i) {
            shown.push(i);
        }
    }
    shown.sort_unstable();
    let more = total - shown.len();
    let mut rows: Vec<Option<usize>> = shown.into_iter().map(Some).collect();
    rows.push(None);
    (rows, more)
}

fn size(t: &ErTable, detail: Detail, rows: &[Option<usize>], more: usize) -> (i32, i32) {
    let name_w = rows.iter().flatten().map(|&i| t.columns[i].name.chars().count().min(MAX_NAME)).max().unwrap_or(0);
    let mut w = clip(&t.name, MAX_NAME + 8).chars().count() + 5;
    for &i in rows.iter().flatten() {
        w = w.max(row_text(&t.columns[i], detail == Detail::Columns, name_w).chars().count() + 3);
    }
    if more > 0 {
        w = w.max(format!("   … {more} más").chars().count() + 3);
    }
    if t.view {
        w = w.max(clip(&t.name, MAX_NAME + 8).chars().count() + 13); // room for the "vista" tag
    }
    (w as i32, rows.len() as i32 + 2)
}

/// The width the names of a table's visible columns take, which the rows are padded to.
pub fn name_width(t: &ErTable, rows: &[Option<usize>]) -> usize {
    rows.iter().flatten().map(|&i| t.columns[i].name.chars().count().min(MAX_NAME)).max().unwrap_or(0)
}

/// Each table's column: 0 for the ones that point at nobody, one more than the deepest table it points at for the
/// rest. A loop is cut where it closes.
fn layers(d: &Diagram) -> Vec<usize> {
    let n = d.tables.len();
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for l in &d.links {
        if let (Some(a), Some(b)) = (d.index(&l.from), d.index(&l.to)) {
            if a != b && !parents[a].contains(&b) {
                parents[a].push(b);
            }
        }
    }
    fn depth(t: usize, parents: &[Vec<usize>], memo: &mut [Option<usize>], visiting: &mut [bool]) -> usize {
        if let Some(v) = memo[t] {
            return v;
        }
        visiting[t] = true;
        let mut best = 0;
        for &p in &parents[t] {
            if !visiting[p] {
                best = best.max(depth(p, parents, memo, visiting) + 1);
            }
        }
        visiting[t] = false;
        memo[t] = Some(best);
        best
    }
    let mut memo = vec![None; n];
    let mut visiting = vec![false; n];
    (0..n).map(|t| depth(t, &parents, &mut memo, &mut visiting)).collect()
}

pub fn layout(d: &Diagram, detail: Detail) -> Layout {
    let n = d.tables.len();
    if n == 0 {
        return Layout::default();
    }
    let layer = layers(d);
    let connected: Vec<bool> = (0..n).map(|t| !d.links_of(t).is_empty()).collect();
    let sizes: Vec<(Vec<Option<usize>>, usize, i32, i32)> = d
        .tables
        .iter()
        .map(|t| {
            let (rows, more) = visible(t, detail);
            let (w, h) = size(t, detail, &rows, more);
            (rows, more, w, h)
        })
        .collect();

    // the columns of tables, and the order inside each one
    let depth = (0..n).filter(|&t| connected[t]).map(|t| layer[t]).max().map(|m| m + 1).unwrap_or(0);
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for t in 0..n {
        if connected[t] {
            cols[layer[t]].push(t);
        }
    }
    let neighbors = |t: usize, other_layers: &dyn Fn(usize) -> bool| -> Vec<usize> {
        d.links
            .iter()
            .filter_map(|l| {
                let (a, b) = (d.index(&l.from)?, d.index(&l.to)?);
                if a == t && b != t {
                    Some(b)
                } else if b == t && a != t {
                    Some(a)
                } else {
                    None
                }
            })
            .filter(|&o| other_layers(o))
            .collect()
    };
    // the order in each column follows the order of what it connects to (a few sweeps, which untangle most lines)
    let mut pos: Vec<f32> = vec![0.0; n];
    for c in &cols {
        for (i, &t) in c.iter().enumerate() {
            pos[t] = i as f32;
        }
    }
    for sweep in 0..4 {
        let order: Vec<usize> = if sweep % 2 == 0 { (1..depth).collect() } else { (0..depth.saturating_sub(1)).rev().collect() };
        for k in order {
            let toward = if sweep % 2 == 0 { k - 1 } else { k + 1 };
            let mut keyed: Vec<(f32, usize)> = cols[k]
                .iter()
                .map(|&t| {
                    let ns = neighbors(t, &|o| layer[o] == toward);
                    let key = if ns.is_empty() { pos[t] } else { ns.iter().map(|&o| pos[o]).sum::<f32>() / ns.len() as f32 };
                    (key, t)
                })
                .collect();
            keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
            cols[k] = keyed.into_iter().map(|(_, t)| t).collect();
            for (i, &t) in cols[k].iter().enumerate() {
                pos[t] = i as f32;
            }
        }
    }

    // how many lines go through the gap after each column, which decides how wide it is
    let mut crossing = vec![0usize; depth.saturating_sub(1)];
    let mut room = vec![0usize; depth.saturating_sub(1)];
    for l in &d.links {
        if let (Some(a), Some(b)) = (d.index(&l.from), d.index(&l.to)) {
            if a != b && connected[a] && layer[b] < layer[a] {
                for g in layer[b]..layer[a] {
                    crossing[g] += 1;
                    room[g] = room[g].max(l.label().chars().count().min(30));
                }
            }
        }
    }
    let gap_w: Vec<i32> = crossing.iter().zip(&room).map(|(&c, &r)| (5 + c.min(24) as i32).max(r as i32 + 4)).collect();
    let col_w: Vec<i32> = cols.iter().map(|c| c.iter().map(|&t| sizes[t].2).max().unwrap_or(0)).collect();
    let mut col_x = Vec::with_capacity(depth);
    let mut x = MARGIN;
    for k in 0..depth {
        col_x.push(x);
        x += col_w[k] + gap_w.get(k).copied().unwrap_or(0);
    }

    // from the left: each box goes next to the middle of what it points at, never over the one above
    let mut at: Vec<(i32, i32)> = vec![(0, 0); n];
    for k in 0..depth {
        let mut cursor = MARGIN;
        let mut want: Vec<(i32, usize)> = cols[k]
            .iter()
            .map(|&t| {
                let ps: Vec<i32> = neighbors(t, &|o| layer[o] < k).iter().map(|&o| at[o].1 + sizes[o].3 / 2).collect();
                let mid = if ps.is_empty() { i32::MIN } else { ps.iter().sum::<i32>() / ps.len() as i32 };
                (mid, t)
            })
            .collect();
        if k > 0 {
            // keep the order the sweeps chose; only the height follows the parents
            want = cols[k].iter().map(|&t| (want.iter().find(|w| w.1 == t).map(|w| w.0).unwrap_or(i32::MIN), t)).collect();
        }
        for (mid, t) in want {
            let h = sizes[t].3;
            let y = if mid == i32::MIN { cursor } else { cursor.max(mid - h / 2) };
            at[t] = (col_x[k], y);
            cursor = y + h + ROW_GAP;
        }
    }

    let mut boxes: Vec<Boxed> = Vec::new();
    for k in 0..depth {
        for &t in &cols[k] {
            let (rows, more, w, h) = sizes[t].clone();
            boxes.push(Boxed { table: t, x: at[t].0, y: at[t].1, w, h, rows, more });
        }
    }
    let main_w = boxes.iter().map(|b| b.x + b.w).max().unwrap_or(0);
    let main_h = boxes.iter().map(|b| b.y + b.h).max().unwrap_or(0);

    // the tables that relate to nothing wait below, in rows as wide as the diagram
    let alone: Vec<usize> = (0..n).filter(|&t| !connected[t]).collect();
    let mut bottom = main_h;
    if !alone.is_empty() {
        let limit = main_w.max(100);
        let (mut x, mut y, mut row_h) = (MARGIN, if main_h > 0 { main_h + ROW_GAP + 1 } else { MARGIN }, 0);
        for t in alone {
            let (rows, more, w, h) = sizes[t].clone();
            if x > MARGIN && x + w > limit {
                x = MARGIN;
                y += row_h + 1;
                row_h = 0;
            }
            boxes.push(Boxed { table: t, x, y, w, h, rows, more });
            x += w + 2;
            row_h = row_h.max(h);
            bottom = bottom.max(y + h);
        }
    }

    let width = boxes.iter().map(|b| b.x + b.w).max().unwrap_or(0) + MARGIN;
    Layout { boxes, width, height: bottom.max(main_h) + MARGIN }
}

/// Where the lines go for boxes wherever they are (the person moves them): each one leaves the table it points at
/// by the side that faces the other, and finds its way around every box with as few turns and crossings as it can.
pub fn route(d: &Diagram, boxes: &[Boxed]) -> Routes {
    let mut routes = Routes::default();
    if boxes.is_empty() {
        return routes;
    }
    const PAD: i32 = 4;
    let (x0, y0) = (boxes.iter().map(|b| b.x).min().unwrap() - PAD, boxes.iter().map(|b| b.y).min().unwrap() - PAD);
    let (gw, gh) = (boxes.iter().map(|b| b.x + b.w).max().unwrap() + PAD - x0 + 1, boxes.iter().map(|b| b.y + b.h).max().unwrap() + PAD - y0 + 1);
    if (gw as i64) * (gh as i64) > 600_000 {
        routes.unrouted = (0..d.links.len()).collect();
        return routes;
    }
    let (gw, gh) = (gw as usize, gh as usize);
    let cell = |x: i32, y: i32| -> Option<usize> {
        let (cx, cy) = (x - x0, y - y0);
        (cx >= 0 && cy >= 0 && (cx as usize) < gw && (cy as usize) < gh).then(|| cy as usize * gw + cx as usize)
    };
    let mut blocked = vec![false; gw * gh];
    let mut near = vec![false; gw * gh];
    for b in boxes {
        for y in b.y - 1..=b.y + b.h {
            for x in b.x - 1..=b.x + b.w {
                if let Some(i) = cell(x, y) {
                    near[i] = true;
                }
            }
        }
    }
    for b in boxes {
        for y in b.y..b.y + b.h {
            for x in b.x..b.x + b.w {
                if let Some(i) = cell(x, y) {
                    blocked[i] = true;
                }
            }
        }
    }
    let by_table: HashMap<usize, &Boxed> = boxes.iter().map(|b| (b.table, b)).collect();
    let anchor = |bx: &Boxed, cols: &[String], d: &Diagram| -> i32 {
        for (r, row) in bx.rows.iter().enumerate() {
            if let Some(ci) = row {
                if cols.iter().any(|c| *c == d.tables[bx.table].columns[*ci].name) {
                    return bx.y + 1 + r as i32;
                }
            }
        }
        bx.y // the title, when the column isn't shown
    };
    // what each link needs: where it starts and ends, and which way it leaves and arrives
    struct Job {
        link: usize,
        start: (i32, i32),
        goal: (i32, i32),
        out: usize,
        into: usize,
        parent_right: bool,
        child_left: bool,
    }
    const UP: usize = 0;
    const DOWN: usize = 1;
    const LEFT: usize = 2;
    const RIGHT: usize = 3;
    let mut jobs: Vec<Job> = Vec::new();
    for (li, l) in d.links.iter().enumerate() {
        let (Some(a), Some(b)) = (d.index(&l.from), d.index(&l.to)) else { continue };
        let (Some(child), Some(parent)) = (by_table.get(&a), by_table.get(&b)) else { continue };
        let (cy, py) = (anchor(child, &l.from_cols, d), anchor(parent, &l.to_cols, d));
        let (parent_right, child_left) = if a == b {
            (true, false)
        } else if child.x >= parent.x + parent.w + 2 {
            (true, true)
        } else if child.x + child.w + 2 <= parent.x {
            (false, false)
        } else {
            (true, false)
        };
        let start = if parent_right { (parent.x + parent.w, py) } else { (parent.x - 1, py) };
        let goal = if child_left { (child.x - 1, cy) } else { (child.x + child.w, cy) };
        if start == goal {
            routes.unrouted.push(li);
            continue;
        }
        jobs.push(Job {
            link: li,
            start,
            goal,
            out: if parent_right { RIGHT } else { LEFT },
            into: if child_left { RIGHT } else { LEFT },
            parent_right,
            child_left,
        });
    }
    jobs.sort_by_key(|j| ((j.start.0 - j.goal.0).abs() + (j.start.1 - j.goal.1).abs(), j.link));

    let mut used_h = vec![false; gw * gh];
    let mut used_v = vec![false; gw * gh];
    let step = |dir: usize| -> (i32, i32) {
        match dir {
            UP => (0, -1),
            DOWN => (0, 1),
            LEFT => (-1, 0),
            _ => (1, 0),
        }
    };
    for job in jobs {
        let (Some(s), Some(g)) = (cell(job.start.0, job.start.1), cell(job.goal.0, job.goal.1)) else {
            routes.unrouted.push(job.link);
            continue;
        };
        if blocked[s] || blocked[g] {
            routes.unrouted.push(job.link);
            continue;
        }
        let n = gw * gh * 4;
        let mut best = vec![u32::MAX; n];
        let mut from = vec![usize::MAX; n];
        let mut heap = std::collections::BinaryHeap::new();
        let goal_xy = (job.goal.0 - x0, job.goal.1 - y0);
        let h = |i: usize| -> u32 {
            let (x, y) = ((i % gw) as i32, (i / gw) as i32);
            ((x - goal_xy.0).abs() + (y - goal_xy.1).abs()) as u32
        };
        let first = s * 4 + job.out;
        best[first] = 0;
        heap.push(std::cmp::Reverse((h(s), 0u32, first)));
        let target = g * 4 + job.into;
        let mut found = false;
        let mut expanded = 0usize;
        while let Some(std::cmp::Reverse((_, cost, state))) = heap.pop() {
            if cost > best[state] {
                continue;
            }
            if state == target {
                found = true;
                break;
            }
            expanded += 1;
            if expanded > 300_000 {
                break;
            }
            let (c, dir) = (state / 4, state % 4);
            let (cx, cy) = ((c % gw) as i32, (c / gw) as i32);
            for nd in [UP, DOWN, LEFT, RIGHT] {
                // never straight back
                if (dir == UP && nd == DOWN) || (dir == DOWN && nd == UP) || (dir == LEFT && nd == RIGHT) || (dir == RIGHT && nd == LEFT) {
                    continue;
                }
                let (dx, dy) = step(nd);
                let (nx, ny) = (cx + dx, cy + dy);
                if nx < 0 || ny < 0 || nx as usize >= gw || ny as usize >= gh {
                    continue;
                }
                let ni = ny as usize * gw + nx as usize;
                if blocked[ni] {
                    continue;
                }
                let horizontal = nd == LEFT || nd == RIGHT;
                let mut add = 1;
                if nd != dir {
                    add += 4;
                }
                if near[ni] {
                    add += 2;
                }
                if horizontal && used_h[ni] || !horizontal && used_v[ni] {
                    add += 6; // running along another line looks like one line
                } else if horizontal && used_v[ni] || !horizontal && used_h[ni] {
                    add += 3; // crossing one
                }
                let ns = ni * 4 + nd;
                let nc = cost + add;
                if nc < best[ns] {
                    best[ns] = nc;
                    from[ns] = state;
                    heap.push(std::cmp::Reverse((nc + h(ni), nc, ns)));
                }
            }
        }
        if !found {
            routes.unrouted.push(job.link);
            continue;
        }
        let mut cells: Vec<usize> = Vec::new();
        let mut st = target;
        loop {
            cells.push(st / 4);
            if from[st] == usize::MAX {
                break;
            }
            st = from[st];
        }
        cells.reverse();
        let xy = |c: usize| ((c % gw) as i32 + x0, (c / gw) as i32 + y0);
        for w in cells.windows(2) {
            let ((ax, ay), (bx, by)) = (xy(w[0]), xy(w[1]));
            let (ci, cj) = (w[0], w[1]);
            if ay == by {
                used_h[ci] = true;
                used_h[cj] = true;
            } else {
                used_v[ci] = true;
                used_v[cj] = true;
            }
            let _ = (ax, bx);
        }
        // only the corners
        let pts: Vec<(i32, i32)> = cells.iter().map(|&c| xy(c)).collect();
        let mut points = vec![pts[0]];
        for i in 1..pts.len().saturating_sub(1) {
            let (p, q, r) = (pts[i - 1], pts[i], pts[i + 1]);
            if (q.0 - p.0, q.1 - p.1) != (r.0 - q.0, r.1 - q.1) {
                points.push(q);
            }
        }
        points.push(*pts.last().unwrap());
        if points.len() == 1 {
            points.push(points[0]);
        }
        routes.paths.push(Path { link: job.link, points, parent_right: job.parent_right, child_left: job.child_left });
    }
    routes.paths.sort_by_key(|p| p.link);
    routes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str, cols: &[(&str, bool, bool)]) -> ErTable {
        ErTable {
            name: name.into(),
            view: false,
            columns: cols.iter().map(|(n, pk, fk)| ErColumn { name: (*n).into(), data_type: "int".into(), pk: *pk, fk: *fk }).collect(),
        }
    }

    fn link(from: &str, col: &str, to: &str) -> ErLink {
        ErLink { from: from.into(), from_cols: vec![col.into()], to: to.into(), to_cols: vec!["id".into()] }
    }

    fn shop() -> Diagram {
        Diagram {
            tables: vec![
                table("clientes", &[("id", true, false), ("nombre", false, false)]),
                table("pedidos", &[("id", true, false), ("cliente_id", false, true), ("total", false, false)]),
                table("items", &[("id", true, false), ("pedido_id", false, true), ("producto_id", false, true)]),
                table("productos", &[("id", true, false), ("nombre", false, false)]),
                table("notas", &[("id", true, false)]),
            ],
            links: vec![link("pedidos", "cliente_id", "clientes"), link("items", "pedido_id", "pedidos"), link("items", "producto_id", "productos")],
        }
        .tidy()
    }

    fn overlap(a: &Boxed, b: &Boxed) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn what_is_pointed_at_goes_left_of_what_points() {
        let d = shop();
        let l = layout(&d, Detail::Columns);
        let x = |n: &str| l.of(d.index(n).unwrap()).unwrap().x;
        assert!(x("clientes") < x("pedidos"));
        assert!(x("pedidos") < x("items"));
        assert!(x("productos") < x("items"));
    }

    #[test]
    fn boxes_never_overlap_at_any_detail() {
        let d = shop();
        for detail in [Detail::Names, Detail::Keys, Detail::Columns] {
            let l = layout(&d, detail);
            assert_eq!(l.boxes.len(), d.tables.len());
            for (i, a) in l.boxes.iter().enumerate() {
                for b in &l.boxes[i + 1..] {
                    assert!(!overlap(a, b), "{} and {} overlap at {detail:?}", d.tables[a.table].name, d.tables[b.table].name);
                }
            }
        }
    }

    #[test]
    fn lines_run_from_the_key_to_what_it_points_at_and_stay_out_of_boxes() {
        let d = shop();
        let l = layout(&d, Detail::Columns);
        let r = route(&d, &l.boxes);
        assert_eq!(r.paths.len(), 3);
        for p in &r.paths {
            let link = &d.links[p.link];
            let (from, to) = (l.of(d.index(&link.from).unwrap()).unwrap(), l.of(d.index(&link.to).unwrap()).unwrap());
            assert_eq!(p.points.first().unwrap().0, to.x + to.w, "starts at the right edge of what it points at");
            assert_eq!(p.points.last().unwrap().0, from.x - 1, "ends at the left edge of the table with the key");
            for ((cx, cy), _) in p.cells() {
                assert!(l.at(cx, cy).is_none(), "{} -> {} crosses a box at ({cx},{cy})", link.from, link.to);
            }
        }
        // the key sits on the row of its column
        let items = l.of(d.index("items").unwrap()).unwrap();
        let row = d.tables[items.table].columns.iter().position(|c| c.name == "pedido_id").unwrap();
        let p = r.paths.iter().find(|p| d.links[p.link].from_cols == ["pedido_id"]).unwrap();
        assert_eq!(p.points.last().unwrap().1, items.y + 1 + row as i32);
    }

    #[test]
    fn a_line_that_skips_a_column_goes_around_what_is_in_between() {
        let mut d = shop();
        d.links.push(link("items", "cliente_id", "clientes"));
        let l = layout(&d, Detail::Columns);
        let r = route(&d, &l.boxes);
        for p in &r.paths {
            for ((cx, cy), _) in p.cells() {
                assert!(l.at(cx, cy).is_none());
            }
        }
        assert_eq!(r.paths.len(), 4);
    }

    #[test]
    fn tables_with_no_relations_wait_below() {
        let d = shop();
        let l = layout(&d, Detail::Columns);
        let notas = l.of(d.index("notas").unwrap()).unwrap();
        let others = l.boxes.iter().filter(|b| b.table != notas.table).map(|b| b.y + b.h).max().unwrap();
        assert!(notas.y >= others);
    }

    #[test]
    fn a_loop_and_a_self_reference_still_lay_out() {
        let d = Diagram {
            tables: vec![table("a", &[("id", true, false), ("b_id", false, true)]), table("b", &[("id", true, false), ("a_id", false, true), ("padre", false, true)])],
            links: vec![link("a", "b_id", "b"), link("b", "a_id", "a"), link("b", "padre", "b")],
        };
        let l = layout(&d, Detail::Columns);
        let r = route(&d, &l.boxes);
        assert_eq!(l.boxes.len(), 2);
        assert_eq!(r.paths.len(), 3, "a loop and a self reference are lines too: {:?}", r.unrouted);
        for p in &r.paths {
            for ((cx, cy), _) in p.cells() {
                assert!(l.at(cx, cy).is_none());
            }
        }
    }

    #[test]
    fn links_to_tables_that_are_not_here_are_dropped() {
        let d = Diagram { tables: vec![table("a", &[("id", true, false)])], links: vec![link("a", "x", "otro_esquema")] }.tidy();
        assert!(d.links.is_empty());
        assert_eq!(layout(&d, Detail::Names).boxes.len(), 1);
    }

    #[test]
    fn a_long_table_shows_its_keys_and_says_how_many_it_hides() {
        let mut cols: Vec<(String, bool, bool)> = (0..30).map(|i| (format!("c{i}"), false, false)).collect();
        cols[25].2 = true;
        let t = ErTable {
            name: "ancha".into(),
            view: false,
            columns: cols.iter().map(|(n, pk, fk)| ErColumn { name: n.clone(), data_type: "int".into(), pk: *pk, fk: *fk }).collect(),
        };
        let l = layout(&Diagram { tables: vec![t], links: vec![] }, Detail::Columns);
        let b = &l.boxes[0];
        assert_eq!(b.rows.len(), MAX_ROWS);
        assert_eq!(b.rows.last(), Some(&None));
        assert!(b.rows.contains(&Some(25)), "the foreign key is kept");
        assert_eq!(b.more, 30 - (MAX_ROWS - 1));
    }

    #[test]
    fn neighbors_follow_the_direction() {
        let d = shop();
        let l = layout(&d, Detail::Columns);
        let (c, p) = (d.index("clientes").unwrap(), d.index("pedidos").unwrap());
        assert_eq!(l.neighbor(c, 1, 0), Some(p));
        assert_eq!(l.neighbor(p, -1, 0), Some(c));
        assert_eq!(l.neighbor(c, -1, 0), None);
    }

    #[test]
    fn strokes_join() {
        assert_eq!(stroke(UP | DOWN), '│');
        assert_eq!(stroke(LEFT | RIGHT), '─');
        assert_eq!(stroke(UP | RIGHT), '╰');
        assert_eq!(stroke(UP | DOWN | RIGHT | LEFT), '┼');
        let p = Path { link: 0, points: vec![(0, 0), (3, 0), (3, 2)], parent_right: true, child_left: true };
        let cells = p.cells();
        assert_eq!(cells.first(), Some(&((0, 0), RIGHT)));
        assert!(cells.contains(&((3, 0), LEFT | DOWN)));
        assert!(cells.contains(&((3, 2), UP)));
    }

    #[test]
    fn an_empty_schema_has_an_empty_layout() {
        assert!(layout(&Diagram::default(), Detail::Columns).boxes.is_empty());
    }
}
