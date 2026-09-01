mod app;
mod collector;
mod i18n;
mod metrics;
mod model;
mod secret;
mod ssh;
mod ssh_config;

use app::MultiHostMonitorApp;
use eframe::egui;

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");

fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(APP_ICON_PNG)
        .expect("the embedded application icon must be a valid PNG")
}

fn main() -> eframe::Result<()> {
    if std::env::var_os("MHPM_ASKPASS_SOCKET").is_some() {
        if let Err(error) = ssh::run_askpass_helper() {
            eprintln!("{error}");
        }
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MultiHost Monitor")
            .with_app_id("multihostmonitor")
            .with_icon(app_icon())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_application_icon_is_valid() {
        let icon = app_icon();

        assert_eq!(icon.width, icon.height);
        assert!(!icon.rgba.is_empty());
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }
}
