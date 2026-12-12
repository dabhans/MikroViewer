// Test aid: with MV_TOUR=<folder> the app steps through its pages and dialogs on its own and saves
// a screenshot of each as PNG, then closes. Used to check the UI without clicking through it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::dialogs::{RouterForm, SettingsDialog};
use super::views::connections::Mode;
use super::{App, Form, Tab};
use crate::types::Theme;

pub struct Tour {
    dir: PathBuf,
    step: usize,
    at: Instant,
    shot: Option<Arc<Mutex<bool>>>,
    started: bool,
}

const STEPS: &[&str] = &[
    "overview",
    "connections",
    "connections-by-source",
    "logs",
    "logs-details",
    "dhcp",
    "interfaces",
    "system-log",
    "system-log-original",
    "settings",
    "about",
    "edit-router",
    "dark-overview",
    "dark-logs",
    "dark-connections",
];

impl Tour {
    pub fn from_env() -> Option<Tour> {
        let dir = PathBuf::from(std::env::var_os("MV_TOUR")?);
        let _ = std::fs::create_dir_all(&dir);
        Some(Tour { dir, step: 0, at: Instant::now() + Duration::from_secs(12), shot: None, started: false })
    }
}

fn setup(app: &mut App, name: &str) {
    app.form = None;
    app.settings_dialog = None;
    app.about = false;
    match name {
        "overview" => {
            app.settings.theme = Theme::Light;
            app.nav.tab = Tab::Overview;
        }
        "connections" => {
            app.nav.tab = Tab::Connections;
            app.nav.mode = Mode::List;
        }
        "connections-by-source" => app.nav.mode = Mode::Source,
        "logs" => {
            app.nav.mode = Mode::List;
            app.nav.tab = Tab::Logs;
        }
        "logs-details" => {
            if let Some(l) = app.logs.as_mut() {
                l.select_first();
            }
        }
        "dhcp" => app.nav.tab = Tab::Dhcp,
        "interfaces" => app.nav.tab = Tab::Interfaces,
        "system-log" => {
            app.nav.tab = Tab::SystemLog;
            app.prefs.syslog_original = false;
        }
        "system-log-original" => app.prefs.syslog_original = true,
        "settings" => {
            app.prefs.syslog_original = false;
            app.nav.tab = Tab::Overview;
            app.settings_dialog = Some(SettingsDialog::new(&app.b));
        }
        "about" => app.about = true,
        "edit-router" => {
            if let Some(p) = app.profiles.first() {
                app.form = Some((Form::Edit(p.id.clone()), RouterForm::new(Some(p.clone()))));
            }
        }
        "dark-overview" => {
            app.settings.theme = Theme::Dark;
            app.nav.tab = Tab::Overview;
        }
        "dark-logs" => app.nav.tab = Tab::Logs,
        "dark-connections" => app.nav.tab = Tab::Connections,
        _ => {}
    }
}

fn write_png(path: &PathBuf, w: usize, h: usize, rgba: &[u8]) -> std::io::Result<()> {
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    // Raw scanlines (filter 0), in stored (uncompressed) deflate blocks.
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let i = (y * w + x) * 4;
            raw.extend_from_slice(&rgba[i..i + 3]);
        }
    }
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out)
}

/// Runs one frame of the tour (called at the end of every frame).
pub fn tick(app: &mut App, ctx: &egui::Context) {
    let Some(tour) = app.tour.as_mut() else { return };
    ctx.request_repaint_after(Duration::from_millis(100));
    if let Some(done) = &tour.shot {
        if !*done.lock() {
            return;
        }
        tour.shot = None;
        tour.step += 1;
        tour.at = Instant::now();
        if tour.step >= STEPS.len() {
            // The dark steps change the theme; leave the saved one as it was at the start.
            app.settings.theme = Theme::Light;
            let mut saved = app.b.settings();
            saved.theme = Theme::Light;
            app.b.set_settings(saved);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let name = STEPS[tour.step];
        setup(app, name);
        return;
    }
    if !tour.started {
        tour.started = true;
        setup(app, STEPS[0]);
        return;
    }
    if Instant::now() < tour.at + Duration::from_millis(1800) {
        return;
    }
    let path = tour.dir.join(format!("{:02}-{}.png", tour.step + 1, STEPS[tour.step]));
    let done = Arc::new(Mutex::new(false));
    let d = done.clone();
    tour.shot = Some(done);
    let c = ctx.clone();
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
        let px: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
        let _ = write_png(&path, img.width(), img.height(), &px);
        *d.lock() = true;
        c.request_repaint();
    })));
}
