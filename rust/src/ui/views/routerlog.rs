// System Log: the router's own log, kept by MikroViewer, in plain language or as written.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{RichText, Ui};

use crate::backend::Backend;
use crate::explain::{LogLevel, ReadableLogEntry, RouterLogReader};
use crate::format::{format_count, format_log_time};
use crate::session::RouterView;
use crate::settings::UiPrefs;
use crate::types::*;
use crate::ui::hash_of;
use crate::ui::table::{Cell, Column, Table, TableState};
use crate::ui::theme::{bold, Palette};
use crate::ui::widgets::{button, matches_search, right_aligned, search_box, select_labeled};

/// As many lines as MikroViewer keeps: firewall lines are counted apart, so they can't push the rest out.
const OTHER_MAX: usize = 20_000;
const FIREWALL_MAX: usize = 2_000;
const REFRESH: Duration = Duration::from_secs(5);

struct Row {
    e: RouterLogEntry,
    r: ReadableLogEntry,
}

fn is_firewall(e: &RouterLogEntry) -> bool {
    e.topics.iter().any(|t| t == "firewall")
}

pub struct RouterLogView {
    router: String,
    rows: Vec<Row>,
    loaded: bool,
    version: u64,
    last_id: u64,
    last_load: Instant,
    search: String,
    category: String,
    auto: bool,
    lease_key: u64,
    reader: Option<RouterLogReader>,
    cache: HashMap<u64, ReadableLogEntry>,
    table: TableState,
}

impl RouterLogView {
    pub fn new(router: &str) -> Self {
        RouterLogView {
            router: router.into(),
            rows: Vec::new(),
            loaded: false,
            version: 0,
            last_id: 0,
            last_load: Instant::now(),
            search: String::new(),
            category: String::new(),
            auto: true,
            lease_key: u64::MAX,
            reader: None,
            cache: HashMap::new(),
            table: TableState::sorted_by("time", true),
        }
    }

    pub fn router(&self) -> &str {
        &self.router
    }

    /// Drops the oldest lines (the list is oldest first) above the limits.
    fn keep_newest(&mut self) {
        let fw = self.rows.iter().filter(|r| is_firewall(&r.e)).count();
        let mut drop_fw = fw.saturating_sub(FIREWALL_MAX);
        let mut drop_other = (self.rows.len() - fw).saturating_sub(OTHER_MAX);
        if drop_fw == 0 && drop_other == 0 {
            return;
        }
        self.rows.retain(|r| {
            let c = if is_firewall(&r.e) { &mut drop_fw } else { &mut drop_other };
            if *c > 0 {
                *c -= 1;
                false
            } else {
                true
            }
        });
    }

    /// MikroViewer keeps the router's log; each refresh only fetches the lines that are new.
    fn load(&mut self, b: &Backend) {
        let added = b.router_log(&self.router, self.last_id);
        self.last_load = Instant::now();
        self.loaded = true;
        if let Some(last) = added.last() {
            self.last_id = last.id;
        }
        if added.is_empty() {
            return;
        }
        let reader = self.reader.get_or_insert_with(|| RouterLogReader::new(&[]));
        for e in added {
            let r = reader.read(&e.topics, &e.message, e.firewall.as_ref());
            self.cache.insert(e.id, r.clone());
            self.rows.push(Row { e, r });
        }
        self.keep_newest();
        self.version += 1;
    }

