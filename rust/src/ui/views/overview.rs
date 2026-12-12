use std::sync::Arc;

use egui::{vec2, Layout, RichText, Sense, Stroke, Ui};

use crate::devices::{aggregate_devices, is_private_ip, DeviceAggregate};
use crate::format::{format_bps, format_bytes, format_duration, format_number, format_sensor};
use crate::session::RouterView;
use crate::types::*;
use crate::ui::charts::{line_chart, usage_bar, Series};
use crate::ui::theme::{bold, Palette};
use crate::ui::widgets::{button, link, panel_sized, props};
use crate::ui::{Action, Tab};

#[derive(Default)]
pub struct OverviewView {
    /// Height of each grid row last frame, so the panels in a row line up.
    row_h: [f32; 4],
    width: f32,
    top: Option<(usize, usize, Vec<DeviceAggregate>)>,
}

fn ptr<T>(a: &Option<Arc<T>>) -> usize {
    a.as_ref().map(|a| Arc::as_ptr(a) as usize).unwrap_or(0)
}

impl OverviewView {
    fn top_sources(&mut self, v: &RouterView) -> &[DeviceAggregate] {
        let key = (ptr(&v.connections), ptr(&v.leases));
        if self.top.as_ref().map(|t| (t.0, t.1)) != Some(key) {
            let leases: &[LeaseRow] = v.leases.as_ref().map(|l| l.rows.as_slice()).unwrap_or(&[]);
            let rows: &[ConnectionRow] = v.connections.as_ref().map(|c| c.rows.as_slice()).unwrap_or(&[]);
            let mut d: Vec<DeviceAggregate> = aggregate_devices(rows, leases).into_iter().filter(|d| is_private_ip(&d.ip) && !d.name.as_deref().unwrap_or("").ends_with("(router)")).collect();
            d.sort_by(|a, b| (b.rx_bps + b.tx_bps).total_cmp(&(a.rx_bps + a.tx_bps)).then(b.connections.cmp(&a.connections)));
            d.truncate(8);
            self.top = Some((key.0, key.1, d));
        }
        &self.top.as_ref().unwrap().2
    }

