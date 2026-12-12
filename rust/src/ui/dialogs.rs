// Dialogs: Add/Edit Router, Settings, About, and the modal frame they share.

use egui::{vec2, Context, Id, Margin, RichText, Sense, Stroke, Ui};

use crate::backend::{Backend, Pending};
use crate::format::format_bytes;
use crate::settings::{RETENTION_CHOICES, SIZE_CHOICES};
use crate::types::*;

use super::theme::{bold, Palette};
use super::widgets::{button, button_enabled, button_group, close_button, danger, input, password_input, primary, select};

/// A modal dialog with a title bar. Returns false once it should close (×, Escape, a click outside).
pub fn modal(ctx: &Context, p: &Palette, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui, &mut bool)) -> bool {
    let mut open = true;
    let frame = egui::Frame::new().fill(p.panel).stroke(Stroke::new(1.0, p.popup_border)).shadow(ctx.global_style().visuals.window_shadow);
    #[allow(deprecated)]
    let id = Id::new(id);
    let r = egui::Modal::new(id).frame(frame).backdrop_color(p.backdrop).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 0.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
        ui.painter().rect_filled(head, 0.0, p.panel_head);
        ui.painter().hline(head.x_range(), head.bottom() - 0.5, Stroke::new(1.0, p.grid));
        ui.painter().text(egui::pos2(head.left() + 12.0, head.center().y), egui::Align2::LEFT_CENTER, title, bold(12.5), p.text);
        let mut close_ui = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(vec2(4.0, 3.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if close_button(&mut close_ui, p).clicked() {
            open = false;
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        body(ui, &mut open);
    });
    if r.should_close() {
        open = false;
    }
    open
}

/// The buttons along the bottom of a dialog.
pub fn foot(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    let w = ui.available_width();
    let (line, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, p.grid));
    egui::Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(w - 24.0);
        ui.horizontal(add);
    });
}

fn body_frame<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new().inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 4 }).show(ui, add).inner
}

fn label_col(ui: &mut Ui, p: &Palette, text: &str) {
    ui.allocate_ui_with_layout(vec2(110.0, 26.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_size(vec2(110.0, 26.0));
        ui.label(RichText::new(text).color(p.text2));
    });
}

// ---------- Add / Edit Router ----------

const DEFAULT_PORT: &str = "8728";
const DEFAULT_TLS_PORT: &str = "8729";

pub struct RouterForm {
    pub profile: Option<RouterProfile>,
    name: String,
    host: String,
    port: String,
    username: String,
    password: String,
    password_touched: bool,
    use_tls: bool,
    auto_connect: bool,
    reset_fingerprint: bool,
    test: Option<Pending<TestResult>>,
    result: Option<(bool, String)>,
    confirm_delete: bool,
    focus_first: bool,
}

pub enum FormAction {
    None,
    Close,
    Saved(RouterProfile, bool),
    Deleted(String),
}

impl RouterForm {
    pub fn new(profile: Option<RouterProfile>) -> Self {
        let p = profile.as_ref();
        RouterForm {
            name: p.map(|p| p.name.clone()).unwrap_or_default(),
            host: p.map(|p| p.host.clone()).unwrap_or_default(),
            port: p.map(|p| p.port.to_string()).unwrap_or(DEFAULT_PORT.into()),
            username: p.map(|p| p.username.clone()).unwrap_or("admin".into()),
            password: String::new(),
            password_touched: p.is_none(),
            use_tls: p.is_some_and(|p| p.use_tls),
            auto_connect: p.map(|p| p.auto_connect).unwrap_or(true),
            reset_fingerprint: false,
            test: None,
            result: None,
            confirm_delete: false,
            focus_first: p.is_none(),
            profile,
        }
    }

    fn input(&self) -> ProfileInput {
        ProfileInput {
            id: self.profile.as_ref().map(|p| p.id.clone()),
            name: self.name.clone(),
            host: self.host.clone(),
            port: self.port.parse().unwrap_or(0),
            username: self.username.clone(),
            password: self.password_touched.then(|| self.password.clone()),
            use_tls: self.use_tls,
            auto_connect: self.auto_connect,
            reset_fingerprint: self.reset_fingerprint,
        }
    }

