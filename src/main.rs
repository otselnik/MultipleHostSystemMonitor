mod app;
mod i18n;
mod model;

use app::MultiHostMonitorApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MultiHost Monitor")
            .with_inner_size([1600.0, 900.0])
            .with_min_inner_size([1000.0, 700.0]),
        ..Default::default()
    };

    eframe::run_native(
        "MultiHost Monitor",
        options,
        Box::new(|creation_context| Ok(Box::new(MultiHostMonitorApp::new(creation_context)))),
    )
}
