use std::borrow::Cow;
use std::sync::Arc;

use egui::{RichText, Ui};

use crate::devices::{aggregate_devices, DeviceAggregate};
use crate::format::{format_bps, format_bytes, format_count, format_number, ip_sort_key};
use crate::services::{matches_protocol, service_name, tcp_state_label, ProtocolFilter};
use crate::session::{ConnectionsData, RouterView};
use crate::types::*;
use crate::ui::table::{Cell, Column, Table, TableState};
use crate::ui::theme::{bold, protocol_color, Palette};
use crate::ui::widgets::{button_group, notice_text, right_aligned, search_box, toggle, NoticeKind};
use crate::ui::{hash_of, Action};

pub const PROTOCOL_OPTIONS: [(ProtocolFilter, &str); 5] = [(ProtocolFilter::All, "All"), (ProtocolFilter::Tcp, "TCP"), (ProtocolFilter::Udp, "UDP"), (ProtocolFilter::Icmp, "ICMP"), (ProtocolFilter::Other, "Other")];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mode {
    List,
    Source,
}

pub fn protocol_cell(protocol: &str) -> Cell<'static> {
    Cell::Tag(Cow::Owned(if protocol.is_empty() { "?".into() } else { protocol.to_uppercase() }), protocol_color(protocol))
}

/// Name (or IP) with the IP after it.
pub fn source_cell<'r>(name: Option<&'r str>, ip: &'r str) -> Cell<'r> {
    match name {
        Some(n) => Cell::Sub(Cow::Borrowed(n), Cow::Borrowed(ip)),
        None => Cell::Text(Cow::Borrowed(ip)),
    }
}

/// Port forwards (dstnat) are shown inline because they matter.
pub fn destination_cell<'r>(name: Option<&'r str>, ip: &'r str, nat: Option<&'r NatInfo>) -> Cell<'r> {
    let fwd = nat.filter(|n| n.kind == NatKind::Dstnat).map(|n| format!("→ {}", n.address));
    let sub: Vec<String> = [name.map(|_| ip.to_string()), fwd].into_iter().flatten().collect();
    let main = name.unwrap_or(ip);
    if sub.is_empty() { Cell::Text(Cow::Borrowed(main)) } else { Cell::Sub(Cow::Borrowed(main), Cow::Owned(sub.join(" "))) }
}

fn with_port(ip: &str, port: Option<u32>) -> String {
    port.map(|p| format!("{ip}:{p}")).unwrap_or_default()
}

pub fn port_text(port: Option<u32>) -> Cell<'static> {
    match port {
        Some(p) => Cell::Text(Cow::Owned(p.to_string())),
        None => Cell::Empty,
    }
}

pub fn service_cell(protocol: &str, port: Option<u32>) -> Cell<'static> {
    match service_name(protocol, port) {
        Some(s) => Cell::Text(Cow::Borrowed(s)),
        None => Cell::Empty,
    }
}