    pub fn show(&mut self, ctx: &Context, p: &Palette, b: &Backend, title: &str) -> FormAction {
        if let Some(r) = self.test.as_ref().and_then(|t| t.take()) {
            self.test = None;
            let details: Vec<String> = [r.board.clone(), r.version.as_ref().map(|v| format!("RouterOS {v}"))].into_iter().flatten().collect();
            self.result = Some(if r.ok {
                (true, format!("Connected to {}{}", r.identity.unwrap_or_default(), if details.is_empty() { String::new() } else { format!(" ({})", details.join(", ")) }))
            } else {
                (false, r.error.unwrap_or("Connection failed".into()))
            });
        }
        let mut action = FormAction::None;
        let open = modal(ctx, p, "router-form", title, 420.0, |ui, open| {
            body_frame(ui, |ui| {
                egui::Grid::new("rf").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                    let w = 270.0;
                    label_col(ui, p, "Name");
                    let r = input(ui, p, &mut self.name, "Optional", w, false);
                    if self.focus_first {
                        r.request_focus();
                        self.focus_first = false;
                    }
                    ui.end_row();
                    label_col(ui, p, "Address");
                    input(ui, p, &mut self.host, "192.168.88.1", w, false);
                    ui.end_row();
                    label_col(ui, p, "Port");
                    if input(ui, p, &mut self.port, "", 90.0, false).changed() {
                        self.port.retain(|c| c.is_ascii_digit());
                    }
                    ui.end_row();
                    label_col(ui, p, "Username");
                    input(ui, p, &mut self.username, "", w, false);
                    ui.end_row();
                    label_col(ui, p, "Password");
                    let hint = if self.profile.is_some() && !self.password_touched { "Unchanged" } else { "" };
                    if password_input(ui, p, &mut self.password, hint, w).changed() {
                        self.password_touched = true;
                    }
                    ui.end_row();
                });
                ui.add_space(4.0);
                let before = self.use_tls;
                ui.checkbox(&mut self.use_tls, "Use TLS (api-ssl)");
                if self.use_tls != before {
                    // Only swap the default port – a custom port is kept.
                    if self.use_tls && self.port == DEFAULT_PORT {
                        self.port = DEFAULT_TLS_PORT.into();
                    }
                    if !self.use_tls && self.port == DEFAULT_TLS_PORT {
                        self.port = DEFAULT_PORT.into();
                    }
                }
                ui.checkbox(&mut self.auto_connect, "Connect at startup");
                if self.use_tls && self.profile.as_ref().is_some_and(|p| p.tls_fingerprint.is_some()) {
                    ui.checkbox(&mut self.reset_fingerprint, "Reset saved certificate");
                }
                if let Some((ok, text)) = &self.result {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(RichText::new(text).color(if *ok { p.ok } else { p.err })).wrap());
                }
                ui.add_space(4.0);
            });
            let mut submit = ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.host.is_empty() && self.test.is_none();
            foot(ui, p, |ui| {
                if self.profile.is_some() {
                    let r = danger(ui, p, if self.confirm_delete { "Confirm delete" } else { "Delete" }, true);
                    if r.clicked() {
                        if self.confirm_delete {
                            if let Some(pr) = &self.profile {
                                action = FormAction::Deleted(pr.id.clone());
                            }
                        } else {
                            self.confirm_delete = true;
                        }
                    }
                    if self.confirm_delete && ui.input(|i| i.pointer.any_click()) && !r.hovered() {
                        self.confirm_delete = false;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let busy = self.test.is_some();
                    if primary(ui, p, "OK", !self.host.is_empty() && !busy).clicked() {
                        submit = true;
                    }
                    if button(ui, "Cancel").clicked() {
                        *open = false;
                    }
                    if button_enabled(ui, if busy { "Testing…" } else { "Test" }, !self.host.is_empty() && !busy).clicked() {
                        self.result = None;
                        self.test = Some(b.test_profile(&self.input()));
                    }
                });
            });
            if submit {
                self.result = None;
                match b.save_profile(&self.input()) {
                    Ok(profile) => action = FormAction::Saved(profile, self.profile.is_none()),
                    Err(e) => self.result = Some((false, e)),
                }
            }
        });
        if !open && matches!(action, FormAction::None) {
            return FormAction::Close;
        }
        action
    }
}

// ---------- Settings ----------

pub struct SettingsDialog {
    storage: Option<u64>,
    loading: Option<Pending<u64>>,
    confirm_delete: bool,
}

impl SettingsDialog {
    pub fn new(b: &Backend) -> Self {
        SettingsDialog { storage: None, loading: Some(b.log_storage()), confirm_delete: false }
    }

