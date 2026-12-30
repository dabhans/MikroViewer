// The window: navigation on the left (routers, pages, Settings and About), the page on the right.

pub mod charts;
pub mod dialogs;
pub mod table;
pub mod theme;
mod tour;
pub mod views;
pub mod widgets;

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{pos2, vec2, Align2, Color32, Frame, Margin, Rect, RichText, Sense, Stroke, Ui};

use crate::backend::Backend;
use crate::session::RouterView;
use crate::settings::UiPrefs;
use crate::types::*;
use dialogs::{FormAction, RouterForm, SettingsDialog};
use theme::{bold, palette, regular, Palette};
use views::connections::{ConnectionsView, Mode};
use views::dhcp::DhcpView;
use views::interfaces::InterfacesView;
use views::logs::LogsView;
use views::overview::OverviewView;
use views::routerlog::RouterLogView;
use widgets::{notice, primary, props, right_aligned, NoticeKind};

pub fn hash_of<T: Hash + ?Sized>(v: &T) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Connections,
    Logs,
    Dhcp,
    Interfaces,
    SystemLog,
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Overview, Tab::Connections, Tab::Logs, Tab::Dhcp, Tab::Interfaces, Tab::SystemLog];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Overview => "Overview",
            Tab::Connections => "Connections",
            Tab::Logs => "Logs",
            Tab::Dhcp => "DHCP Leases",
            Tab::Interfaces => "Interfaces",
            Tab::SystemLog => "System Log",
        }
    }
    /// The id the Electron version stores ("mv.tab").
    pub fn id(self) -> &'static str {
        match self {
            Tab::Overview => "overview",
            Tab::Connections => "connections",
            Tab::Logs => "logs",
            Tab::Dhcp => "dhcp",
            Tab::Interfaces => "interfaces",
            Tab::SystemLog => "log",
        }
    }
    pub fn from_id(s: &str) -> Option<Tab> {
        Tab::ALL.into_iter().find(|t| t.id() == s)
    }
    /// Pages that work from stored data, without a connection.
    pub fn offline(self) -> bool {
        matches!(self, Tab::Logs | Tab::SystemLog)
    }
}

/// What a page asks the window to do.
pub enum Action {
    Tab(Tab),
    /// Connections, filtered by this search.
    ShowConnections(String),
    ConnectionsMode(Mode),
    Edit(String),
    Disconnect(String),
}

/// Where the user is – what the mouse's back button returns to.
#[derive(Clone, PartialEq)]
struct Nav {
    tab: Tab,
    search: String,
    mode: Mode,
}

const HISTORY_MAX: usize = 50;

enum Form {
    New,
    Edit(String),
}

pub struct App {
    b: Arc<Backend>,
    settings: Settings,
    applied_theme: Option<Theme>,
    prefs: UiPrefs,
    prefs_saved: UiPrefs,
    prefs_file: PathBuf,
    profiles: Vec<RouterProfile>,
    profiles_version: u64,
    selected: Option<String>,
    nav: Nav,
    back: Vec<Nav>,
    forward: Vec<Nav>,
    last_step: Instant,
    overview: OverviewView,
    connections: ConnectionsView,
    dhcp: DhcpView,
    interfaces: InterfacesView,
    logs: Option<LogsView>,
    syslog: Option<RouterLogView>,
    form: Option<(Form, RouterForm)>,
    settings_dialog: Option<SettingsDialog>,
    about: bool,
    started: Instant,
    first_frame: bool,
    /// MV_STARTUP_TRACE: frames and time spent in `ui` since the last report.
    trace: Option<(Instant, u32, Duration)>,
    tour: Option<tour::Tour>,
}

