// Firewall Logging: which rules log, and whether the router's log arrives.

use std::time::{Duration, Instant};

use egui::{vec2, Context, RichText, Stroke, Ui};

use crate::backend::{Backend, Pending};
use crate::format::{format_date_time, format_number, format_time};
use crate::types::*;
use crate::ui::dialogs::{foot, modal};
use crate::ui::theme::{bold, Palette};
use crate::ui::widgets::{button, small_button};

const BLOCKING: [&str; 3] = ["drop", "reject", "tarpit"];

/// Turns on logging, with a prefix that tells this rule apart from others in the same chain.
pub fn enable_log_command(r: &FirewallRule) -> String {
    let prefix = if r.prefix.is_empty() { format!("{}-{}-{}", r.action, r.chain, r.index).to_uppercase() } else { r.prefix.clone() };
    format!("/ip firewall {} set {} log=yes log-prefix=\"{prefix}\"", r.table.as_str(), r.id)
}

pub struct FirewallDialog {
    router: String,
    status: Option<FirewallLogStatus>,
    loading: Option<Pending<FirewallLogStatus>>,
    last: Instant,
    copied: Option<(String, Instant)>,
}

impl FirewallDialog {
    pub fn new(b: &Backend, router: &str) -> Self {
        FirewallDialog { router: router.into(), status: None, loading: Some(b.firewall_status(router)), last: Instant::now(), copied: None }
    }

    /// Returns false when closed.
    pub fn show(&mut self, ctx: &Context, p: &Palette, b: &Backend) -> bool {
        if let Some(s) = self.loading.as_ref().and_then(|l| l.take()) {
            self.status = Some(s);
            self.loading = None;
        }
        if self.loading.is_none() && self.last.elapsed() >= Duration::from_secs(5) {
            self.reload(b);
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        let width = (ctx.content_rect().width() - 40.0).min(900.0);
        modal(ctx, p, "fw-logging", "Firewall Logging", width, |ui, open| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 12)).show(ui, |ui| {
                ui.set_width(width - 28.0);
                egui::ScrollArea::vertical().max_height(ctx.content_rect().height() - 180.0).show(ui, |ui| {
                    para(ui, &[
                        ("Firewall records only come from rules with ", false),
                        ("logging", true),
                        (" turned on. A blocked connection never gets into the router’s connection table, so it is not in the log as a session either: a port scan, or a device trying to reach a network it may not use, only shows up if the rule that blocks it logs. ", false),
                        ("Packets", true),
                        (" counts what each rule has matched since the counters were last reset – a blocking rule whose counter goes up is blocking something.", false),
                    ]);
                    ui.add_space(8.0);
                    if let Some(s) = self.status.clone() {
                        feed_status(ui, &s);
                        ui.add_space(8.0);
                        if s.connected {
                            self.rules(ui, p, s.rules.iter().filter(|r| BLOCKING.contains(&r.action.as_str()) || r.log).collect());
                            ui.add_space(8.0);
                            ui.add(egui::Label::new(RichText::new("“Copy command” copies the RouterOS command that turns on logging for the rule, to paste in the router’s terminal (it needs a user with write access). Logging a busy rule, such as the one that drops everything from the internet, writes many records.").color(p.muted)).wrap());
                        }
                    }
                });
            });
            foot(ui, p, |ui| {
                if button(ui, "Refresh").clicked() {
                    self.reload(b);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, "Close").clicked() {
                        *open = false;
                    }
                });
            });
        })
    }

    fn reload(&mut self, b: &Backend) {
        self.loading = Some(b.firewall_status(&self.router));
        self.last = Instant::now();
    }

    fn rules(&mut self, ui: &mut Ui, p: &Palette, rules: Vec<&FirewallRule>) {
        let w = ui.available_width();
        let fixed = [52.0, 90.0, 80.0, 0.0, 90.0, 120.0, 120.0];
        let rule_w = (w - fixed.iter().sum::<f32>()).max(160.0);
        let widths = [52.0, 90.0, 80.0, rule_w, 90.0, 120.0, 120.0];
        let head = ["#", "Chain", "Action", "Rule", "Packets", "Logging", ""];
        let (r, _) = ui.allocate_exact_size(vec2(w, 24.0), egui::Sense::hover());
        ui.painter().rect_filled(r, 0.0, p.panel_head);
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, p.border));
        let mut x = r.left();
        for (i, h) in head.iter().enumerate() {
            crate::ui::table::paint_text(ui.painter(), egui::Rect::from_min_size(egui::pos2(x + 8.0, r.top()), vec2(widths[i] - 12.0, 24.0)), h, bold(12.5), p.text2);
            x += widths[i];
        }
        if rules.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("No drop or reject rules, and no rules that log.").color(p.muted));
            return;
        }
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        for r in rules {
            let color = if r.disabled { p.muted } else { p.text };
            let top = ui.cursor().top();
            ui.horizontal_top(|ui| {
                let cell = |ui: &mut Ui, w: f32, add: &mut dyn FnMut(&mut Ui)| {
                    ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
                            ui.set_width(w - 16.0);
                            add(ui);
                        });
                    });
                };
                cell(ui, widths[0], &mut |ui| {
                    ui.label(RichText::new(format!("{}{}", if r.table == RuleTable::Raw { "raw " } else { "" }, r.index)).color(color));
                });
                cell(ui, widths[1], &mut |ui| {
                    ui.label(RichText::new(&r.chain).color(color));
                });
                cell(ui, widths[2], &mut |ui| {
                    ui.label(RichText::new(&r.action).color(color));
                });
                cell(ui, widths[3], &mut |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    match &r.comment {
                        Some(c) => {
                            ui.add(egui::Label::new(RichText::new(c).color(color)).wrap());
                            ui.add(egui::Label::new(RichText::new(&r.matches).color(p.muted)).wrap());
                        }
                        None => {
                            ui.add(egui::Label::new(RichText::new(&r.matches).color(p.muted)).wrap());
                        }
                    }
                    if r.disabled {
                        ui.label(RichText::new("Disabled").color(p.muted));
                    }
                });
                cell(ui, widths[4], &mut |ui| {
                    ui.label(RichText::new(r.packets.map(format_number).unwrap_or_default()).color(color));
                });
                cell(ui, widths[5], &mut |ui| {
                    if r.log {
                        ui.label(RichText::new(if r.prefix.is_empty() { "On".to_string() } else { format!("On ({})", r.prefix) }).color(p.ok));
                    } else {
                        ui.label(RichText::new("Off").color(p.muted));
                    }
                });
                cell(ui, widths[6], &mut |ui| {
                    if !r.log && !r.disabled {
                        let cmd = enable_log_command(r);
                        let copied = self.copied.as_ref().is_some_and(|(c, t)| *c == cmd && t.elapsed() < Duration::from_millis(1500));
                        if small_button(ui, if copied { "Copied" } else { "Copy command" }).on_hover_text(&cmd).clicked() {
                            ui.ctx().copy_text(cmd.clone());
                            self.copied = Some((cmd, Instant::now()));
                        }
                    }
                });
            });
            let bottom = ui.cursor().top();
            let _ = top;
            ui.painter().hline(egui::Rangef::new(ui.min_rect().left(), ui.min_rect().left() + w), bottom - 0.5, Stroke::new(1.0, p.grid));
        }
    }
}