    pub fn show(&mut self, ui: &mut Ui, p: &Palette, v: &RouterView, profile: &RouterProfile, actions: &mut Vec<Action>) {
        let Some(o) = v.overview.clone().filter(|o| !o.history.is_empty()) else {
            ui.label(RichText::new("Loading…").color(p.muted));
            return;
        };
        let top = self.top_sources(v).to_vec();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Overview").font(bold(14.5)));
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, "Disconnect").clicked() {
                    actions.push(Action::Disconnect(profile.id.clone()));
                }
                if button(ui, "Edit Router").clicked() {
                    actions.push(Action::Edit(profile.id.clone()));
                }
            });
        });
        ui.add_space(2.0);

        let last = *o.history.last().unwrap();
        let mem_pct = if last.mem_total > 0.0 { last.mem_used / last.mem_total * 100.0 } else { 0.0 };
        let disk_pct = if last.disk_total > 0.0 { last.disk_used / last.disk_total * 100.0 } else { 0.0 };
        let sys = o.system.clone().unwrap_or_default();
        let has_sys = o.system.is_some();
        let state = v.status.state;

        let gap = 10.0;
        let total = ui.available_width();
        let cols = if total >= 1188.0 { 3 } else { 2 };
        let cw = (total - gap * (cols as f32 - 1.0)) / cols as f32;
        if (total - self.width).abs() > 0.5 {
            // Panels only stretch to the tallest one in their row; measure again after a resize.
            self.width = total;
            self.row_h = [0.0; 4];
        }

        type PanelFn<'x> = Box<dyn FnOnce(&mut Ui, f32) -> f32 + 'x>;
        let system: PanelFn = Box::new(|ui, h| {
            panel_sized(ui, p, "System Information", h, |_| {}, |ui| {
                props(ui, p, "sys", |r| {
                    r.row("Hostname", sys.identity.clone());
                    let mut addr = format!("{}:{}{}", profile.host, profile.port, if profile.use_tls { " (TLS)" } else { "" });
                    if state == SessionState::Reconnecting {
                        addr.push_str(" – reconnecting");
                    }
                    r.row("Address", addr);
                    let model = if sys.board_name.is_empty() { sys.model.clone().unwrap_or_default() } else { sys.board_name.clone() };
                    r.row("Model", model);
                    r.row("Serial Number", sys.serial_number.clone().unwrap_or("-".into()));
                    r.row("RouterOS", sys.version.clone());
                    r.row("Firmware", sys.firmware.clone().unwrap_or("-".into()));
                    let mut cpu = if has_sys { format!("{} × {}", sys.cpu, sys.cpu_count) } else { String::new() };
                    if sys.cpu_frequency_mhz > 0.0 {
                        cpu.push_str(&format!(" @ {} MHz", format_number(sys.cpu_frequency_mhz)));
                    }
                    r.row("CPU", cpu);
                    r.row("Uptime", format_duration(Some(last.uptime_sec)));
                });
            })
            .1
        });
        let o2 = o.clone();
        let resources: PanelFn = Box::new(move |ui, h| {
            panel_sized(ui, p, "Resources", h, |_| {}, |ui| {
                let usage = |ui: &mut Ui, label: &str, pct: f64, value: String| {
                    ui.horizontal(|ui| {
                        ui.set_height(20.0);
                        ui.allocate_ui_with_layout(vec2(84.0, 20.0), Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_size(vec2(84.0, 20.0));
                            ui.label(label);
                        });
                        let w = (ui.available_width() - 140.0).max(40.0);
                        ui.allocate_ui(vec2(w, 20.0), |ui| {
                            ui.centered_and_justified(|ui| usage_bar(ui, p, pct / 100.0, 0.75));
                        });
                        ui.label(value);
                    });
                };
                usage(ui, "CPU", last.cpu_load, format!("{} %", last.cpu_load));
                usage(ui, "Memory", mem_pct, format!("{} % of {}", mem_pct.round(), format_bytes(last.mem_total)));
                if last.disk_total > 0.0 {
                    usage(ui, "Disk", disk_pct, format!("{} % of {}", disk_pct.round(), format_bytes(last.disk_total)));
                }
                ui.add_space(4.0);
                let times: Vec<Millis> = o2.history.iter().map(|h| h.t).collect();
                let series = [
                    Series { label: "CPU", color: p.rx, values: o2.history.iter().map(|h| h.cpu_load).collect() },
                    Series { label: "Memory", color: p.tx, values: o2.history.iter().map(|h| if h.mem_total > 0.0 { h.mem_used / h.mem_total * 100.0 } else { 0.0 }).collect() },
                ];
                line_chart(ui, p, "res", &times, &series, &|v| format!("{} %", v.round()), Some(100.0), 120.0);
            })
            .1
        });
        let o3 = o.clone();
        let mut status_actions: Vec<Action> = Vec::new();
        let sa = &mut status_actions;
        let status: PanelFn = Box::new(move |ui, h| {
            panel_sized(ui, p, "Status", h, |_| {}, |ui| {
                props(ui, p, "status", |r| {
                    let c = &o3.counts;
                    r.row_with("Connections", |ui| {
                        if link(ui, p, &format_number(c.connections as f64)).clicked() {
                            sa.push(Action::Tab(Tab::Connections));
                        }
                    });
                    r.row_with("DHCP Leases", |ui| {
                        if link(ui, p, &format!("{} bound / {}", c.leases_bound, c.leases_total)).clicked() {
                            sa.push(Action::Tab(Tab::Dhcp));
                        }
                    });
                    r.row_with("Interfaces", |ui| {
                        if link(ui, p, &format!("{} up / {}", c.interfaces_up, c.interfaces_total)).clicked() {
                            sa.push(Action::Tab(Tab::Interfaces));
                        }
                    });
                    for s in &o3.health {
                        r.row(&s.label, format_sensor(&s.value, &s.unit));
                    }
                });
            })
            .1
        });
        let o4 = o.clone();
        let wan: PanelFn = Box::new(move |ui, h| {
            let title = match &o4.wan {
                Some((name, _)) => format!("WAN Traffic ({name})"),
                None => "WAN Traffic".into(),
            };
            let points: &[TrafficPoint] = o4.wan.as_ref().map(|w| w.1.as_slice()).unwrap_or(&[]);
            let wl = points.last().copied();
            panel_sized(
                ui,
                p,
                &title,
                h,
                |ui| {
                    legend(ui, p.tx, &format!("Tx {}", format_bps(wl.map(|w| w.tx).unwrap_or(0.0))));
                    ui.add_space(8.0);
                    legend(ui, p.rx, &format!("Rx {}", format_bps(wl.map(|w| w.rx).unwrap_or(0.0))));
                },
                |ui| {
                    if o4.wan.is_some() {
                        let times: Vec<Millis> = points.iter().map(|q| q.t).collect();
                        let series = [Series { label: "Rx", color: p.rx, values: points.iter().map(|q| q.rx).collect() }, Series { label: "Tx", color: p.tx, values: points.iter().map(|q| q.tx).collect() }];
                        line_chart(ui, p, "wan", &times, &series, &format_bps, None, 200.0);
                    } else {
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 200.0), Sense::hover());
                        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "No WAN interface found", egui::FontId::proportional(12.5), p.muted);
                    }
                },
            )
            .1
        });
        let mut top_actions: Vec<Action> = Vec::new();
        let ta = &mut top_actions;
        let tops: PanelFn = Box::new(move |ui, h| {
            panel_sized(ui, p, "Top Sources", h, |_| {}, |ui| {
                mini_table(ui, p, &top, ta);
            })
            .1
        });

        // Grid like the Electron version: three columns (two in narrow windows), WAN spans two.
        let layout: Vec<Vec<(PanelFn, usize)>> = if cols == 3 {
            vec![vec![(system, 1), (resources, 1), (status, 1)], vec![(wan, 2), (tops, 1)]]
        } else {
            vec![vec![(system, 1), (resources, 1)], vec![(status, 1)], vec![(wan, 2)], vec![(tops, 1)]]
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (ri, row) in layout.into_iter().enumerate() {
                let target = self.row_h[ri];
                let mut measured: f32 = 0.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (f, span) in row {
                        let w = cw * span as f32 + gap * (span as f32 - 1.0);
                        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(egui::Align::Min), |ui| {
                            ui.set_width(w);
                            measured = measured.max(f(ui, target));
                        });
                    }
                });
                if (measured - target).abs() > 0.5 {
                    self.row_h[ri] = measured;
                    ui.ctx().request_repaint();
                }
                ui.add_space(gap - 6.0);
            }
        });
        actions.extend(status_actions);
        actions.extend(top_actions);
    }
}

