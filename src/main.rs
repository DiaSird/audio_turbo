//! Desktop application entry point.

// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use audio_turbo::Settings;
use eframe::egui;

fn main() -> eframe::Result {
    let path = Settings::default_path();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("audio_turbo")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "audio_turbo",
        options,
        Box::new(|cc| Ok(Box::new(ui::app::App::new(cc, path)))),
    )
}