    /// Returns false when closed.
    pub fn show(&mut self, ctx: &Context, p: &Palette, b: &Backend, settings: &mut Settings) -> bool {
        if let Some(v) = self.loading.as_ref().and_then(|l| l.take()) {
            self.storage = Some(v);
            self.loading = None;
        }
        modal(ctx, p, "settings", "Settings", 520.0, |ui, open| {
            body_frame(ui, |ui| {
                let section = |ui: &mut Ui, t: &str| {
                    ui.add_space(2.0);
                    ui.label(RichText::new(t).font(bold(12.5)));
                };
                section(ui, "Appearance");
                ui.horizontal(|ui| {
                    label_col(ui, p, "Theme");
                    let mut theme = settings.theme;
                    if button_group(ui, p, &mut theme, &[(Theme::Light, "Light"), (Theme::Dark, "Dark")]) {
                        *settings = b.set_settings(Settings { theme, ..settings.clone() });
                    }
                });
                ui.add_space(6.0);
                section(ui, "Logs");
                let mut changed_limit = false;
                ui.horizontal(|ui| {
                    label_col(ui, p, "Keep logs for");
                    let opts: Vec<(u32, String)> = RETENTION_CHOICES.iter().map(|d| (*d, if *d == 1 { "1 day".into() } else { format!("{d} days") })).collect();
                    if let Some(d) = select(ui, "retention", &settings.log_retention_days, &opts, 120.0) {
                        *settings = b.set_settings(Settings { log_retention_days: d, ..settings.clone() });
                        changed_limit = true;
                    }
                });
                ui.horizontal(|ui| {
                    label_col(ui, p, "Use at most");
                    let label = |mb: u32| match mb {
                        0 => "No limit".to_string(),
                        m if m >= 1024 => format!("{} GB", m / 1024),
                        m => format!("{m} MB"),
                    };
                    let opts: Vec<(u32, String)> = SIZE_CHOICES.iter().map(|m| (*m, label(*m))).collect();
                    if let Some(m) = select(ui, "size", &settings.log_max_mb, &opts, 120.0) {
                        *settings = b.set_settings(Settings { log_max_mb: m, ..settings.clone() });
                        changed_limit = true;
                    }
                });
                if changed_limit {
                    // Old logs are deleted when a limit goes down; show the space they take again.
                    self.loading = Some(b.log_storage());
                }
                ui.label(RichText::new("When either limit is reached, the oldest logs are deleted.").color(p.muted));
                ui.horizontal(|ui| {
                    label_col(ui, p, "Storage");
                    ui.label(self.storage.map(|s| format_bytes(s as f64)).unwrap_or("…".into()));
                });
                ui.horizontal(|ui| {
                    if button(ui, "Open folder").clicked() {
                        b.open_log_folder();
                    }
                    let r = danger(ui, p, if self.confirm_delete { "Confirm delete" } else { "Delete logs" }, self.storage != Some(0));
                    if r.clicked() {
                        if self.confirm_delete {
                            self.confirm_delete = false;
                            b.delete_logs();
                            self.loading = Some(b.log_storage());
                        } else {
                            self.confirm_delete = true;
                        }
                    } else if self.confirm_delete && ui.input(|i| i.pointer.any_click()) && !r.hovered() {
                        self.confirm_delete = false;
                    }
                });
                ui.add_space(4.0);
            });
            foot(ui, p, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, "Close").clicked() {
                        *open = false;
                    }
                });
            });
        })
    }
}

// ---------- About ----------

/// Returns false when closed.
pub fn about(ctx: &Context, p: &Palette, b: &Backend) -> bool {
    let status = b.update_status();
    modal(ctx, p, "about", "About", 520.0, |ui, open| {
        body_frame(ui, |ui| {
            egui::Grid::new("about").num_columns(2).spacing([8.0, 8.0]).show(ui, |ui| {
                label_col(ui, p, "Product");
                ui.label("MikroViewer");
                ui.end_row();
                label_col(ui, p, "Version");
                ui.label(crate::updater::VERSION);
                ui.end_row();
                label_col(ui, p, "Updates");
                ui.horizontal(|ui| {
                    let check = |ui: &mut Ui, enabled: bool| {
                        if button_enabled(ui, "Check for updates", enabled).clicked() {
                            b.check_for_updates();
                        }
                    };
                    match &status {
                        UpdateStatus::Checking => {
                            ui.label(RichText::new("Checking…").color(p.muted));
                        }
                        UpdateStatus::Available { version } => {
                            ui.label(format!("Version {version} is available."));
                            if crate::updater::installed() {
                                if primary(ui, p, "Download and install", true).clicked() {
                                    b.download_update();
                                }
                            } else if primary(ui, p, "Download", true).clicked() {
                                crate::backend::open_url(&crate::updater::release_page(version));
                            }
                        }
                        UpdateStatus::Downloading { done, .. } => {
                            ui.add(egui::ProgressBar::new(*done).desired_width(180.0).desired_height(8.0).fill(p.accent));
                            ui.label(format!("{:.0} %", done * 100.0));
                        }
                        UpdateStatus::Ready { version, .. } => {
                            ui.label(format!("Version {version} is ready."));
                            if primary(ui, p, "Restart and install", true).clicked() {
                                b.request_restart();
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        UpdateStatus::None => {
                            ui.label("You have the latest version.");
                            check(ui, true);
                        }
                        UpdateStatus::Error { version, error } => {
                            ui.label(RichText::new(error).color(p.err));
                            if version.is_none() {
                                check(ui, true);
                            } else if button(ui, "Try again").clicked() {
                                b.download_update();
                            }
                        }
                        UpdateStatus::Idle => check(ui, true),
                    }
                });
                ui.end_row();
            });
            ui.add_space(4.0);
        });
        foot(ui, p, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, "Close").clicked() {
                    *open = false;
                }
            });
        });
    })
}