pub fn display_name(p: &RouterProfile, summary: &RouterSummary) -> String {
    if !p.name.is_empty() {
        p.name.clone()
    } else {
        summary.identity.clone().unwrap_or_else(|| p.host.clone())
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, b: Arc<Backend>, started: Instant) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        // Data arrives from every router several times a second; requests that come within 200 ms
        // of each other are merged into one frame.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("mv-repaint".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(200));
                    while rx.try_recv().is_ok() {}
                    ctx.request_repaint();
                }
            })
            .expect("repaint thread");
        b.set_repaint(move || {
            let _ = tx.send(());
        });
        let prefs_file = b.inner.data_dir.join("ui.json");
        let prefs = UiPrefs::load(&prefs_file);
        let profiles = b.list_profiles();
        let selected = prefs.selected.clone().filter(|s| profiles.iter().any(|p| &p.id == s)).or_else(|| profiles.first().map(|p| p.id.clone()));
        let tab = prefs.tab.as_deref().and_then(Tab::from_id).unwrap_or(Tab::Overview);
        let settings = b.settings();
        b.start();
        App {
            settings,
            applied_theme: None,
            prefs_saved: prefs.clone(),
            prefs,
            prefs_file,
            profiles_version: b.profiles_version(),
            profiles,
            selected,
            nav: Nav { tab, search: String::new(), mode: Mode::List },
            back: Vec::new(),
            forward: Vec::new(),
            last_step: Instant::now() - Duration::from_secs(1),
            overview: OverviewView::default(),
            connections: ConnectionsView::default(),
            dhcp: DhcpView::default(),
            interfaces: InterfacesView::default(),
            logs: None,
            syslog: None,
            form: None,
            settings_dialog: None,
            about: false,
            started,
            first_frame: true,
            trace: std::env::var_os("MV_STARTUP_TRACE").map(|_| (Instant::now(), 0, Duration::ZERO)),
            tour: tour::Tour::from_env(),
            b,
        }
    }

    /// Goes somewhere else; Back (mouse button, Alt+Left) returns.
    fn navigate(&mut self, next: Nav) {
        if next == self.nav {
            return;
        }
        self.back.push(self.nav.clone());
        if self.back.len() > HISTORY_MAX {
            self.back.remove(0);
        }
        self.forward.clear();
        self.nav = next;
    }

    fn step(&mut self, back: bool) {
        // One press can arrive as both a mouse button and a key on some systems.
        if self.last_step.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_step = Instant::now();
        let next = if back { self.back.pop() } else { self.forward.pop() };
        if let Some(n) = next {
            let cur = std::mem::replace(&mut self.nav, n);
            if back { self.forward.push(cur) } else { self.back.push(cur) }
        }
    }

    fn set_tab(&mut self, tab: Tab) {
        let n = Nav { tab, ..self.nav.clone() };
        self.navigate(n);
    }

    fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.nav.search.clear();
            self.connections.reset();
            self.selected = Some(id.to_string());
        }
    }

    fn handle(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Tab(t) => self.set_tab(t),
                Action::ShowConnections(ip) => self.navigate(Nav { tab: Tab::Connections, search: ip, mode: Mode::List }),
                Action::ConnectionsMode(m) => {
                    let n = Nav { mode: m, ..self.nav.clone() };
                    self.navigate(n);
                }
                Action::Edit(id) => self.open_form(Some(id)),
                Action::Disconnect(id) => self.b.disconnect(&id),
            }
        }
    }

    fn open_form(&mut self, id: Option<String>) {
        match id {
            None => self.form = Some((Form::New, RouterForm::new(None))),
            Some(id) => {
                if let Some(p) = self.profiles.iter().find(|p| p.id == id) {
                    self.form = Some((Form::Edit(id), RouterForm::new(Some(p.clone()))));
                }
            }
        }
    }

    fn nav_panel(&mut self, ui: &mut Ui, p: &Palette, views: &[(String, RouterView)], live: bool) {
        let mut select: Option<String> = None;
        let mut edit: Option<String> = None;
        let mut tab: Option<Tab> = None;
        let w = ui.available_width();
        let section = |ui: &mut Ui, text: &str| -> Rect {
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(vec2(w, 30.0), Sense::hover());
            ui.painter().text(pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, text.to_uppercase(), bold(11.0), p.nav_muted);
            r
        };
        let item = |ui: &mut Ui, active: bool, enabled: bool| -> (Rect, egui::Response) {
            let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), if enabled { Sense::click() } else { Sense::hover() });
            if active {
                ui.painter().rect_filled(r, 0.0, p.nav_active);
            } else if enabled && resp.hovered() {
                ui.painter().rect_filled(r, 0.0, p.nav_hover);
            }
            (r, resp)
        };

        // Footer: a line, then Settings and About with the same space above and below.
        let foot_pad = 6.0;
        let bottom_h = 1.0 + 2.0 * 28.0 + 2.0 * foot_pad;
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let scroll_h = ui.available_height() - bottom_h;
        ui.allocate_ui(vec2(w, scroll_h), |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let head = section(ui, "Routers");
                // The add button (+)
                let add = Rect::from_center_size(pos2(head.right() - 19.0, head.center().y), vec2(22.0, 22.0));
                let add_resp = ui.interact(add, ui.scope_id().with("add-router"), Sense::click());
                if add_resp.hovered() {
                    ui.painter().rect_filled(add, 0.0, p.nav_hover);
                }
                let c = add.center();
                ui.painter().line_segment([c - vec2(4.5, 0.0), c + vec2(4.5, 0.0)], Stroke::new(1.5, p.nav_text));
                ui.painter().line_segment([c - vec2(0.0, 4.5), c + vec2(0.0, 4.5)], Stroke::new(1.5, p.nav_text));
                if add_resp.on_hover_text("Add router").clicked() {
                    self.form = Some((Form::New, RouterForm::new(None)));
                }
                if self.profiles.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(RichText::new("None").color(p.nav_muted));
                    });
                    ui.add_space(4.0);
                }
                for (prof, (_, v)) in self.profiles.iter().zip(views) {
                    let active = self.selected.as_deref() == Some(prof.id.as_str());
                    let st = v.status.state;
                    let (r, resp) = item(ui, active, true);
                    let dot = match st {
                        SessionState::Connected => Color32::from_rgb(0x3c, 0xb1, 0x5d),
                        SessionState::Connecting | SessionState::Reconnecting => Color32::from_rgb(0xe3, 0xa2, 0x1a),
                        SessionState::Error => Color32::from_rgb(0xe0, 0x48, 0x48),
                        SessionState::Disconnected => Color32::from_rgb(0x7d, 0x88, 0x96),
                    };
                    ui.painter().circle_filled(pos2(r.left() + 16.0, r.center().y), 4.0, dot);
                    let mut right = r.right() - 10.0;
                    if st == SessionState::Connected {
                        if let Some(cpu) = v.summary.cpu_load {
                            let t = ui.painter().text(pos2(right, r.center().y), Align2::RIGHT_CENTER, format!("{} %", cpu.round()), regular(11.0), if active { Color32::from_rgb(0xd6, 0xe4, 0xf5) } else { p.nav_muted });
                            right = t.left() - 6.0;
                        }
                    }
                    let name_r = Rect::from_min_max(pos2(r.left() + 28.0, r.top()), pos2(right, r.bottom()));
                    table::paint_text(ui.painter(), name_r, &display_name(prof, &v.summary), regular(12.5), if active { Color32::WHITE } else { p.nav_text });
                    if resp.clicked() {
                        select = Some(prof.id.clone());
                    }
                    if resp.double_clicked() {
                        edit = Some(prof.id.clone());
                    }
                    let busy = matches!(st, SessionState::Connected | SessionState::Connecting | SessionState::Reconnecting);
                    let resp = resp.on_hover_text(format!("{}:{} – {}", prof.host, prof.port, st.label()));
                    resp.context_menu(|ui| {
                        ui.set_min_width(140.0);
                        if busy {
                            if ui.button("Disconnect").clicked() {
                                self.b.disconnect(&prof.id);
                                ui.close();
                            }
                        } else if ui.button("Connect").clicked() {
                            self.b.connect(&prof.id);
                            ui.close();
                        }
                        if ui.button("Edit…").clicked() {
                            edit = Some(prof.id.clone());
                            ui.close();
                        }
                    });
                }

                section(ui, "Monitor");
                let has_profile = self.selected.is_some();
                for t in Tab::ALL {
                    let enabled = live || (has_profile && t.offline());
                    let active = self.nav.tab == t && enabled;
                    let (r, resp) = item(ui, active, enabled);
                    let color = if active {
                        Color32::WHITE
                    } else if enabled {
                        p.nav_text
                    } else {
                        p.nav_disabled
                    };
                    ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, t.label(), regular(12.5), color);
                    if resp.clicked() {
                        tab = Some(t);
                    }
                }
            });
        });

        let (line, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
        ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, p.nav_hover));
        ui.add_space(foot_pad);
        let (r, resp) = item(ui, false, true);
        ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, "Settings", regular(12.5), p.nav_text);
        if resp.clicked() {
            self.settings_dialog = Some(SettingsDialog::new(&self.b));
        }
        let (r, resp) = item(ui, false, true);
        ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, "About", regular(12.5), p.nav_text);
        if matches!(self.b.update_status(), UpdateStatus::Available { .. } | UpdateStatus::Ready { .. }) {
            let g = ui.painter().layout_no_wrap("Update".into(), bold(10.5), Color32::WHITE);
            let badge = Rect::from_min_size(pos2(r.left() + 62.0, r.center().y - 8.0), vec2(g.size().x + 12.0, 16.0));
            ui.painter().rect_filled(badge, 2.0, p.nav_active);
            ui.painter().galley(pos2(badge.left() + 6.0, badge.center().y - g.size().y / 2.0), g, Color32::WHITE);
        }
        if resp.clicked() {
            self.about = true;
        }

        if let Some(id) = select {
            self.select(&id);
        }
        if let Some(id) = edit {
            self.open_form(Some(id));
        }
        if let Some(t) = tab {
            self.set_tab(t);
        }
    }

    fn page(&mut self, ui: &mut Ui, p: &'static Palette, profile: &RouterProfile, v: &RouterView, live: bool) {
        let mut actions = Vec::new();
        let state = v.status.state;
        let connected = state == SessionState::Connected;
        match self.nav.tab {
            Tab::Logs => {
                if self.logs.as_ref().map(|l| l.router()) != Some(profile.id.as_str()) {
                    self.logs = Some(LogsView::new(&profile.id, &self.prefs));
                }
                self.logs.as_mut().unwrap().show(ui, p, &self.b, connected, &mut self.prefs);
            }
            Tab::SystemLog => {
                if self.syslog.as_ref().map(|l| l.router()) != Some(profile.id.as_str()) {
                    self.syslog = Some(RouterLogView::new(&profile.id));
                }
                self.syslog.as_mut().unwrap().show(ui, p, &self.b, v, &mut self.prefs);
            }
            tab if live => {
                if state == SessionState::Reconnecting {
                    reconnect_notice(ui, p, &self.b, profile, v);
                }
                match tab {
                    Tab::Overview => self.overview.show(ui, p, v, profile, &mut actions),
                    Tab::Connections => {
                        let mut search = self.nav.search.clone();
                        let mut mode = self.nav.mode;
                        self.connections.show(ui, p, v, &mut search, &mut mode, &mut actions);
                        // Typing in the search box isn't a step of its own in the history.
                        self.nav.search = search;
                    }
                    Tab::Dhcp => self.dhcp.show(ui, p, v, &mut actions),
                    Tab::Interfaces => self.interfaces.show(ui, p, v),
                    _ => {}
                }
            }
            _ => connect_panel(ui, p, &self.b, profile, v, &mut actions),
        }
        self.handle(actions);
    }
}

