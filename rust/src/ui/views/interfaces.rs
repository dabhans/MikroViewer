use std::borrow::Cow;
use std::sync::Arc;

use egui::{RichText, Ui};

use crate::format::{format_bps, format_bytes};
use crate::session::RouterView;
use crate::types::*;
use crate::ui::table::{Cell, Column, Table, TableState};
use crate::ui::theme::{bold, Palette};
use crate::ui::widgets::{matches_search, right_aligned, search_box};
use crate::ui::hash_of;

pub struct InterfacesView {
    search: String,
    only_up: bool,
    table: TableState,
}

impl Default for InterfacesView {
    fn default() -> Self {
        InterfacesView { search: String::new(), only_up: false, table: TableState::sorted_by("status", false) }
    }
}

impl InterfacesView {
    pub fn show(&mut self, ui: &mut Ui, p: &'static Palette, v: &RouterView) {
        let rows: &[InterfaceRow] = v.interfaces.as_ref().map(|i| i.as_slice()).unwrap_or(&[]);
        let ptr = v.interfaces.as_ref().map(|i| Arc::as_ptr(i) as usize).unwrap_or(0);
        let filtered: Vec<&InterfaceRow> = rows
            .iter()
            .filter(|i| (!self.only_up || (i.running && !i.disabled)) && matches_search(&self.search, &[Some(&i.name), Some(&i.kind), i.comment.as_deref(), i.mac.as_deref()]))
            .collect();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Interfaces").font(bold(14.5)));
            search_box(ui, p, &mut self.search, 240.0);
            ui.checkbox(&mut self.only_up, "Up only");
            right_aligned(ui, |ui| {
                ui.label(RichText::new(format!("{} of {} up", rows.iter().filter(|i| i.running && !i.disabled).count(), rows.len())).color(p.muted));
            });
        });
        let status = move |i: &InterfaceRow| -> (&'static str, egui::Color32) {
            if i.disabled {
                ("Disabled", p.muted)
            } else if i.running {
                ("Up", p.ok)
            } else {
                ("Down", p.err)
            }
        };
        let cols: Vec<Column<&InterfaceRow>> = vec![
            Column::new("name", "Name", 130.0, |i: &&InterfaceRow| if i.is_wan { Cell::text(format!("{} (WAN)", i.name)) } else { Cell::text(i.name.as_str()) }).sort_str(|i| i.name.clone()),
            Column::new("type", "Type", 80.0, |i: &&InterfaceRow| Cell::text(i.kind.as_str())).sort_str(|i| i.kind.clone()),
            Column::new("status", "Status", 72.0, move |i: &&InterfaceRow| {
                let (s, c) = status(i);
                Cell::Colored(Cow::Borrowed(s), c)
            })
            .sort_num(|i| if i.disabled { 2.0 } else if i.running { 0.0 } else { 1.0 }),
            Column::new("rx", "Rx Rate", 90.0, |i: &&InterfaceRow| Cell::text(format_bps(i.rx_bps))).sort_num(|i| i.rx_bps).desc(),
            Column::new("tx", "Tx Rate", 90.0, |i: &&InterfaceRow| Cell::text(format_bps(i.tx_bps))).sort_num(|i| i.tx_bps).desc(),
            Column::new("graph", "Last 3 min", 150.0, |i: &&InterfaceRow| Cell::Spark(&i.history)),
            Column::new("rxBytes", "Rx Total", 84.0, |i: &&InterfaceRow| Cell::text(format_bytes(i.rx_bytes))).sort_num(|i| i.rx_bytes).desc(),
            Column::new("txBytes", "Tx Total", 84.0, |i: &&InterfaceRow| Cell::text(format_bytes(i.tx_bytes))).sort_num(|i| i.tx_bytes).desc(),
            Column::new("mac", "MAC Address", 130.0, |i: &&InterfaceRow| Cell::opt(i.mac.as_deref())).sort_str(|i| i.mac.clone().unwrap_or_default()),
            Column::new("comment", "Comment", 120.0, |i: &&InterfaceRow| Cell::opt(i.comment.as_deref())).sort_str(|i| i.comment.clone().unwrap_or_default()),
        ];
        let version = hash_of(&(ptr, self.search.as_str(), self.only_up));
        Table { id: "interfaces", rows: &filtered, columns: &cols, version, row_key: &|i: &&InterfaceRow| i.id.clone(), empty: if v.interfaces.is_some() { "No interfaces" } else { "Loading…" }, clickable: false }.show(ui, p, &mut self.table, None);
    }
}
