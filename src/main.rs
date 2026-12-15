#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui;
use pixpress::app::PixPress;

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1100.0, 650.0])
        .with_min_inner_size([880.0, 560.0])
        .with_title("PixPress — Images to PDF");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        // Portable first: keep preferences next to the executable when possible.
        persistence_path: portable_settings_path(),
        ..Default::default()
    };
    eframe::run_native(
        "PixPress",
        options,
        Box::new(|cc| Ok(Box::new(PixPress::new(cc)))),
    )
}

/// Title bar and taskbar icon, shared with the icon embedded in the .exe.
fn window_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).ok()
}

/// Store settings beside `pixpress.exe` so the app can live on a USB stick.
/// Falls back to the user profile when the folder is read-only (e.g. Program Files).
fn portable_settings_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let probe = dir.join(".pixpress-write-probe");
    if std::fs::write(&probe, b"portable").is_ok() {
        let _ = std::fs::remove_file(&probe);
        Some(dir.join("pixpress-settings.ron"))
    } else {
        None
    }
}
