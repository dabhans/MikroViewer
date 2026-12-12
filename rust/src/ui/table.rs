// Grid table with sortable columns, only the visible rows drawn, row selection and a right-click
// menu per cell. Cells are painted directly (no widgets per cell), so large tables stay cheap.

use std::borrow::Cow;
use std::cmp::Ordering;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{pos2, vec2, Align2, Color32, FontId, Painter, Rect, Sense, Shape, Stroke, Ui};

use super::theme::{bold, regular, Palette, FONT_SIZE};
use crate::types::TrafficPoint;

pub const ROW_H: f32 = 25.0;
const HEAD_H: f32 = 26.0;
const PAD: f32 = 8.0;

/// What a cell shows. Borrowing from the row keeps building cells allocation-free.
pub enum Cell<'r> {
    Empty,
    Text(Cow<'r, str>),
    Muted(Cow<'r, str>),
    Colored(Cow<'r, str>, Color32),
    Bold(Cow<'r, str>, Color32),
    /// Main text with a muted note after it (a device name after its IP).
    Sub(Cow<'r, str>, Cow<'r, str>),
    /// Solid chip (protocol).
    Tag(Cow<'r, str>, Color32),
    /// Square marker and bold coloured text (Accept, Drop …).
    Action(Cow<'r, str>, Color32),
    /// Round marker and text (System Log level); bold when the flag is set.
    Level(Cow<'r, str>, Color32, Color32, bool),
    /// Status dot and text.
    Dot(Cow<'r, str>, Color32),
    Link(Cow<'r, str>),
    /// Two-line traffic graph (rx, tx).
    Spark(&'r [TrafficPoint]),
}

impl<'r> Cell<'r> {
    pub fn text(s: impl Into<Cow<'r, str>>) -> Self {
        Cell::Text(s.into())
    }
    pub fn muted(s: impl Into<Cow<'r, str>>) -> Self {
        Cell::Muted(s.into())
    }
    /// Text, or a muted dash when there is none.
    pub fn opt(s: Option<&'r str>) -> Self {
        match s {
            Some(v) if !v.is_empty() => Cell::Text(Cow::Borrowed(v)),
            _ => Cell::Empty,
        }
    }
    /// The text "Copy" offers.
    pub fn plain(&self) -> String {
        match self {
            Cell::Empty | Cell::Spark(_) => String::new(),
            Cell::Text(s) | Cell::Muted(s) | Cell::Colored(s, _) | Cell::Bold(s, _) | Cell::Tag(s, _) | Cell::Action(s, _) | Cell::Level(s, ..) | Cell::Dot(s, _) | Cell::Link(s) => s.to_string(),
            Cell::Sub(a, b) => format!("{a} {b}"),
        }
    }
}

#[derive(Clone, PartialEq, PartialOrd)]
pub enum SortKey {
    Num(f64),
    Str(String),
}

impl SortKey {
    fn cmp(&self, other: &SortKey) -> Ordering {
        match (self, other) {
            (SortKey::Num(a), SortKey::Num(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (SortKey::Str(a), SortKey::Str(b)) => a.cmp(b),
            (SortKey::Num(_), SortKey::Str(_)) => Ordering::Less,
            (SortKey::Str(_), SortKey::Num(_)) => Ordering::Greater,
        }
    }
}

type CellFn<'a, T> = Box<dyn for<'r> Fn(&'r T) -> Cell<'r> + 'a>;

pub struct Column<'a, T> {
    pub key: &'static str,
    pub header: &'static str,
    /// Minimum width; wider tables give every column extra in proportion to width × grow.
    pub width: f32,
    pub grow: f32,
    pub cell: CellFn<'a, T>,
    pub sort: Option<Box<dyn Fn(&T) -> SortKey + 'a>>,
    /// First click sorts descending (traffic, times).
    pub sort_desc: bool,
    pub copy: Option<Box<dyn Fn(&T) -> Vec<String> + 'a>>,
    pub tooltip: Option<&'static str>,
}

impl<'a, T> Column<'a, T> {
    pub fn new(key: &'static str, header: &'static str, width: f32, cell: impl for<'r> Fn(&'r T) -> Cell<'r> + 'a) -> Self {
        Column { key, header, width, grow: 1.0, cell: Box::new(cell), sort: None, sort_desc: false, copy: None, tooltip: None }
    }
    pub fn grow(mut self, g: f32) -> Self {
        self.grow = g;
        self
    }
    pub fn sort_num(mut self, f: impl Fn(&T) -> f64 + 'a) -> Self {
        self.sort = Some(Box::new(move |r| SortKey::Num(f(r))));
        self
    }
    pub fn sort_str(mut self, f: impl Fn(&T) -> String + 'a) -> Self {
        self.sort = Some(Box::new(move |r| SortKey::Str(f(r))));
        self
    }
    pub fn desc(mut self) -> Self {
        self.sort_desc = true;
        self
    }
    pub fn copy(mut self, f: impl Fn(&T) -> Vec<String> + 'a) -> Self {
        self.copy = Some(Box::new(f));
        self
    }
    pub fn tooltip(mut self, t: &'static str) -> Self {
        self.tooltip = Some(t);
        self
    }
}

#[derive(Default)]
pub struct TableState {
    pub sort: Option<(&'static str, bool)>,
    order: Vec<usize>,
    order_for: Option<(u64, usize, Option<(&'static str, bool)>)>,
    pub selected: Option<String>,
    menu_col: usize,
    scroll_top: bool,
    pub at_top: bool,
}

impl TableState {
    pub fn sorted_by(key: &'static str, desc: bool) -> Self {
        TableState { sort: Some((key, desc)), at_top: true, ..Default::default() }
    }
    pub fn scroll_to_top(&mut self) {
        self.scroll_top = true;
    }
    /// Forget the cached order (call when the rows change without a new version number).
    pub fn invalidate(&mut self) {
        self.order_for = None;
    }
}

pub struct TableOutput {
    /// Index into the rows of a clicked row.
    pub clicked: Option<usize>,
    /// The column of the click.
    pub clicked_col: Option<&'static str>,
}

/// A right-click menu for a cell: (ui, row, column key). None: the default Copy menu.
pub type MenuFn<'m, T> = &'m mut dyn FnMut(&mut Ui, &T, &'static str);

pub struct Table<'a, 'c, T> {
    pub id: &'static str,
    pub rows: &'a [T],
    pub columns: &'c [Column<'c, T>],
    /// Changes whenever the rows change; the sorted order is kept until it does.
    pub version: u64,
    pub row_key: &'c dyn Fn(&T) -> String,
    pub empty: &'static str,
    pub clickable: bool,
}

fn widths<T>(cols: &[Column<'_, T>], avail: f32) -> Vec<f32> {
    let min: f32 = cols.iter().map(|c| c.width).sum();
    let weight: f32 = cols.iter().map(|c| c.width * c.grow).sum();
    let extra = (avail - min).max(0.0);
    cols.iter().map(|c| c.width + if weight > 0.0 { extra * c.width * c.grow / weight } else { 0.0 }).collect()
}

fn galley(painter: &Painter, text: &str, font: FontId, color: Color32, max_w: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = TextWrapping { max_width: max_w.max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    painter.layout_job(job)
}

/// Draws text left-aligned and vertically centred in `rect`, cut with … when too long; returns its width.
pub fn paint_text(painter: &Painter, rect: Rect, text: &str, font: FontId, color: Color32) -> f32 {
    if text.is_empty() || rect.width() <= 2.0 {
        return 0.0;
    }
    let g = galley(painter, text, font, color, rect.width());
    let w = g.size().x;
    painter.galley(pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, color);
    w
}

pub fn paint_cell(painter: &Painter, p: &Palette, rect: Rect, cell: &Cell<'_>) {
    let f = regular(FONT_SIZE);
    match cell {
        Cell::Empty => {}
        Cell::Text(s) => {
            paint_text(painter, rect, s, f, p.text);
        }
        Cell::Muted(s) => {
            paint_text(painter, rect, s, f, p.muted);
        }
        Cell::Colored(s, c) => {
            paint_text(painter, rect, s, f, *c);
        }
        Cell::Bold(s, c) => {
            paint_text(painter, rect, s, bold(FONT_SIZE), *c);
        }
        Cell::Link(s) => {
            paint_text(painter, rect, s, f, p.accent);
        }
        Cell::Sub(a, b) => {
            let w = paint_text(painter, rect, a, f.clone(), p.text);
            if w > 0.0 {
                let r = Rect::from_min_max(pos2(rect.left() + w + 6.0, rect.top()), rect.max);
                paint_text(painter, r, b, f, p.muted);
            }
        }
        Cell::Tag(s, c) => {
            let font = bold(10.5);
            let g = galley(painter, s, font, Color32::WHITE, rect.width() - 10.0);
            let w = (g.size().x + 10.0).max(34.0).min(rect.width());
            let chip = Rect::from_min_size(pos2(rect.left(), rect.center().y - 8.0), vec2(w, 16.0));
            painter.rect_filled(chip, 2.0, *c);
            painter.galley(pos2(chip.center().x - g.size().x / 2.0, chip.center().y - g.size().y / 2.0), g, Color32::WHITE);
        }
        Cell::Action(s, c) => {
            let sq = Rect::from_center_size(pos2(rect.left() + 4.5, rect.center().y), vec2(9.0, 9.0));
            painter.rect_filled(sq, 2.0, *c);
            let r = Rect::from_min_max(pos2(rect.left() + 14.0, rect.top()), rect.max);
            paint_text(painter, r, s, bold(FONT_SIZE), *c);
        }
        Cell::Level(s, marker, text, strong) => {
            painter.circle_filled(pos2(rect.left() + 4.5, rect.center().y), 4.5, *marker);
            let r = Rect::from_min_max(pos2(rect.left() + 14.0, rect.top()), rect.max);
            paint_text(painter, r, s, if *strong { bold(FONT_SIZE) } else { f }, *text);
        }
        Cell::Dot(s, c) => {
            painter.circle_filled(pos2(rect.left() + 4.0, rect.center().y), 4.0, *c);
            let r = Rect::from_min_max(pos2(rect.left() + 14.0, rect.top()), rect.max);
            paint_text(painter, r, s, f, p.text);
        }
        Cell::Spark(points) => {
            let r = rect.shrink2(vec2(0.0, 3.5));
            spark(painter, r, points, p);
        }
    }
}

/// Small two-line traffic graph.
pub fn spark(painter: &Painter, r: Rect, points: &[TrafficPoint], p: &Palette) {
    if points.len() < 2 {
        return;
    }
    let max = points.iter().map(|q| q.rx.max(q.tx)).fold(1.0, f64::max);
    let step = r.width() / (points.len() - 1) as f32;
    for (get, color) in [(&(|q: &TrafficPoint| q.rx) as &dyn Fn(&TrafficPoint) -> f64, p.rx), (&|q: &TrafficPoint| q.tx, p.tx)] {
        let pts: Vec<egui::Pos2> = points.iter().enumerate().map(|(i, q)| pos2(r.left() + i as f32 * step, r.bottom() - (get(q).min(max) / max) as f32 * r.height())).collect();
        painter.add(Shape::line(pts, Stroke::new(1.2, color)));
    }
}

fn triangle(painter: &Painter, c: egui::Pos2, down: bool, color: Color32) {
    let (a, b, d) = if down { (pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0), pos2(c.x, c.y + 2.5)) } else { (pos2(c.x - 3.5, c.y + 2.0), pos2(c.x + 3.5, c.y + 2.0), pos2(c.x, c.y - 2.5)) };
    painter.add(Shape::convex_polygon(vec![a, b, d], color, Stroke::NONE));
}

/// "Copy …" items for a cell and "Copy row" (tab separated, pastes into a spreadsheet).
pub fn copy_items<T>(ui: &mut Ui, cols: &[Column<'_, T>], row: &T, key: &str) {
    let values = |c: &Column<'_, T>| -> Vec<String> {
        let raw = match &c.copy {
            Some(f) => f(row),
            None => vec![(c.cell)(row).plain()],
        };
        let mut out: Vec<String> = Vec::new();
        for v in raw.into_iter().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            if !out.contains(&v) {
                out.push(v);
            }
        }
        out
    };
    let mut any = false;
    if let Some(c) = cols.iter().find(|c| c.key == key) {
        for v in values(c) {
            let shown = if v.chars().count() > 48 { format!("{}…", v.chars().take(47).collect::<String>()) } else { v.clone() };
            if ui.button(format!("Copy \"{shown}\"")).clicked() {
                ui.ctx().copy_text(v);
                ui.close();
            }
            any = true;
        }
    }
    if any {
        ui.separator();
    }
    if ui.button("Copy row").clicked() {
        let line = cols.iter().map(|c| values(c).into_iter().next().unwrap_or_default()).collect::<Vec<_>>().join("\t");
        ui.ctx().copy_text(line);
        ui.close();
    }
}

impl<T> Table<'_, '_, T> {
    pub fn show(self, ui: &mut Ui, p: &Palette, state: &mut TableState, mut menu: Option<MenuFn<'_, T>>) -> TableOutput {
        let cols = self.columns;
        let rows = self.rows;

        // Sorted order, kept until the rows or the sort change.
        let key = (self.version, rows.len(), state.sort);
        if state.order_for != Some(key) {
            let mut order: Vec<usize> = (0..rows.len()).collect();
            if let Some((sk, desc)) = state.sort {
                if let Some(f) = cols.iter().find(|c| c.key == sk).and_then(|c| c.sort.as_ref()) {
                    let keys: Vec<SortKey> = rows.iter().map(|r| f(r)).collect();
                    order.sort_by(|&a, &b| {
                        let o = keys[a].cmp(&keys[b]);
                        if desc { o.reverse() } else { o }
                    });
                }
            }
            state.order = order;
            state.order_for = Some(key);
        }

        let mut out = TableOutput { clicked: None, clicked_col: None };
        let outer = egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.border));
        outer.show(ui, |ui| {
            let avail = ui.available_width();
            let min_w: f32 = cols.iter().map(|c| c.width).sum();
            egui::ScrollArea::horizontal().id_salt((self.id, "h")).auto_shrink([false, false]).show(ui, |ui| {
                let total_w = avail.max(min_w);
                let ws = widths(cols, total_w);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // Header
                let (head, _) = ui.allocate_exact_size(vec2(total_w, HEAD_H), Sense::hover());
                let painter = ui.painter_at(head);
                painter.rect_filled(head, 0.0, p.panel_head);
                let mut x = head.left();
                for (i, c) in cols.iter().enumerate() {
                    let r = Rect::from_min_size(pos2(x, head.top()), vec2(ws[i], HEAD_H));
                    let resp = ui.interact(r, ui.scope_id().with((self.id, "th", i)), if c.sort.is_some() { Sense::click() } else { Sense::hover() });
                    if c.sort.is_some() && resp.hovered() {
                        painter.rect_filled(r, 0.0, p.th_hover);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let tw = paint_text(&painter, r.shrink2(vec2(PAD, 0.0)), c.header, bold(FONT_SIZE), p.text2);
                    if let Some((sk, desc)) = state.sort {
                        if sk == c.key {
                            triangle(&painter, pos2(r.left() + PAD + tw + 8.0, r.center().y), desc, p.text2);
                        }
                    }
                    painter.vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, p.grid));
                    if resp.clicked() {
                        state.sort = Some(match state.sort {
                            Some((k, d)) if k == c.key => (k, !d),
                            _ => (c.key, c.sort_desc),
                        });
                    }
                    if let Some(t) = c.tooltip {
                        resp.on_hover_text(t);
                    }
                    x += ws[i];
                }
                painter.hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, p.border));

                if rows.is_empty() {
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(egui::RichText::new(self.empty).color(p.muted));
                    });
                    ui.allocate_space(ui.available_size());
                    return;
                }

                let mut sa = egui::ScrollArea::vertical().id_salt((self.id, "v")).auto_shrink([false, false]);
                if state.scroll_top {
                    sa = sa.vertical_scroll_offset(0.0);
                    state.scroll_top = false;
                }
                let res = sa.show_rows(ui, ROW_H, rows.len(), |ui, range| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    for vis in range {
                        let idx = state.order[vis];
                        let row = &rows[idx];
                        let (rect, _) = ui.allocate_exact_size(vec2(total_w, ROW_H), Sense::hover());
                        let resp = ui.interact(rect, ui.scope_id().with((self.id, "row", vis)), Sense::click());
                        let key = (self.row_key)(row);
                        let selected = state.selected.as_deref() == Some(key.as_str());
                        let bg = if selected {
                            p.row_selected
                        } else if resp.hovered() || resp.context_menu_opened() {
                            p.row_hover
                        } else if vis % 2 == 1 {
                            p.row_alt
                        } else {
                            p.row
                        };
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, 0.0, bg);
                        let mut x = rect.left();
                        for (i, c) in cols.iter().enumerate() {
                            let r = Rect::from_min_size(pos2(x, rect.top()), vec2(ws[i], ROW_H));
                            let cell = (c.cell)(row);
                            paint_cell(&painter.with_clip_rect(r.intersect(painter.clip_rect())), p, r.shrink2(vec2(PAD, 0.0)), &cell);
                            painter.vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, p.grid));
                            x += ws[i];
                        }
                        painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.grid));
                        if self.clickable && resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let col_at = |x0: f32| -> usize {
                            let mut x = rect.left();
                            for (i, w) in ws.iter().enumerate() {
                                if x0 < x + w {
                                    return i;
                                }
                                x += w;
                            }
                            cols.len() - 1
                        };
                        if resp.clicked() {
                            out.clicked = Some(idx);
                            out.clicked_col = resp.interact_pointer_pos().map(|pos| cols[col_at(pos.x)].key);
                        }
                        if resp.secondary_clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                state.menu_col = col_at(pos.x);
                            }
                        }
                        let col_key = cols[state.menu_col.min(cols.len() - 1)].key;
                        resp.context_menu(|ui| {
                            ui.set_min_width(160.0);
                            match menu.as_mut() {
                                Some(m) => m(ui, row, col_key),
                                None => copy_items(ui, cols, row, col_key),
                            }
                        });
                    }
                });
                state.at_top = res.state.clamped_offset().y < ROW_H;
            });
        });
        out
    }
}

/// Centered "no data" text for charts and empty pages.
pub fn empty_text(painter: &Painter, rect: Rect, text: &str, color: Color32) {
    painter.text(rect.center(), Align2::CENTER_CENTER, text, regular(FONT_SIZE), color);
}