fn countdown(v: &RouterView) -> u64 {
    v.status.next_retry_at.map(|t| ((t - now_ms()).max(0) as f64 / 1000.0).ceil() as u64).unwrap_or(0)
}

fn reconnect_notice(ui: &mut Ui, p: &Palette, b: &Backend, profile: &RouterProfile, v: &RouterView) {
    let secs = countdown(v);
    notice(ui, p, NoticeKind::Info, |ui| {
        let err = v.status.error.as_ref().map(|e| format!(": {e}")).unwrap_or_default();
        ui.label(format!("Connection lost{err}. {}", if secs > 0 { format!("Retrying in {secs} s.") } else { "Reconnecting…".into() }));
        right_aligned(ui, |ui| {
            if widgets::button(ui, "Stop").clicked() {
                b.disconnect(&profile.id);
            }
        });
    });
    ui.ctx().request_repaint_after(Duration::from_millis(500));
}

fn centered_panel(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let avail = ui.available_rect_before_wrap();
    let w = width.min(avail.width() - 24.0);
    let r = Rect::from_min_size(pos2(avail.center().x - w / 2.0, avail.top() + (avail.height() * 0.18).min(140.0)), vec2(w, 10.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(r.min, pos2(r.right(), avail.bottom()))));
    add(&mut child);
}

