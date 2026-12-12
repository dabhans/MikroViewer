// MikroViewer, native version.
#![windows_subsystem = "windows"]

use std::sync::Arc;
use std::time::{Duration, Instant};

use mikroviewer::backend::{default_data_dir, Backend};

fn main() -> eframe::Result {
    let started = Instant::now();
    let data_dir = default_data_dir();
    if !mikroviewer::instance::claim(&data_dir) {
        return Ok(());
    }
    let backend = Arc::new(Backend::new(data_dir));
    backend.check_for_updates_after(Duration::from_secs(8));
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../build/icon.png")).expect("icon");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("MikroViewer").with_icon(icon).with_inner_size([1380.0, 829.0]).with_min_inner_size([1000.0, 589.0]).with_active(std::env::var_os("MV_START_INACTIVE").is_none()),
        ..Default::default()
    };
    let b = backend.clone();
    let res = eframe::run_native("MikroViewer", options, Box::new(move |cc| Ok(Box::new(mikroviewer::ui::App::new(cc, b, started)))));
    backend.shutdown();
    backend.install_update(backend.restart_requested());
    res
}