fn legend(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(text);
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 3.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, color);
}

fn mini_table(ui: &mut Ui, p: &Palette, rows: &[DeviceAggregate], actions: &mut Vec<Action>) {
    let w = ui.available_width();
    let cols = [w * 0.4, w * 0.2, w * 0.2, w * 0.2];
    let head = ["Source", "Conns", "Down", "Up"];
    let (r, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, p.panel_head);
    ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, p.border));
    let mut x = r.left();
    for (i, h) in head.iter().enumerate() {
        crate::ui::table::paint_text(ui.painter(), egui::Rect::from_min_size(egui::pos2(x + 6.0, r.top()), vec2(cols[i] - 10.0, 24.0)), h, bold(12.5), p.text2);
        x += cols[i];
    }
    if rows.is_empty() {
        ui.add_space(4.0);
        ui.label(RichText::new("No active sources").color(p.muted));
        return;
    }
    for d in rows {
        let (r, resp) = ui.allocate_exact_size(vec2(w, 23.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 0.0, p.row_hover);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, p.grid));
        let vals = [d.name.clone().unwrap_or_else(|| d.ip.clone()), d.connections.to_string(), format_bps(d.rx_bps), format_bps(d.tx_bps)];
        let mut x = r.left();
        for (i, v) in vals.iter().enumerate() {
            crate::ui::table::paint_text(ui.painter(), egui::Rect::from_min_size(egui::pos2(x + 6.0, r.top()), vec2(cols[i] - 10.0, 23.0)), v, egui::FontId::proportional(12.5), p.text);
            x += cols[i];
        }
        if resp.clicked() {
            actions.push(Action::ShowConnections(d.ip.clone()));
        }
        resp.on_hover_text(&d.ip);
    }
}