fn connect_panel(ui: &mut Ui, p: &Palette, b: &Backend, profile: &RouterProfile, v: &RouterView, actions: &mut Vec<Action>) {
    let st = v.status.state;
    let busy = matches!(st, SessionState::Connecting | SessionState::Reconnecting);
    let secs = countdown(v);
    if st == SessionState::Reconnecting {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    centered_panel(ui, 420.0, |ui| {
        widgets::panel(ui, p, &display_name(profile, &v.summary), |_| {}, |ui| {
            props(ui, p, "connect", |r| {
                r.row("Address", format!("{}:{}{}", profile.host, profile.port, if profile.use_tls { " (TLS)" } else { "" }));
                r.row("Status", if st == SessionState::Reconnecting && secs > 0 { format!("Retrying in {secs} s") } else { st.label().to_string() });
            });
            ui.add_space(4.0);
            if let Some(e) = &v.status.error {
                widgets::notice_text(ui, p, NoticeKind::Error, e);
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                if busy {
                    if widgets::button(ui, "Cancel").clicked() {
                        b.disconnect(&profile.id);
                    }
                } else if primary(ui, p, "Connect", true).clicked() {
                    b.connect(&profile.id);
                }
                if widgets::button(ui, "Edit").clicked() {
                    actions.push(Action::Edit(profile.id.clone()));
                }
            });
        });
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let frame_started = Instant::now();
        let ctx = ui.ctx().clone();
        if self.applied_theme != Some(self.settings.theme) {
            theme::apply(&ctx, self.settings.theme);
            self.applied_theme = Some(self.settings.theme);
        }
        let p = palette(self.settings.theme);

        if self.b.profiles_version() != self.profiles_version {
            self.profiles_version = self.b.profiles_version();
            self.profiles = self.b.list_profiles();
            if self.selected.as_ref().is_none_or(|s| !self.profiles.iter().any(|p| &p.id == s)) {
                self.selected = self.profiles.first().map(|p| p.id.clone());
            }
        }

        // Mouse back/forward buttons and Alt+Left/Right.
        let (back, fwd) = ui.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Extra1) || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)),
                i.pointer.button_pressed(egui::PointerButton::Extra2) || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight)),
            )
        });
        if back {
            self.step(true);
        }
        if fwd {
            self.step(false);
        }

        let views: Vec<(String, RouterView)> = self.profiles.iter().map(|p| (p.id.clone(), self.b.view(&p.id))).collect();
        let profile = self.selected.as_ref().and_then(|s| self.profiles.iter().find(|p| &p.id == s)).cloned();
        let view = profile.as_ref().and_then(|pr| views.iter().find(|v| v.0 == pr.id)).map(|v| v.1.clone()).unwrap_or_default();
        let live = profile.is_some() && (view.status.state == SessionState::Connected || (view.status.state == SessionState::Reconnecting && view.overview.is_some()));

        egui::Panel::left("nav").exact_size(200.0).resizable(false).frame(Frame::new().fill(p.nav)).show_separator_line(false).show(ui, |ui| {
            self.nav_panel(ui, p, &views, live);
        });
        egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin { left: 12, right: 12, top: 10, bottom: 12 })).show(ui, |ui| match &profile {
            None => centered_panel(ui, 360.0, |ui| {
                widgets::panel(ui, p, "No routers configured", |_| {}, |ui| {
                    if primary(ui, p, "Add Router", true).clicked() {
                        self.form = Some((Form::New, RouterForm::new(None)));
                    }
                });
            }),
            Some(pr) => self.page(ui, p, pr, &view, live),
        });

        // Dialogs
        if let Some((kind, form)) = self.form.as_mut() {
            let title = match kind {
                Form::New => "Add Router".to_string(),
                Form::Edit(id) => {
                    let summary = views.iter().find(|v| &v.0 == id).map(|v| v.1.summary.clone()).unwrap_or_default();
                    format!("Edit Router – {}", form.profile.as_ref().map(|p| display_name(p, &summary)).unwrap_or_default())
                }
            };
            match form.show(&ctx, p, &self.b, &title) {
                FormAction::None => {}
                FormAction::Close => self.form = None,
                FormAction::Saved(profile, is_new) => {
                    self.form = None;
                    self.profiles = self.b.list_profiles();
                    self.profiles_version = self.b.profiles_version();
                    if is_new {
                        self.select(&profile.id);
                        self.b.connect(&profile.id);
                    }
                }
                FormAction::Deleted(id) => {
                    self.form = None;
                    self.b.delete_profile(&id);
                }
            }
        }
        if let Some(d) = self.settings_dialog.as_mut() {
            if !d.show(&ctx, p, &self.b, &mut self.settings) {
                self.settings_dialog = None;
            }
        }
        if self.about && !dialogs::about(&ctx, p, &self.b) {
            self.about = false;
        }

        // Remember the page, the router and the Logs settings.
        self.prefs.tab = Some(self.nav.tab.id().to_string());
        self.prefs.selected = self.selected.clone();
        if self.prefs != self.prefs_saved {
            self.prefs.save(&self.prefs_file);
            self.prefs_saved = self.prefs.clone();
        }

        tour::tick(self, &ctx);

        if self.first_frame {
            self.first_frame = false;
            if std::env::var_os("MV_STARTUP_TRACE").is_some() {
                eprintln!("first-frame-ms {:.1}", self.started.elapsed().as_secs_f64() * 1000.0);
            }
        }
        if let Some((since, frames, spent)) = &mut self.trace {
            *frames += 1;
            *spent += frame_started.elapsed();
            if since.elapsed() >= Duration::from_secs(10) {
                let secs = since.elapsed().as_secs_f64();
                eprintln!("tab {:?} frames-per-s {:.1} ui-ms-per-frame {:.2}", self.prefs.tab, *frames as f64 / secs, spent.as_secs_f64() * 1000.0 / (*frames).max(1) as f64);
                *since = Instant::now();
                *frames = 0;
                *spent = Duration::ZERO;
            }
        }
    }
}