fn para(ui: &mut Ui, parts: &[(&str, bool)]) {
    let mut job = egui::text::LayoutJob::default();
    let color = ui.visuals().text_color();
    for (t, b) in parts {
        job.append(t, 0.0, egui::TextFormat { font_id: if *b { bold(12.5) } else { egui::FontId::proportional(12.5) }, color, ..Default::default() });
    }
    job.wrap.max_width = ui.available_width();
    ui.add(egui::Label::new(job).wrap());
}

fn feed_status(ui: &mut Ui, s: &FirewallLogStatus) {
    if !s.connected {
        ui.label("Not connected. Connect to the router to see its firewall rules.");
        return;
    }
    let how = if s.feed == Some(FeedKind::Poll) { "polled every 5 seconds (this router can’t stream it)" } else { "streamed as it is written" };
    let mut a = format!("The router’s log is {how}");
    if let Some(t) = s.since {
        a.push_str(&format!(", since {}", format_time(t)));
    }
    a.push_str(". Firewall lines received: ");
    let mut c = String::new();
    if s.unparsed > 0 {
        c.push_str(&format!(" ({} not understood – shown as Log records with the raw message)", format_number(s.unparsed as f64)));
    }
    if let Some(t) = s.last_at {
        c.push_str(&format!(", the last at {}", format_date_time(t)));
    }
    c.push('.');
    let n = format_number(s.lines as f64);
    para(ui, &[(&a, false), (&n, true), (&c, false)]);
}
