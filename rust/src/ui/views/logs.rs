// Logs: stored sessions and firewall records, searched with the query language, with a timeline,
// live updates, CSV export and a details panel.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Color32, CursorIcon, Rect, RichText, Sense, Stroke, Ui};

use crate::backend::{Backend, Pending};
use crate::explain::explain_record;
use crate::format::{format_bytes, format_date_time, format_duration, format_log_time, format_number, format_time, ip_sort_key, is_today};
use crate::logs::query::{add_term, compile_query, filter_term, Pred, FIELDS};
use crate::services::{service_label, service_name};
use crate::settings::UiPrefs;
use crate::types::*;
use crate::ui::charts::{timeline, TimelineState};
use crate::ui::table::{copy_items, Cell, Column, Table, TableState};
use crate::ui::theme::{bold, regular, Palette};
use crate::ui::views::connections::{destination_cell, port_text, protocol_cell, service_cell, source_cell};
use crate::ui::views::firewall::FirewallDialog;
use crate::ui::widgets::{button, button_enabled, close_button, input, live_button, notice, primary, right_aligned, select_labeled, small_button, toggle, NoticeKind};

/// Newest records loaded into the grid; the count and timeline cover everything.
const LIMIT: usize = 10000;
const DETAILS_MIN: f32 = 120.0;

const RANGES: [(&str, &str, i64); 6] = [
    ("15m", "Last 15 minutes", 15 * 60_000),
    ("1h", "Last hour", 3_600_000),
    ("24h", "Last 24 hours", 24 * 3_600_000),
    ("7d", "Last 7 days", 7 * 24 * 3_600_000),
    ("30d", "Last 30 days", 30 * 24 * 3_600_000),
    ("all", "All", 0),
];

const QUERIES: [(&str, &str); 8] = [
    ("All records", ""),
    ("Sessions", "type:session"),
    ("Firewall", "type:firewall"),
    ("Blocked", "action:drop,reject"),
    ("Port forwards", "nat:dstnat"),
    ("Web", "service:http,https,quic"),
    ("DNS", "service:dns"),
    ("Large transfers", "bytes:>100M"),
];

pub fn action_color(a: LogAction, p: &Palette) -> Color32 {
    match a {
        LogAction::Accept => p.ok,
        LogAction::Drop | LogAction::Reject => p.err,
        LogAction::Nat => p.accent,
        LogAction::Log => p.text2,
    }
}

pub fn action_cell(a: LogAction, p: &Palette) -> Cell<'static> {
    Cell::Action(Cow::Borrowed(a.label()), action_color(a, p))
}

/// "≥ 4m" when MikroViewer didn't see the start or the end; None when that's all we know.
fn duration_text(e: &LogEntry) -> Option<String> {
    let d = e.duration_sec?;
    if e.approx && d < 1.0 {
        return None;
    }
    Some(format!("{}{}", if e.approx { "≥ " } else { "" }, format_duration(Some(d))))
}

fn with_port(ip: &str, port: Option<u32>) -> String {
    match port {
        Some(p) if !ip.is_empty() => format!("{ip}:{p}"),
        _ => String::new(),
    }
}

