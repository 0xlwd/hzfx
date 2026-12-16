// Pas de console noire derrière la fenêtre en version release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod dsp;
mod params;
mod ui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Radio FX")
            .with_inner_size([680.0, 800.0])
            .with_min_inner_size([680.0, 640.0])
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Radio FX",
        options,
        Box::new(|cc| Ok(Box::new(ui::RadioApp::new(cc)))),
    )
}