fn list_columns<'a>() -> Vec<Column<'a, &'a ConnectionRow>> {
    vec![
        Column::new("proto", "Protocol", 70.0, |r: &&ConnectionRow| protocol_cell(&r.protocol)).sort_str(|r| r.protocol.clone()),
        Column::new("src", "Source", 190.0, |r: &&ConnectionRow| source_cell(r.src_name.as_deref(), &r.src_address))
            .sort_str(|r| r.src_name.as_ref().map(|n| n.to_lowercase()).unwrap_or_else(|| ip_sort_key(&r.src_address)))
            .copy(|r| vec![r.src_address.clone(), r.src_name.clone().unwrap_or_default(), with_port(&r.src_address, r.src_port)]),
        Column::new("dst", "Destination", 210.0, |r: &&ConnectionRow| destination_cell(r.dst_name.as_deref(), &r.dst_address, r.nat.as_ref()))
            .sort_str(|r| r.dst_name.as_ref().map(|n| n.to_lowercase()).unwrap_or_else(|| ip_sort_key(&r.dst_address)))
            .copy(|r| {
                vec![
                    r.dst_address.clone(),
                    r.dst_name.clone().unwrap_or_default(),
                    with_port(&r.dst_address, r.dst_port),
                    r.nat.as_ref().filter(|n| n.kind == NatKind::Dstnat).map(|n| n.address.clone()).unwrap_or_default(),
                ]
            }),
        Column::new("dstPort", "Dst Port", 72.0, |r: &&ConnectionRow| port_text(r.dst_port)).sort_num(|r| r.dst_port.map(|p| p as f64).unwrap_or(-1.0)),
        Column::new("service", "Service", 90.0, |r: &&ConnectionRow| service_cell(&r.protocol, r.dst_port)).sort_str(|r| service_name(&r.protocol, r.dst_port).unwrap_or("~").to_string()),
        Column::new("state", "State", 96.0, |r: &&ConnectionRow| tcp_state_label(r.tcp_state.as_deref()).map(|s| Cell::Text(Cow::Owned(s))).unwrap_or(Cell::Empty))
            .sort_str(|r| r.tcp_state.clone().unwrap_or_default()),
        Column::new("rx", "Down", 88.0, |r: &&ConnectionRow| Cell::text(format_bps(r.rx_bps))).sort_num(|r| r.rx_bps).desc().tooltip("Current rate from destination to source"),
        Column::new("tx", "Up", 88.0, |r: &&ConnectionRow| Cell::text(format_bps(r.tx_bps))).sort_num(|r| r.tx_bps).desc().tooltip("Current rate from source to destination"),
        Column::new("bytes", "Bytes", 84.0, |r: &&ConnectionRow| Cell::text(format_bytes(r.rx_bytes + r.tx_bytes))).sort_num(|r| r.rx_bytes + r.tx_bytes).desc(),
    ]
}

fn device_columns<'a>() -> Vec<Column<'a, DeviceAggregate>> {
    vec![
        Column::new("device", "Source", 190.0, |d: &DeviceAggregate| source_cell(d.name.as_deref(), &d.ip))
            .sort_str(|d| d.name.as_ref().map(|n| n.to_lowercase()).unwrap_or_else(|| ip_sort_key(&d.ip)))
            .copy(|d| vec![d.ip.clone(), d.name.clone().unwrap_or_default()]),
        Column::new("mac", "MAC Address", 130.0, |d: &DeviceAggregate| Cell::opt(d.mac.as_deref())).sort_str(|d| d.mac.clone().unwrap_or_default()),
        Column::new("count", "Connections", 90.0, |d: &DeviceAggregate| Cell::text(d.connections.to_string())).sort_num(|d| d.connections as f64).desc(),
        Column::new("rx", "Down", 88.0, |d: &DeviceAggregate| Cell::text(format_bps(d.rx_bps))).sort_num(|d| d.rx_bps).desc(),
        Column::new("tx", "Up", 88.0, |d: &DeviceAggregate| Cell::text(format_bps(d.tx_bps))).sort_num(|d| d.tx_bps).desc(),
        Column::new("bytes", "Bytes", 84.0, |d: &DeviceAggregate| Cell::text(format_bytes(d.bytes))).sort_num(|d| d.bytes).desc(),
        Column::new("top", "Top Destinations", 220.0, |d: &DeviceAggregate| Cell::text(d.top_destinations.join(", ")))
            .grow(1.5)
            .copy(|d| std::iter::once(d.top_destinations.join(", ")).chain(d.top_destinations.iter().cloned()).collect()),
    ]
}

pub struct ConnectionsView {
    proto: ProtocolFilter,
    frozen: Option<Arc<ConnectionsData>>,
    list: TableState,
    sources: TableState,
    /// Filtered row indexes, kept until the rows or the filter change.
    filtered: (u64, Vec<usize>),
    devices: (u64, Vec<DeviceAggregate>),
}

impl Default for ConnectionsView {
    fn default() -> Self {
        ConnectionsView {
            proto: ProtocolFilter::All,
            frozen: None,
            list: TableState::sorted_by("bytes", true),
            sources: TableState::sorted_by("bytes", true),
            filtered: (0, Vec::new()),
            devices: (0, Vec::new()),
        }
    }
}