fn columns(p: &'static Palette) -> Vec<Column<'static, LogEntry>> {
    vec![
        Column::new("time", "Time", 100.0, |e: &LogEntry| Cell::text(format_log_time(e.t))).sort_num(|e| e.t as f64).desc().tooltip("When the session ended, or when the router logged the packet"),
        Column::new("action", "Action", 72.0, move |e: &LogEntry| action_cell(e.action, p)).sort_str(|e| e.action.as_str().into()),
        Column::new("type", "Type", 66.0, |e: &LogEntry| Cell::text(if e.kind == LogType::Session { "Session" } else { "Firewall" })).sort_str(|e| e.kind.as_str().into()),
        Column::new("src", "Source", 170.0, |e: &LogEntry| source_cell(e.src_name.as_deref(), &e.src))
            .sort_str(|e| e.src_name.as_ref().map(|n| n.to_lowercase()).unwrap_or_else(|| ip_sort_key(&e.src)))
            .copy(|e| vec![e.src.clone(), e.src_name.clone().unwrap_or_default(), with_port(&e.src, e.src_port), e.src_mac.clone().unwrap_or_default()]),
        Column::new("dst", "Destination", 190.0, |e: &LogEntry| destination_cell(e.dst_name.as_deref(), &e.dst, e.nat.as_ref()))
            .sort_str(|e| e.dst_name.as_ref().map(|n| n.to_lowercase()).unwrap_or_else(|| ip_sort_key(&e.dst)))
            .copy(|e| vec![e.dst.clone(), e.dst_name.clone().unwrap_or_default(), with_port(&e.dst, e.dst_port), e.nat.as_ref().map(|n| n.address.clone()).unwrap_or_default()]),
        Column::new("proto", "Protocol", 64.0, |e: &LogEntry| if e.protocol.is_empty() { Cell::Empty } else { protocol_cell(&e.protocol) }).sort_str(|e| e.protocol.clone()),
        Column::new("dstPort", "Dst Port", 62.0, |e: &LogEntry| port_text(e.dst_port)).sort_num(|e| e.dst_port.map(|p| p as f64).unwrap_or(-1.0)),
        Column::new("service", "Service", 76.0, |e: &LogEntry| service_cell(&e.protocol, e.dst_port)).sort_str(|e| service_name(&e.protocol, e.dst_port).unwrap_or("~").into()),
        Column::new("rule", "Rule", 140.0, |e: &LogEntry| {
            let main = e.rule.as_deref().or(e.rule_number.as_deref());
            match (main, e.chain.as_deref()) {
                (Some(m), Some(c)) => Cell::Sub(Cow::Borrowed(m), Cow::Borrowed(c)),
                (Some(m), None) => Cell::text(m),
                (None, c) => Cell::opt(c),
            }
        })
        .sort_str(|e| e.rule.clone().or(e.chain.clone()).unwrap_or("~".into()).to_lowercase())
        .copy(|e| [&e.rule, &e.rule_number, &e.chain, &e.prefix].iter().filter_map(|v| (*v).clone()).collect()),
        Column::new("duration", "Duration", 72.0, move |e: &LogEntry| {
            if e.kind != LogType::Session {
                return Cell::Empty;
            }
            match duration_text(e) {
                Some(t) => Cell::text(t),
                None => Cell::Muted(Cow::Borrowed("Unknown")),
            }
        })
        .sort_num(|e| e.duration_sec.unwrap_or(-1.0))
        .desc(),
        Column::new("bytes", "Bytes", 72.0, |e: &LogEntry| {
            if e.tx_bytes.is_some() || e.rx_bytes.is_some() { Cell::text(format_bytes(e.rx_bytes.unwrap_or(0.0) + e.tx_bytes.unwrap_or(0.0))) } else { Cell::Empty }
        })
        .sort_num(|e| e.rx_bytes.unwrap_or(0.0) + e.tx_bytes.unwrap_or(0.0))
        .desc(),
    ]
}

/// The query term a grid cell stands for, used by "Filter" and "Exclude" in the right-click menu.
fn filter_for(e: &LogEntry, key: &str) -> Option<(String, String)> {
    match key {
        "action" => Some((format!("Action is {}", e.action.label()), filter_term("action", e.action.as_str()))),
        "type" => Some((format!("Type is {}", e.kind.as_str()), filter_term("type", e.kind.as_str()))),
        "src" if !e.src.is_empty() => Some((format!("Source is {}", e.src), filter_term("src", &e.src))),
        "dst" if !e.dst.is_empty() => Some((format!("Destination is {}", e.dst), filter_term("dst", &e.dst))),
        "proto" if !e.protocol.is_empty() => Some((format!("Protocol is {}", e.protocol.to_uppercase()), filter_term("proto", &e.protocol))),
        "dstPort" => e.dst_port.map(|p| (format!("Destination port is {p}"), filter_term("port", &p.to_string()))),
        "service" => service_name(&e.protocol, e.dst_port).map(|s| (format!("Service is {s}"), filter_term("service", &s.to_lowercase()))),
        "rule" => {
            if let Some(r) = &e.rule {
                Some((format!("Rule is {r}"), filter_term("rule", r)))
            } else {
                e.chain.as_ref().map(|c| (format!("Chain is {c}"), filter_term("chain", c)))
            }
        }
        _ => None,
    }
}

fn merge_live(prev: &mut LogQueryResult, added: Vec<LogEntry>, pred: &Pred) {
    let mut present: HashSet<i64> = prev.entries.iter().map(|e| e.id).collect();
    let mut fresh: Vec<LogEntry> = Vec::new();
    for e in added {
        if present.contains(&e.id) || e.t < prev.from || !pred(&e) {
            continue;
        }
        present.insert(e.id);
        fresh.push(e);
    }
    if fresh.is_empty() {
        return;
    }
    // Newest first – a long session that just ended can have ended before a record already shown.
    fresh.sort_by(|a, b| b.t.cmp(&a.t).then(b.id.cmp(&a.id)));
    let h = &mut prev.histogram;
    for e in &fresh {
        if h.bucket_ms <= 0 {
            break;
        }
        let i = (e.t - h.from).div_euclid(h.bucket_ms);
        if i < 0 {
            continue;
        }
        let i = i as usize;
        while h.counts.len() <= i {
            h.counts.push(0);
            h.blocked.push(0);
        }
        h.counts[i] += 1;
        if e.action.blocked() {
            h.blocked[i] += 1;
        }
    }
    prev.total += fresh.len();
    prev.to = prev.to.max(now_ms());
    fresh.append(&mut prev.entries);
    fresh.truncate(LIMIT);
    prev.entries = fresh;
}

pub struct LogsView {
    router: String,
    input: String,
    query: String,
    range: String,
    custom: Option<(Millis, Millis)>,
    live: bool,
    result: Option<LogQueryResult>,
    /// Bumped whenever `result` changes, for the table's sort cache.
    result_version: u64,
    running: Option<Pending<LogQueryResult>>,
    last_run: Instant,
    error: Option<String>,
    selected: Option<i64>,
    help: bool,
    help_entered: bool,
    pending: Vec<LogEntry>,
    buffered: usize,
    cursor: i64,
    last_poll: Instant,
    notice: Option<(String, Instant)>,
    export: Option<Pending<Result<Option<PathBuf>, String>>>,
    fw: Option<FirewallLogStatus>,
    fw_loading: Option<Pending<FirewallLogStatus>>,
    fw_checked: bool,
    fw_dialog: Option<FirewallDialog>,
    details_h: f32,
    table: TableState,
    timeline: TimelineState,
    compiled: Option<Pred>,
    input_error: Option<String>,
    input_checked: String,
    /// Width of the toolbar after the query box, measured last frame.
    right_w: f32,
}

impl LogsView {
    pub fn new(router: &str, prefs: &UiPrefs) -> Self {
        let range = prefs.logs_range.clone().filter(|r| RANGES.iter().any(|x| x.0 == r)).unwrap_or("1h".into());
        LogsView {
            router: router.to_string(),
            input: prefs.logs_query.clone(),
            query: prefs.logs_query.clone(),
            range,
            custom: None,
            live: true,
            result: None,
            result_version: 0,
            running: None,
            last_run: Instant::now(),
            error: None,
            selected: None,
            help: false,
            help_entered: false,
            pending: Vec::new(),
            buffered: 0,
            cursor: 0,
            last_poll: Instant::now(),
            notice: None,
            export: None,
            fw: None,
            fw_loading: None,
            fw_checked: false,
            fw_dialog: None,
            details_h: prefs.logs_details.unwrap_or(230.0).max(DETAILS_MIN),
            table: TableState::sorted_by("time", true),
            timeline: TimelineState::default(),
            compiled: compile_query(&prefs.logs_query).ok().map(|c| c.predicate),
            input_error: None,
            input_checked: "\u{0}".into(),
            right_w: 560.0,
        }
    }

    pub fn router(&self) -> &str {
        &self.router
    }

    /// Selects the newest record (for the screenshot tour).
    pub fn select_first(&mut self) {
        self.selected = self.result.as_ref().and_then(|r| r.entries.iter().find(|e| e.kind == LogType::Firewall).or(r.entries.first())).map(|e| e.id);
    }

    fn time_range(&self) -> (Millis, Millis) {
        if self.range == "custom" {
            if let Some(c) = self.custom {
                return c;
            }
        }
        let to = now_ms();
        let ms = RANGES.iter().find(|r| r.0 == self.range).map(|r| r.2).unwrap_or(3_600_000);
        (if ms > 0 { to - ms } else { 0 }, to)
    }

    fn is_live(&self) -> bool {
        self.live && self.range != "custom"
    }

    fn run(&mut self, b: &Backend) {
        let (from, to) = self.time_range();
        // Records added from here on arrive through the live feed; duplicates are skipped.
        self.cursor = b.log_last_id(&self.router);
        self.pending.clear();
        self.buffered = 0;
        self.running = Some(b.query_logs(&self.router, &self.query, from, to, LIMIT));
        self.last_run = Instant::now();
    }

    fn apply(&mut self, b: &Backend, q: String, prefs: &mut UiPrefs) {
        self.input = q.clone();
        prefs.logs_query = q.clone();
        self.compiled = compile_query(&q).ok().map(|c| c.predicate);
        self.query = q;
        self.selected = None;
        self.run(b);
    }

    fn apply_pending(&mut self) {
        let added = std::mem::take(&mut self.pending);
        self.buffered = 0;
        if let (Some(pred), Some(res)) = (&self.compiled, self.result.as_mut()) {
            if !added.is_empty() {
                merge_live(res, added, pred);
                self.result_version += 1;
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui, p: &'static Palette, b: &Backend, connected: bool, prefs: &mut UiPrefs) {
        let ctx = ui.ctx().clone();
        if self.result.is_none() && self.running.is_none() {
            self.run(b);
        }
        if let Some(r) = self.running.as_ref().and_then(|r| r.take()) {
            self.running = None;
            self.error = r.error.clone();
            self.result = Some(r);
            self.result_version += 1;
        }
        if !self.fw_checked && connected {
            // Checked once per visit: a router where no rule logs can't show blocked traffic.
            self.fw_checked = true;
            self.fw_loading = Some(b.firewall_status(&self.router));
        }
        if let Some(s) = self.fw_loading.as_ref().and_then(|f| f.take()) {
            self.fw = Some(s);
            self.fw_loading = None;
        }
        if let Some(r) = self.export.as_ref().and_then(|e| e.take()) {
            self.export = None;
            match r {
                Ok(Some(path)) => self.notice = Some((format!("Saved to {}", path.display()), Instant::now())),
                Ok(None) => {}
                Err(e) => self.error = Some(e),
            }
        }
        if self.notice.as_ref().is_some_and(|n| n.1.elapsed() > Duration::from_secs(6)) {
            self.notice = None;
        }
        if self.input_checked != self.input {
            self.input_error = compile_query(&self.input).err();
            self.input_checked = self.input.clone();
        }

        // Live: ended sessions and logged packets, held back while the user looks further down or at a record.
        let hold_back = !self.table.at_top || self.selected.is_some();
        if self.last_poll.elapsed() >= Duration::from_millis(500) {
            self.last_poll = Instant::now();
            let added = b.log_added_since(&self.router, self.cursor);
            if let Some(last) = added.last() {
                self.cursor = self.cursor.max(last.id);
            }
            if self.is_live() && self.compiled.is_some() && self.result.is_some() && !added.is_empty() {
                self.pending.extend(added);
                if hold_back {
                    let pred = self.compiled.as_ref().unwrap();
                    self.buffered = self.pending.iter().filter(|e| pred(e)).count();
                } else {
                    self.apply_pending();
                }
            }
            // A full refresh now and then keeps a relative range ("last hour") sliding.
            let every = if self.range == "15m" || self.range == "1h" { 30 } else { 300 };
            if self.is_live() && !hold_back && self.running.is_none() && self.last_run.elapsed() >= Duration::from_secs(every) {
                self.run(b);
            }
        }
        if !hold_back && !self.pending.is_empty() {
            self.apply_pending();
        }
        ctx.request_repaint_after(Duration::from_millis(500));

        // ---------- Toolbar ----------
        let mut apply: Option<String> = None;
        let mut help_btn = Rect::NOTHING;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Logs").font(bold(14.5)));
            let mut options: Vec<(String, String)> = RANGES.iter().map(|r| (r.0.to_string(), r.1.to_string())).collect();
            let label = if self.range == "custom" {
                let f = |t: Millis| if is_today(t) { format_time(t)[..5].to_string() } else { format_date_time(t)[5..16].to_string() };
                let l = self.custom.map(|(a, z)| format!("{} – {}", f(a), f(z))).unwrap_or_default();
                options.push(("custom".into(), l.clone()));
                l
            } else {
                options.iter().find(|o| o.0 == self.range).map(|o| o.1.clone()).unwrap_or_default()
            };
            if let Some(r) = select_labeled(ui, "range", &label, &self.range, &options, 150.0) {
                self.range = r.clone();
                self.custom = None;
                if r != "custom" {
                    prefs.logs_range = Some(r);
                }
                self.run(b);
            }
            // Room for the buttons after the query box (measured last frame).
            let qw = (ui.available_width() - self.right_w - 12.0).max(200.0);
            let resp = ui.scope(|ui| {
                ui.style_mut().override_font_id = Some(egui::FontId::monospace(12.0));
                input(ui, p, &mut self.input, "src:192.168.88.0/24 action:drop", qw, self.input_error.is_some())
            });
            let resp = resp.inner;
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && self.input_error.is_none() {
                apply = Some(self.input.clone());
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.input = self.query.clone();
            }
            let right_start = ui.cursor().left();
            if primary(ui, p, "Search", self.input_error.is_none()).clicked() {
                apply = Some(self.input.clone());
            }
            let h = toggle(ui, p, "?", self.help, true).on_hover_text("Query syntax");
            help_btn = h.rect;
            if h.clicked() {
                self.help = !self.help;
            }
            egui::ComboBox::from_id_salt("queries").selected_text("Queries").width(110.0).show_ui(ui, |ui| {
                for (label, q) in QUERIES {
                    if ui.selectable_label(false, label).clicked() {
                        apply = Some(q.to_string());
                    }
                }
            });
            let live_on = self.is_live();
            if live_button(ui, p, live_on, self.range != "custom").on_hover_text("Show new records as they arrive").clicked() {
                self.live = !self.live;
            }
            let has = self.result.as_ref().is_some_and(|r| r.total > 0);
            if button_enabled(ui, "Export CSV", has && self.export.is_none()).clicked() {
                let (from, to) = self.time_range();
                self.export = Some(b.export_logs(&self.router, &self.query, from, to));
            }
            if button(ui, "Firewall Logging").on_hover_text("Which firewall rules log, and whether the router's log arrives").clicked() {
                self.fw_dialog = Some(FirewallDialog::new(b, &self.router));
            }
            let used = ui.cursor().left() - right_start;
            if (used - self.right_w).abs() > 0.5 {
                self.right_w = used;
                ui.ctx().request_repaint();
            }
        });
        if let Some(q) = apply.take() {
            self.apply(b, q, prefs);
        }

        if self.help {
            self.query_help(ui, p, help_btn);
        }

        let nothing_logs = self.fw.as_ref().is_some_and(|s| s.connected && !s.rules.is_empty() && !s.rules.iter().any(|r| r.log && !r.disabled));
        if nothing_logs {
            let mut open = false;
            notice(ui, p, NoticeKind::Info, |ui| {
                ui.label("No firewall rule on this router has logging turned on, so blocked traffic can’t show up here – only sessions that were let through.");
                right_aligned(ui, |ui| {
                    if small_button(ui, "Show rules").clicked() {
                        open = true;
                    }
                });
            });
            if open {
                self.fw_dialog = Some(FirewallDialog::new(b, &self.router));
            }
        }

        // ---------- Status row ----------
        let entries_len = self.result.as_ref().map(|r| r.entries.len()).unwrap_or(0);
        let status = if self.running.is_some() {
            "Searching…".to_string()
        } else if let Some(r) = &self.result {
            let mut s = format!("{} records", format_number(r.total as f64));
            if r.total > entries_len {
                s.push_str(&format!(" · newest {} shown", format_number(entries_len as f64)));
            }
            s.push_str(&format!(" · {:.2} s", r.took_ms / 1000.0));
            s
        } else {
            String::new()
        };
        ui.horizontal(|ui| {
            ui.set_min_height(22.0);
            if let Some(e) = self.input_error.as_ref().or(self.error.as_ref()) {
                ui.label(RichText::new(e).color(p.err));
            }
            if self.buffered > 0 && small_button(ui, &format!("{} new", format_number(self.buffered as f64))).clicked() {
                self.selected = None;
                self.table.scroll_to_top();
                self.apply_pending();
            }
            right_aligned(ui, |ui| {
                ui.label(RichText::new(self.notice.as_ref().map(|n| n.0.clone()).unwrap_or(status)).color(p.muted));
            });
        });

        // ---------- Timeline, table, details ----------
        if let Some(h) = self.result.as_ref().map(|r| r.histogram.clone()).filter(|h| !h.counts.is_empty()) {
            if let Some((from, to)) = timeline(ui, p, &mut self.timeline, &h) {
                self.custom = Some((from, to.min(now_ms())));
                self.range = "custom".into();
                self.run(b);
            }
            ui.add_space(2.0);
        }

        let selected_entry = self.selected.and_then(|id| self.result.as_ref().and_then(|r| r.entries.iter().find(|e| e.id == id)).cloned());
        let avail = ui.available_height();
        let details_h = if selected_entry.is_some() { self.details_h.min((avail - 120.0).max(DETAILS_MIN)) } else { 0.0 };
        let table_h = if selected_entry.is_some() { avail - details_h - 8.0 } else { avail };

        let cols = columns(p);
        let empty_compiled = compile_query(&self.query).map(|c| c.empty).unwrap_or(false);
        let empty = if self.running.is_some() && self.result.is_none() {
            "Searching…"
        } else if empty_compiled {
            "No records in this period"
        } else {
            "No records match the query"
        };
        let entries: &[LogEntry] = self.result.as_ref().map(|r| r.entries.as_slice()).unwrap_or(&[]);
        self.table.selected = self.selected.map(|s| s.to_string());
        let mut menu_apply: Option<String> = None;
        let mut menu_select: Option<i64> = None;
        let query = self.query.clone();
        let mut menu = |ui: &mut Ui, e: &LogEntry, key: &'static str| {
            menu_select = Some(e.id);
            if let Some((label, term)) = filter_for(e, key) {
                if ui.button(format!("Filter: {label}")).clicked() {
                    menu_apply = Some(add_term(&query, &term, false));
                    ui.close();
                }
                if ui.button(format!("Exclude: {label}")).clicked() {
                    menu_apply = Some(add_term(&query, &term, true));
                    ui.close();
                }
                ui.separator();
            }
            copy_items(ui, &cols, e, key);
            if let Some(m) = &e.message {
                if ui.button("Copy message").clicked() {
                    ui.ctx().copy_text(m.clone());
                    ui.close();
                }
            }
        };
        let out = ui
            .allocate_ui(vec2(ui.available_width(), table_h), |ui| {
                Table { id: "logs", rows: entries, columns: &cols, version: self.result_version, row_key: &|e: &LogEntry| e.id.to_string(), empty, clickable: true }.show(ui, p, &mut self.table, Some(&mut menu))
            })
            .inner;
        let clicked = out.clicked.map(|i| entries[i].id);
        if let Some(id) = clicked {
            self.selected = if self.selected == Some(id) { None } else { Some(id) };
        }
        if let Some(id) = menu_select {
            if self.selected != Some(id) && ui.ctx().any_popup_open() {
                self.selected = Some(id);
            }
        }
        if let Some(q) = menu_apply {
            self.apply(b, q, prefs);
        }

        if let Some(e) = selected_entry.filter(|_| self.selected.is_some()) {
            // The bar above the details: drag to resize.
            let (bar, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::drag());
            let hover = resp.hovered() || resp.dragged();
            if hover {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            ui.painter().rect_filled(Rect::from_center_size(bar.center(), vec2(40.0, 2.0)), 1.0, if hover { p.accent } else { p.border });
            if resp.dragged() {
                let max = (avail - 120.0).max(DETAILS_MIN);
                self.details_h = (self.details_h - resp.drag_delta().y).clamp(DETAILS_MIN, max);
            }
            if resp.drag_stopped() {
                prefs.logs_details = Some(self.details_h.round());
            }
            if details(ui, p, &e, details_h) {
                self.selected = None;
            }
        }

        if let Some(d) = self.fw_dialog.as_mut() {
            if !d.show(&ctx, p, b) {
                self.fw_dialog = None;
                if connected {
                    self.fw_loading = Some(b.firewall_status(&self.router));
                }
            }
        }
    }

    fn query_help(&mut self, ui: &mut Ui, p: &Palette, anchor: Rect) {
        let w = 560.0;
        let pos = pos2((anchor.right() - w).max(8.0), anchor.bottom() + 4.0);
        let area = egui::Area::new(ui.scope_id().with("query-help")).order(egui::Order::Foreground).fixed_pos(pos).show(ui.ctx(), |ui| {
            egui::Frame::new().fill(p.popup_bg).stroke(Stroke::new(1.0, p.popup_border)).inner_margin(egui::Margin::symmetric(12, 8)).shadow(ui.visuals().popup_shadow).show(ui, |ui| {
                ui.set_width(w - 24.0);
                egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.7).show(ui, |ui| {
                    let code = |s: &str| RichText::new(s).monospace().size(11.5);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let t = |s: &str| RichText::new(s).color(p.text2);
                        ui.label(t("Terms next to each other must all match. Use "));
                        ui.label(code("OR"));
                        ui.label(t(", "));
                        ui.label(code("NOT"));
                        ui.label(t(" and parentheses. "));
                        ui.label(code("field:a,b"));
                        ui.label(t(" matches either value, "));
                        ui.label(code("*"));
                        ui.label(t(" is a wildcard. Right-click a cell to filter by it."));
                    });
                    ui.add_space(6.0);
                    egui::Grid::new("fields").num_columns(3).spacing([12.0, 4.0]).striped(false).show(ui, |ui| {
                        for f in FIELDS {
                            ui.label(code(f.names[0]));
                            ui.label(f.description);
                            ui.label(code(f.example).color(p.muted));
                            ui.end_row();
                        }
                    });
                });
            });
        });
        // Closes when the pointer leaves it (after having been over it), or on a click elsewhere.
        let r = area.response.rect.expand(4.0);
        let ptr = ui.ctx().pointer_hover_pos();
        let inside = ptr.is_some_and(|q| r.contains(q));
        let on_button = ptr.is_some_and(|q| anchor.contains(q));
        if inside {
            self.help_entered = true;
        }
        let clicked_outside = ui.input(|i| i.pointer.any_click()) && !inside && !on_button;
        if clicked_outside || (self.help_entered && !inside) {
            self.help = false;
            self.help_entered = false;
        }
    }
}

