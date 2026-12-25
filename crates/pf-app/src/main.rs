//! LaserCraft desktop application: a thin eframe GUI over the library crates.

mod actions;
mod app;
mod display;
mod image_tools;
mod image_trace;
mod measure;
mod modifiers;
mod nesting;
mod panels;
mod project;
mod state;
mod top_toolbar;

fn main() -> anyhow::Result<()> {
    let icon = image::load_from_memory(include_bytes!("../assets/LaserCraft-icon.png"))
        .map_err(|error| anyhow::anyhow!("could not load LaserCraft app icon: {error}"))?
        .resize_exact(256, 256, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (icon_width, icon_height) = icon.dimensions();
    let icon = egui::IconData {
        rgba: icon.into_raw(),
        width: icon_width,
        height: icon_height,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LaserCraft")
            .with_icon(icon)
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "LaserCraft",
        options,
        Box::new(|_cc| Ok(Box::new(app::LaserCraftApp::default()))),
    )
    .map_err(|e| anyhow::anyhow!("failed to start GUI: {e}"))
}
