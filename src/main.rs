//! RustWatch: a desktop CCTV viewer and security dashboard.
//!
//! Entry point: starts a Tokio runtime for camera workers, then opens the
//! egui window. The UI thread never blocks on video decoding.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod camera;
mod db;
mod discovery;
mod integrity;
mod paths;
mod ui;
mod webview;

use eframe::egui;

fn main() -> eframe::Result<()> {
    // Load the application icon from the embedded logo.
    let icon_bytes = include_bytes!("../assets/RustWatch.png");
    let icon_image = image::load_from_memory(icon_bytes)
        .expect("could not decode application icon")
        .to_rgba8();
    let (icon_w, icon_h) = icon_image.dimensions();
    let icon = egui::IconData {
        rgba: icon_image.into_raw(),
        width: icon_w,
        height: icon_h,
    };

    // Keep data next to the exe. Copy an old database from the current folder
    // to the data folder on first start.
    paths::migrate_legacy();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("rustwatch-worker")
        .enable_all()
        .build()
        .expect("failed to start Tokio runtime");

    let options = eframe::NativeOptions {
        // Do not set an inner size here: on Windows, a start-up resize can undo
        // the maximized state, so the window would open at 1280x800 instead.
        viewport: egui::ViewportBuilder::default()
            .with_title("RustWatch")
            .with_icon(icon)
            .with_decorations(false)
            .with_min_inner_size([900.0, 600.0])
            .with_maximized(true),
        ..Default::default()
    };

    eframe::run_native(
        "RustWatch",
        options,
        Box::new(move |cc| Ok(Box::new(ui::RustWatchApp::new(cc, rt)))),
    )
}
