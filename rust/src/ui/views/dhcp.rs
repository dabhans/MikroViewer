use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use egui::{RichText, Ui};

use crate::format::{format_count, format_duration, ip_sort_key};
use crate::session::RouterView;
use crate::types::*;
use crate::ui::table::{Cell, Column, Table, TableState};
use crate::ui::theme::{bold, Palette};
use crate::ui::widgets::{button_group, matches_search, notice_text, right_aligned, search_box, NoticeKind};
use crate::ui::{hash_of, Action};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Bound,
    Static,
    Dynamic,
}

fn status_of(l: &LeaseRow, p: &Palette) -> (String, egui::Color32) {
    if l.blocked {
        return ("Blocked".into(), p.err);
    }
    if l.disabled {
        return ("Disabled".into(), p.muted);
    }
    match l.status.as_str() {
        "bound" => ("Bound".into(), p.ok),
        "waiting" => ("Waiting".into(), p.muted),
        "offered" => ("Offered".into(), p.warn),
        s => {
            let mut c = s.chars();
            (c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default(), p.text)
        }
    }
}

pub struct DhcpView {
    search: String,
    filter: Filter,
    table: TableState,
    filtered: (u64, Vec<usize>),
    per_ip: (usize, HashMap<String, usize>),
}

impl Default for DhcpView {
    fn default() -> Self {
        DhcpView { search: String::new(), filter: Filter::All, table: TableState::sorted_by("ip", false), filtered: (0, Vec::new()), per_ip: (0, HashMap::new()) }
    }
}

impl DhcpView {
    pub fn show(&mut self, ui: &mut Ui, p: &'static Palette, v: &RouterView, actions: &mut Vec<Action>) {
        let rows: &[LeaseRow] = v.leases.as_ref().map(|l| l.rows.as_slice()).unwrap_or(&[]);
        let lp = v.leases.as_ref().map(|l| Arc::as_ptr(l) as usize).unwrap_or(0);
        // Counted from the live connection list so it is as fresh as the Connections page.
        let cp = v.connections.as_ref().map(|c| Arc::as_ptr(c) as usize).unwrap_or(0);
        if self.per_ip.0 != cp {
            let mut m = HashMap::new();
            for c in v.connections.iter().flat_map(|c| c.rows.iter()) {
                *m.entry(c.src_address.clone()).or_insert(0) += 1;
            }
            self.per_ip = (cp, m);
        }
        let key = hash_of(&(lp, cp, self.search.as_str(), self.filter as u8));
        if self.filtered.0 != key {
            let f = self.filter;
            let q = self.search.as_str();
            self.filtered = (
                key,
                rows.iter()
                    .enumerate()
                    .filter(|(_, l)| match f {
                        Filter::Bound if l.status != "bound" => false,
                        Filter::Static if l.dynamic => false,
                        Filter::Dynamic if !l.dynamic => false,
                        _ => matches_search(q, &[Some(&l.address), Some(&l.mac), l.host_name.as_deref(), l.comment.as_deref(), l.server.as_deref()]),
                    })
                    .map(|(i, _)| i)
                    .collect(),
            );
        }
        let filtered: Vec<&LeaseRow> = self.filtered.1.iter().map(|&i| &rows[i]).collect();

        ui.horizontal(|ui| {
            ui.label(RichText::new("DHCP Leases").font(bold(14.5)));
            search_box(ui, p, &mut self.search, 240.0);
            button_group(ui, p, &mut self.filter, &[(Filter::All, "All"), (Filter::Bound, "Bound"), (Filter::Static, "Static"), (Filter::Dynamic, "Dynamic")]);
            right_aligned(ui, |ui| {
                ui.label(RichText::new(format!("{} of {}", format_count(filtered.len()), format_count(rows.len()))).color(p.muted));
            });
        });
        if let Some(e) = v.leases.as_ref().and_then(|l| l.error.as_ref()) {
            notice_text(ui, p, NoticeKind::Error, e);
        }

        let per_ip = &self.per_ip.1;
        let cols: Vec<Column<&LeaseRow>> = vec![
            Column::new("ip", "IP Address", 120.0, |l: &&LeaseRow| Cell::text(l.address.as_str())).sort_str(|l| ip_sort_key(&l.address)),
            Column::new("mac", "MAC Address", 130.0, |l: &&LeaseRow| Cell::text(l.mac.as_str())).sort_str(|l| l.mac.clone()),
            Column::new("host", "Hostname", 150.0, |l: &&LeaseRow| Cell::opt(l.host_name.as_deref())).sort_str(|l| l.host_name.clone().unwrap_or("~".into()).to_lowercase()),
            Column::new("comment", "Comment", 150.0, |l: &&LeaseRow| Cell::opt(l.comment.as_deref())).sort_str(|l| l.comment.clone().unwrap_or("~".into()).to_lowercase()),
            Column::new("status", "Status", 80.0, move |l: &&LeaseRow| {
                let (s, c) = status_of(l, p);
                Cell::Colored(Cow::Owned(s), c)
            })
            .sort_str(move |l| status_of(l, p).0),
            Column::new("type", "Type", 72.0, |l: &&LeaseRow| Cell::text(if l.dynamic { "Dynamic" } else { "Static" })).sort_num(|l| l.dynamic as u8 as f64),
            Column::new("server", "Server", 90.0, |l: &&LeaseRow| Cell::opt(l.server.as_deref())).sort_str(|l| l.server.clone().unwrap_or_default()),
            Column::new("expires", "Expires In", 84.0, |l: &&LeaseRow| Cell::text(format_duration(l.expires_after_sec))).sort_num(|l| l.expires_after_sec.unwrap_or(f64::MAX)),
            Column::new("seen", "Last Seen", 84.0, |l: &&LeaseRow| Cell::text(format_duration(l.last_seen_sec))).sort_num(|l| l.last_seen_sec.unwrap_or(f64::MAX)),
            Column::new("conns", "Connections", 90.0, move |l: &&LeaseRow| {
                let n = per_ip.get(&l.address).copied().unwrap_or(0);
                if n > 0 { Cell::Link(Cow::Owned(n.to_string())) } else { Cell::muted("0") }
            })
            .sort_num(move |l| per_ip.get(&l.address).copied().unwrap_or(0) as f64)
            .desc(),
        ];
        let out = Table { id: "dhcp", rows: &filtered, columns: &cols, version: key, row_key: &|l: &&LeaseRow| l.id.clone(), empty: if v.leases.is_some() { "No leases" } else { "Loading…" }, clickable: false }.show(ui, p, &mut self.table, None);
        if let (Some(i), Some("conns")) = (out.clicked, out.clicked_col) {
            let l = filtered[i];
            if per_ip.get(&l.address).copied().unwrap_or(0) > 0 {
                actions.push(Action::ShowConnections(l.address.clone()));
            }
        }
    }
}