    pub fn show(&mut self, ui: &mut Ui, p: &'static Palette, b: &Backend, v: &RouterView, prefs: &mut UiPrefs) {
        // Device names in the messages come from the DHCP leases; lines are read again when a name changes.
        let leases: &[LeaseRow] = v.leases.as_ref().map(|l| l.rows.as_slice()).unwrap_or(&[]);
        let lk = hash_of(&leases.iter().map(|l| (l.mac.as_str(), l.address.as_str(), l.comment.as_deref().or(l.host_name.as_deref()).unwrap_or(""))).collect::<Vec<_>>());
        if lk != self.lease_key {
            self.lease_key = lk;
            let reader = RouterLogReader::new(leases);
            for row in &mut self.rows {
                row.r = reader.read(&row.e.topics, &row.e.message, row.e.firewall.as_ref());
            }
            self.reader = Some(reader);
            self.cache.clear();
            self.version += 1;
        }
        if !self.loaded || (self.auto && self.last_load.elapsed() >= REFRESH) {
            self.load(b);
        }
        if self.auto {
            ui.ctx().request_repaint_after(REFRESH);
        }

        let mut cats: Vec<&str> = self.rows.iter().map(|r| r.r.category.as_str()).collect();
        cats.sort();
        cats.dedup();
        let cats: Vec<String> = cats.into_iter().map(String::from).collect();
        let filtered: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| (self.category.is_empty() || r.r.category == self.category) && {
                let mut f: Vec<Option<&str>> = vec![Some(&r.r.text), Some(&r.e.message), Some(&r.r.category)];
                f.extend(r.e.topics.iter().map(|t| Some(t.as_str())));
                matches_search(&self.search, &f)
            })
            .collect();

        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("System Log").font(bold(14.5)));
            search_box(ui, p, &mut self.search, 240.0);
            let mut opts: Vec<(String, String)> = vec![(String::new(), "All categories".into())];
            opts.extend(cats.iter().map(|c| (c.clone(), c.clone())));
            let label = if self.category.is_empty() { "All categories".to_string() } else { self.category.clone() };
            if let Some(c) = select_labeled(ui, "category", &label, &self.category, &opts, 130.0) {
                self.category = c;
            }
            ui.checkbox(&mut prefs.syslog_original, "Original messages").on_hover_text("Show the messages exactly as the router writes them");
            ui.checkbox(&mut self.auto, "Auto refresh");
            if button(ui, "Refresh").clicked() {
                refresh = true;
            }
            right_aligned(ui, |ui| {
                ui.label(RichText::new(format!("{} of {}", format_count(filtered.len()), format_count(self.rows.len()))).color(p.muted));
            });
        });

        let original = prefs.syslog_original;
        let cols: Vec<Column<&Row>> = vec![
            Column::new("time", "Time", 130.0, |r: &&Row| Cell::text(format_log_time(r.e.t)))
                // Lines from the same second keep the order the router wrote them in.
                .sort_num(|r| r.e.t as f64 * 1e6 + (r.e.id % 1_000_000) as f64)
                .desc(),
            Column::new("level", "Level", 76.0, move |r: &&Row| {
                let (marker, text, strong) = match r.r.level {
                    LogLevel::Error => (p.err, p.err, true),
                    LogLevel::Warning => (p.warn, p.warn, true),
                    LogLevel::Info => (p.accent, p.text, false),
                    LogLevel::Debug => (p.muted, p.muted, false),
                };
                Cell::Level(Cow::Borrowed(r.r.level.label()), marker, text, strong)
            })
            .sort_num(|r| r.r.level as u8 as f64),
            Column::new("category", "Category", 96.0, |r: &&Row| Cell::text(r.r.category.as_str())).sort_str(|r| r.r.category.clone()).copy(|r| vec![r.r.category.clone(), r.e.topics.join(",")]),
            Column::new("message", "Message", 400.0, move |r: &&Row| Cell::text(if original { r.e.message.as_str() } else { r.r.text.as_str() }))
                // Extra width goes to the messages rather than the short columns.
                .grow(4.0)
                .copy(move |r| if original { vec![r.e.message.clone(), r.r.text.clone()] } else { vec![r.r.text.clone(), r.e.message.clone()] }),
        ];
        let version = hash_of(&(self.version, self.search.as_str(), self.category.as_str(), original));
        Table { id: "syslog", rows: &filtered, columns: &cols, version, row_key: &|r: &&Row| r.e.id.to_string(), empty: if self.loaded { "No entries" } else { "Loading…" }, clickable: false }.show(ui, p, &mut self.table, None);
        drop(cols);
        drop(filtered);
        if refresh {
            self.load(b);
        }
    }
}
