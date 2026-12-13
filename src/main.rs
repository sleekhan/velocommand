use std::path::PathBuf;
use velocommand::platform::macos_bridge;
use velocommand::ui::app::VeloCommandApp;

const APP_ICON_PNG: &[u8] = include_bytes!("../macos/app_icon_128.png");

fn main() -> eframe::Result<()> {
    let started = std::time::Instant::now();
    macos_bridge::install_open_handler();
    velocommand::ui::startup::trace("AppKit and Finder handler", started);

    let initial_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(PathBuf::from)
        .collect();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VeloCommand")
        .with_inner_size([1380.0, 860.0])
        .with_min_inner_size([840.0, 520.0])
        .with_drag_and_drop(true);

    if let Ok(icon) = eframe::icon_data::from_png_bytes(APP_ICON_PNG) {
        viewport = viewport.with_icon(icon);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "VeloCommand",
        native_options,
        Box::new(move |cc| {
            macos_bridge::restore_window_frame(cc);
            Ok(Box::new(VeloCommandApp::new(cc, initial_paths)))
        }),
    )
}
