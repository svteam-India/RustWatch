//! RustWatch: a desktop CCTV viewer and security dashboard.
//!
//! Entry point: starts a Tokio runtime for camera workers, then opens the
//! egui window. The UI thread never blocks on video decoding.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod camera;
mod db;
mod ui;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("rustwatch-worker")
        .enable_all()
        .build()
        .expect("failed to start Tokio runtime");

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustWatch")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RustWatch",
        options,
        Box::new(move |cc| Ok(Box::new(ui::RustWatchApp::new(cc, rt)))),
    )
}