impl ConnectionsView {
    /// A new router: forget the paused rows.
    pub fn reset(&mut self) {
        self.frozen = None;
    }

    pub fn show(&mut self, ui: &mut Ui, p: &Palette, v: &RouterView, search: &mut String, mode: &mut Mode, actions: &mut Vec<Action>) {
        let live = v.connections.clone();
        let data = self.frozen.clone().or(live.clone());
        let rows: &[ConnectionRow] = data.as_ref().map(|d| d.rows.as_slice()).unwrap_or(&[]);
        let data_ptr = data.as_ref().map(|d| Arc::as_ptr(d) as usize).unwrap_or(0);

        let key = hash_of(&(data_ptr, search.as_str(), self.proto as u8));
        if self.filtered.0 != key {
            let q = search.as_str();
            let proto = self.proto;
            self.filtered = (
                key,
                rows.iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        let port = r.dst_port.map(|p| p.to_string());
                        matches_protocol(&r.protocol, proto)
                            && crate::ui::widgets::matches_search(
                                q,
                                &[Some(&r.src_address), r.src_name.as_deref(), Some(&r.dst_address), r.dst_name.as_deref(), port.as_deref(), service_name(&r.protocol, r.dst_port), Some(&r.protocol), r.tcp_state.as_deref()],
                            )
                    })
                    .map(|(i, _)| i)
                    .collect(),
            );
        }
        let filtered: Vec<&ConnectionRow> = self.filtered.1.iter().map(|&i| &rows[i]).collect();
        if *mode == Mode::Source && self.devices.0 != key {
            let leases: &[LeaseRow] = v.leases.as_ref().map(|l| l.rows.as_slice()).unwrap_or(&[]);
            self.devices = (key, aggregate_devices(filtered.iter().copied(), leases));
        }

        // The count at the right end of the toolbar.
        let count = if *mode == Mode::Source { format!("{} sources", format_count(self.devices.1.len())) } else { format!("{} of {}", format_count(filtered.len()), format_count(rows.len())) };
        let mut new_search = search.clone();
        let mut new_mode = *mode;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Connections").font(bold(14.5)));
            search_box(ui, p, &mut new_search, 240.0);
            button_group(ui, p, &mut self.proto, &PROTOCOL_OPTIONS);
            button_group(ui, p, &mut new_mode, &[(Mode::List, "List"), (Mode::Source, "By Source")]);
            let paused = self.frozen.is_some();
            if toggle(ui, p, if paused { "Resume" } else { "Pause" }, paused, true).clicked() {
                self.frozen = if paused { None } else { live.clone() };
            }
            let paused = if self.frozen.is_some() { " (paused)" } else { "" };
            right_aligned(ui, |ui| {
                ui.label(RichText::new(format!("{count}{paused}")).color(p.muted));
            });
        });

        if let Some(c) = v.connections.as_ref().filter(|c| c.throttled) {
            notice_text(ui, p, NoticeKind::Info, &format!("Too many connections to list ({}). Only the count is updated.", format_number(c.total as f64)));
        }

        if *mode == Mode::List {
            let cols = list_columns();
            Table { id: "connections", rows: &filtered, columns: &cols, version: key, row_key: &|r: &&ConnectionRow| r.id.clone(), empty: if data.is_some() { "No connections" } else { "Loading…" }, clickable: false }.show(ui, p, &mut self.list, None);
        } else {
            let cols = device_columns();
            let out = Table { id: "sources", rows: &self.devices.1, columns: &cols, version: key, row_key: &|d: &DeviceAggregate| d.ip.clone(), empty: "No connections", clickable: true }.show(ui, p, &mut self.sources, None);
            if let Some(i) = out.clicked {
                actions.push(Action::ShowConnections(self.devices.1[i].ip.clone()));
            }
        }

        if new_search != *search {
            *search = new_search;
            ui.ctx().request_repaint();
        }
        if new_mode != *mode {
            actions.push(Action::ConnectionsMode(new_mode));
        }
    }
}
