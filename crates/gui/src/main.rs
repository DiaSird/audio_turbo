//! Desktop application entry point.

// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use audio_turbo_core::Settings;
use eframe::egui;

/// Window icon rendered from `assets/icon.svg` by `build.rs`.
const ICON_RGBA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon_256.rgba"));
const ICON_SIZE: u32 = 256;

fn main() -> eframe::Result {
    let path = Settings::default_path();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("audio_turbo")
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(egui::IconData {
                rgba: ICON_RGBA.to_vec(),
                width: ICON_SIZE,
                height: ICON_SIZE,
            }),
        ..Default::default()
    };
    eframe::run_native(
        "audio_turbo",
        options,
        Box::new(|cc| Ok(Box::new(ui::app::App::new(cc, path)))),
    )
}
