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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([900.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Color Tune",
        options,
        Box::new(|cc| Ok(Box::new(app::ColorTune::new(cc, photo)))),
    )
}