fn kv(ui: &mut Ui, p: &Palette, items: &[(&str, Option<String>)]) {
    for (k, v) in items {
        let Some(v) = v.as_ref().filter(|v| !v.is_empty()) else { continue };
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, p.grid));
        crate::ui::table::paint_text(ui.painter(), Rect::from_min_max(r.min, pos2(r.left() + 126.0, r.bottom())), k, regular(12.5), p.text2);
        crate::ui::table::paint_text(ui.painter(), Rect::from_min_max(pos2(r.left() + 130.0, r.top()), r.max), v, regular(12.5), p.text);
        let v2 = v.clone();
        resp.on_hover_text(v.as_str()).context_menu(|ui| {
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(v2.clone());
                ui.close();
            }
        });
    }
}

fn kv_action(ui: &mut Ui, p: &Palette, a: LogAction) {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, p.grid));
    crate::ui::table::paint_text(ui.painter(), Rect::from_min_max(r.min, pos2(r.left() + 126.0, r.bottom())), "Action", regular(12.5), p.text2);
    crate::ui::table::paint_cell(ui.painter(), p, Rect::from_min_max(pos2(r.left() + 130.0, r.top()), r.max), &action_cell(a, p));
}

/// Wrapped text, left-aligned (the details columns are justified layouts).
fn wrapped(ui: &mut Ui, text: RichText) {
    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.add(egui::Label::new(text).wrap());
    });
}

