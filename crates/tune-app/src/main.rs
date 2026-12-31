#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod theme;
#[cfg(test)]
mod ui_tests;
mod view;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    // Optional: `color-tune photo.CR3`
    let photo = std::env::args_os().nth(1).map(Into::into);
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([1280.0, 860.0])
        .with_min_inner_size([900.0, 640.0]);
    // On a Mac the icon comes with the app.
    #[cfg(not(target_os = "macos"))]
    let viewport = match eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icon.png")) {
        Ok(icon) => viewport.with_icon(icon),
        Err(_) => viewport,
    };
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "Color Tune",
        options,
        Box::new(|cc| Ok(Box::new(app::ColorTune::new(cc, photo)))),
    )
}