fn h3(ui: &mut Ui, p: &Palette, t: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(t.to_uppercase()).font(bold(11.0)).color(p.muted));
    ui.add_space(2.0);
}

/// The details of a record; returns true when closed.
fn details(ui: &mut Ui, p: &Palette, e: &LogEntry, height: f32) -> bool {
    let mut closed = false;
    let title = format!("{} · {}", if e.kind == LogType::Session { "Session" } else { "Firewall record" }, format_date_time(e.t));
    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
        ui.set_min_height(height);
        crate::ui::widgets::panel_sized(
            ui,
            p,
            &title,
            height,
            |ui| {
                if close_button(ui, p).clicked() {
                    closed = true;
                }
            },
            |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(height - 48.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.columns(3, |c| {
                        for col in c.iter_mut() {
                            col.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        }
                        {
                            let ui = &mut c[0];
                            h3(ui, p, "Traffic");
                            kv_action(ui, p, e.action);
                            kv(
                                ui,
                                p,
                                &[
                                    ("Service", (!e.protocol.is_empty()).then(|| service_label(&e.protocol, e.dst_port))),
                                    ("Source", e.src_name.clone()),
                                    ("Source IP", Some(e.src.clone())),
                                    ("Source port", e.src_port.map(|v| v.to_string())),
                                    ("Source MAC", e.src_mac.clone()),
                                    ("Destination", e.dst_name.clone()),
                                    ("Destination IP", Some(e.dst.clone())),
                                    ("Destination port", e.dst_port.map(|v| v.to_string())),
                                    ("NAT", e.nat.as_ref().map(|n| format!("{} {}", if n.kind == NatKind::Dstnat { "Forwarded to" } else { "Translated to" }, n.address))),
                                ],
                            );
                        }
                        if e.kind == LogType::Session {
                            let start = e.start.map(|s| format!("{}{}", if e.start_before { "At or before " } else { "" }, format_date_time(s)));
                            let end = format!("{}{}", if e.end_reason == Some(SessionEndReason::Lost) { "At or after " } else { "" }, format_date_time(e.t));
                            let ui = &mut c[1];
                            h3(ui, p, "Session");
                            kv(
                                ui,
                                p,
                                &[
                                    ("Start", start),
                                    ("End", Some(end)),
                                    ("Duration", Some(duration_text(e).unwrap_or("Unknown".into()))),
                                    ("End reason", e.end_reason.map(|r| r.label().to_string())),
                                    ("Received", e.rx_bytes.map(format_bytes)),
                                    ("Sent", e.tx_bytes.map(format_bytes)),
                                ],
                            );
                            let ui = &mut c[2];
                            h3(ui, p, "What happened");
                            wrapped(ui, RichText::new(explain_record(e)));
                        } else {
                            let ui = &mut c[1];
                            h3(ui, p, "Rule");
                            kv(
                                ui,
                                p,
                                &[
                                    ("Rule", e.rule.clone()),
                                    ("Rule number", e.rule_number.clone()),
                                    ("Log prefix", e.prefix.clone()),
                                    ("Chain", e.chain.clone()),
                                    ("In interface", e.in_interface.clone()),
                                    ("Out interface", e.out_interface.clone()),
                                    ("Connection state", e.conn_state.clone()),
                                    ("TCP flags", e.tcp_flags.clone()),
                                    ("ICMP", e.icmp.clone()),
                                    ("Packet size", e.length.map(|l| format!("{l} bytes"))),
                                ],
                            );
                            let ui = &mut c[2];
                            h3(ui, p, "What happened");
                            wrapped(ui, RichText::new(explain_record(e)));
                            if let Some(m) = &e.message {
                                ui.add_space(10.0);
                                h3(ui, p, "Router's log line");
                                egui::Frame::new().fill(p.code_bg).stroke(Stroke::new(1.0, p.grid)).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    wrapped(ui, RichText::new(m).monospace().size(11.5));
                                });
                            }
                        }
                    });
                });
            },
        );
    });
    closed
}
