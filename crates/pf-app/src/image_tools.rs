//! Raster editing commands and dialogs.

use std::hash::{Hash, Hasher};
use std::io::Cursor;

use serde::{Deserialize, Serialize};

use egui::TextureHandle;
use pf_core::{
    Command, DitherMode, ImageShape, LayerId, LayerMode, Point, RasterSettings, Rect, ShapeId,
    ShapeKind, Transform,
};

use crate::actions;
use crate::state::{AppState, StatusLevel};

const MAX_BITMAP_PIXELS: u64 = 8_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitmapRenderMode {
    Outlines,
    Filled,
    UseLayerSettings,
}

pub struct AdjustImageDialog {
    pub image_id: ShapeId,
    pub layer_id: LayerId,
    pub brightness: f64,
    pub contrast: f64,
    pub gamma: f64,
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
    pub raster_settings: RasterSettings,
    pub invert_preview: bool,
    pub preset_name: String,
    source_preview: Option<image::RgbaImage>,
    processed_preview: Option<image::RgbaImage>,
    processed_settings: Option<[u64; 7]>,
    mask_paths: Vec<Vec<pf_core::Polyline>>,
    source: Option<TextureHandle>,
    result: Option<TextureHandle>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImagePreset {
    pub name: String,
    pub brightness: f64,
    pub contrast: f64,
    pub gamma: f64,
    #[serde(default)]
    pub invert_display: bool,
    #[serde(default)]
    pub speed_mm_min: Option<f64>,
    #[serde(default)]
    pub power_percent: Option<f64>,
    #[serde(default)]
    pub passes: Option<u32>,
    #[serde(default)]
    pub raster_settings: Option<RasterSettings>,
}

impl ImagePreset {
    pub fn basic() -> Self {
        Self {
            name: "Basic".into(),
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            invert_display: false,
            speed_mm_min: None,
            power_percent: None,
            passes: None,
            raster_settings: None,
        }
    }

    pub fn black_paint_on_white() -> Self {
        Self {
            name: "Black Paint on White".into(),
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            invert_display: true,
            speed_mm_min: None,
            power_percent: None,
            passes: None,
            raster_settings: None,
        }
    }
}

pub fn load_presets() -> Vec<ImagePreset> {
    let mut presets = vec![ImagePreset::basic(), ImagePreset::black_paint_on_white()];
    if let Some(path) = preset_store_path()
        && let Ok(bytes) = std::fs::read(path)
        && let Ok(saved) = serde_json::from_slice::<Vec<ImagePreset>>(&bytes)
    {
        for preset in saved {
            if valid_preset(&preset) && !presets.iter().any(|existing| existing.name == preset.name)
            {
                presets.push(preset);
            }
        }
    }
    presets
}

fn save_presets(presets: &[ImagePreset]) {
    let Some(path) = preset_store_path() else {
        return;
    };
    let user_presets: Vec<_> = presets
        .iter()
        .filter(|preset| preset.name != "Basic" && preset.name != "Black Paint on White")
        .cloned()
        .collect();
    if let (Some(parent), Ok(bytes)) = (path.parent(), serde_json::to_vec_pretty(&user_presets)) {
        let _ = std::fs::create_dir_all(parent);
        let _ = std::fs::write(path, bytes);
    }
}

fn preset_store_path() -> Option<std::path::PathBuf> {
    let root = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
        })?;
    Some(root.join("LaserCraft").join("image-presets.json"))
}

fn valid_preset(preset: &ImagePreset) -> bool {
    !preset.name.trim().is_empty()
        && preset.brightness.is_finite()
        && (-1.0..=1.0).contains(&preset.brightness)
        && preset.contrast.is_finite()
        && (-100.0..=100.0).contains(&preset.contrast)
        && preset.gamma.is_finite()
        && (0.1..=4.0).contains(&preset.gamma)
        && preset
            .speed_mm_min
            .is_none_or(|value| value.is_finite() && (1.0..=60000.0).contains(&value))
        && preset
            .power_percent
            .is_none_or(|value| value.is_finite() && (0.1..=100.0).contains(&value))
        && preset.passes.is_none_or(|value| (1..=100).contains(&value))
        && preset
            .raster_settings
            .is_none_or(|settings| settings.validate().is_ok())
}

pub struct ConvertBitmapDialog {
    pub dpi: f64,
    pub render_mode: BitmapRenderMode,
}

fn selected_image(state: &AppState) -> Option<ShapeId> {
    state
        .selection
        .iter()
        .rev()
        .find(|id| {
            state
                .document
                .shape(**id)
                .is_some_and(|shape| matches!(shape.kind, ShapeKind::Image(_)))
        })
        .copied()
}

pub fn open_adjust_image(state: &mut AppState) {
    let Some(id) = selected_image(state) else {
        return;
    };
    let Some(ShapeKind::Image(image)) = state.document.shape(id).map(|shape| &shape.kind) else {
        return;
    };
    let Some(layer) = state
        .document
        .shape(id)
        .and_then(|shape| state.document.layer(shape.layer_id))
    else {
        return;
    };
    state.adjust_image_dialog = Some(AdjustImageDialog {
        image_id: id,
        layer_id: layer.id,
        brightness: image.brightness(),
        contrast: image.contrast(),
        gamma: image.gamma(),
        speed_mm_min: layer.speed_mm_min,
        power_percent: layer.power_percent,
        passes: layer.passes,
        raster_settings: layer.image_settings,
        invert_preview: false,
        preset_name: String::new(),
        source_preview: None,
        processed_preview: None,
        processed_settings: None,
        mask_paths: image
            .mask_shape_ids()
            .iter()
            .filter_map(|mask_id| state.document.shape(*mask_id))
            .filter_map(|mask| pf_core::flatten_path(&mask.world_path(), 0.2).ok())
            .collect(),
        source: None,
        result: None,
    });
}

pub fn open_convert_bitmap(state: &mut AppState) {
    if state.selection.iter().any(|id| {
        state
            .document
            .shape(*id)
            .is_some_and(|shape| !matches!(shape.kind, ShapeKind::Image(_)))
    }) {
        state.convert_bitmap_dialog = Some(ConvertBitmapDialog {
            dpi: 300.0,
            render_mode: BitmapRenderMode::UseLayerSettings,
        });
    }
}

pub fn show_dialogs(ctx: &egui::Context, state: &mut AppState) {
    show_adjust_dialog(ctx, state);
    show_convert_dialog(ctx, state);
}

fn show_adjust_dialog(ctx: &egui::Context, state: &mut AppState) {
    let Some(mut dialog) = state.adjust_image_dialog.take() else {
        return;
    };
    let Some(shape) = state.document.shape(dialog.image_id) else {
        return;
    };
    let ShapeKind::Image(image) = &shape.kind else {
        return;
    };
    let image_transform = shape.transform;
    if dialog.source_preview.is_none() {
        dialog.source_preview = Some(decode_preview(&image));
    }
    let settings = [
        dialog.brightness.to_bits(),
        dialog.contrast.to_bits(),
        dialog.gamma.to_bits(),
        u64::from(dialog.invert_preview),
        dialog.raster_settings.enhance_radius.to_bits(),
        dialog.raster_settings.enhance_amount.to_bits(),
        u64::from(dialog.raster_settings.pass_through),
    ];
    let preview_dirty = dialog.processed_settings != Some(settings);
    if preview_dirty {
        let mut preview = dialog.source_preview.as_ref().cloned().unwrap_or_default();
        apply_adjustments(
            &mut preview,
            dialog.brightness,
            dialog.contrast,
            dialog.gamma,
            dialog.invert_preview,
        );
        if !dialog.raster_settings.pass_through {
            apply_preview_enhance(
                &mut preview,
                dialog.raster_settings.enhance_radius,
                dialog.raster_settings.enhance_amount,
            );
        }
        apply_preview_mask(&mut preview, image, image_transform, &dialog.mask_paths);
        dialog.processed_preview = Some(preview);
        dialog.processed_settings = Some(settings);
    }
    let mut presets = std::mem::take(&mut state.image_presets);
    let mut preset_export_error = None;
    let mut accepted = false;
    let mut cancelled = false;
    let window = egui::Window::new("Adjust Image")
        .default_size(egui::vec2(820.0, 560.0))
        .resizable(true)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label("Original");
                    if let Some(preview) = dialog.source_preview.as_ref() {
                        show_preview_texture(
                            ui,
                            &mut dialog.source,
                            "image-original",
                            preview,
                            false,
                        );
                    }
                });
                ui.vertical(|ui| {
                    ui.label("Preview");
                    if let Some(preview) = dialog.processed_preview.as_ref() {
                        show_preview_texture(
                            ui,
                            &mut dialog.result,
                            "image-adjusted",
                            preview,
                            preview_dirty,
                        );
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                egui::ComboBox::from_label("Preset")
                    .selected_text("Choose preset")
                    .show_ui(ui, |ui| {
                        for preset in &presets {
                            if ui.selectable_label(false, &preset.name).clicked() {
                                dialog.brightness = preset.brightness;
                                dialog.contrast = preset.contrast;
                                dialog.gamma = preset.gamma;
                                dialog.invert_preview = preset.invert_display;
                                if let Some(speed) = preset.speed_mm_min {
                                    dialog.speed_mm_min = speed;
                                }
                                if let Some(power) = preset.power_percent {
                                    dialog.power_percent = power;
                                }
                                if let Some(passes) = preset.passes {
                                    dialog.passes = passes;
                                }
                                if let Some(settings) = preset.raster_settings {
                                    dialog.raster_settings = settings;
                                }
                                dialog.preset_name = preset.name.clone();
                            }
                        }
                    });
                ui.text_edit_singleline(&mut dialog.preset_name);
                if ui.button("Save Preset").clicked() {
                    let name = dialog.preset_name.trim();
                    if !name.is_empty() {
                        let preset = ImagePreset {
                            name: name.to_owned(),
                            brightness: dialog.brightness,
                            contrast: dialog.contrast,
                            gamma: dialog.gamma,
                            invert_display: dialog.invert_preview,
                            speed_mm_min: Some(dialog.speed_mm_min),
                            power_percent: Some(dialog.power_percent),
                            passes: Some(dialog.passes),
                            raster_settings: Some(dialog.raster_settings),
                        };
                        if let Some(existing) = presets.iter_mut().find(|p| p.name == name) {
                            *existing = preset;
                        } else {
                            presets.push(preset);
                        }
                        save_presets(&presets);
                    }
                }
                if ui.button("Delete Preset").clicked() {
                    presets.retain(|preset| preset.name != dialog.preset_name);
                    save_presets(&presets);
                }
                if ui.button("Import…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    && let Ok(bytes) = std::fs::read(path)
                    && let Ok(preset) = serde_json::from_slice::<ImagePreset>(&bytes)
                    && valid_preset(&preset)
                {
                    presets.retain(|existing| existing.name != preset.name);
                    presets.push(preset);
                    save_presets(&presets);
                }
                if ui.button("Export…").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_file_name("image-preset.json")
                        .add_filter("JSON", &["json"])
                        .save_file()
                    && let Some(preset) = presets
                        .iter()
                        .find(|preset| preset.name == dialog.preset_name)
                    && let Ok(bytes) = serde_json::to_vec_pretty(preset)
                    && let Err(error) = std::fs::write(path, bytes)
                {
                    preset_export_error = Some(error.to_string());
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(&mut dialog.brightness, -1.0..=1.0).text("Brightness"));
                ui.add(egui::Slider::new(&mut dialog.contrast, -100.0..=100.0).text("Contrast"));
                ui.add(egui::Slider::new(&mut dialog.gamma, 0.1..=4.0).text("Gamma"));
            });
            ui.separator();
            ui.heading("Layer image settings");
            ui.horizontal(|ui| {
                ui.label("Image mode");
                egui::ComboBox::from_id_salt("adjust_image_mode")
                    .selected_text(crate::panels::layers::dither_name(
                        dialog.raster_settings.dither,
                    ))
                    .show_ui(ui, |ui| {
                        for mode in [
                            DitherMode::Threshold,
                            DitherMode::Bayer4x4,
                            DitherMode::Atkinson,
                            DitherMode::FloydSteinberg,
                            DitherMode::Stucki,
                            DitherMode::JarvisJudiceNinke,
                            DitherMode::Newsprint,
                            DitherMode::Halftone,
                            DitherMode::Sketch,
                            DitherMode::Grayscale,
                        ] {
                            ui.selectable_value(
                                &mut dialog.raster_settings.dither,
                                mode,
                                crate::panels::layers::dither_name(mode),
                            );
                        }
                    });
                ui.add_enabled(
                    !dialog.raster_settings.pass_through,
                    egui::DragValue::new(&mut dialog.raster_settings.interval_mm)
                        .range(0.02..=2.0)
                        .speed(0.01)
                        .prefix("Line interval ")
                        .suffix(" mm"),
                );
                let mut dpi = 25.4 / dialog.raster_settings.interval_mm;
                if ui
                    .add_enabled(
                        !dialog.raster_settings.pass_through,
                        egui::DragValue::new(&mut dpi)
                            .range(12.7..=1270.0)
                            .speed(1.0)
                            .suffix(" DPI"),
                    )
                    .changed()
                {
                    dialog.raster_settings.interval_mm = (25.4 / dpi).clamp(0.02, 2.0);
                }
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.scan_angle_deg)
                        .range(-180.0..=180.0)
                        .speed(0.5)
                        .prefix("Scan angle ")
                        .suffix("°"),
                );
                if dialog.raster_settings.dither == DitherMode::Threshold {
                    ui.add(
                        egui::DragValue::new(&mut dialog.raster_settings.threshold)
                            .prefix("Threshold "),
                    );
                }
            });
            if dialog.raster_settings.dither == DitherMode::Halftone {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut dialog.raster_settings.cells_per_inch)
                            .range(1.0..=1000.0)
                            .speed(0.5)
                            .prefix("Cells per inch "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut dialog.raster_settings.halftone_angle_deg)
                            .range(-180.0..=180.0)
                            .speed(0.5)
                            .prefix("Halftone angle ")
                            .suffix("°"),
                    );
                });
            }
            ui.horizontal(|ui| {
                ui.checkbox(&mut dialog.raster_settings.invert, "Negative image");
                ui.checkbox(
                    &mut dialog.raster_settings.bidirectional,
                    "Bi-directional scanning",
                );
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.overscan_percent)
                        .range(0.0..=50.0)
                        .speed(0.1)
                        .prefix("Overscan ")
                        .suffix("% speed"),
                );
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.dot_width_correction_mm)
                        .range(0.0..=dialog.raster_settings.interval_mm)
                        .speed(0.01)
                        .prefix("Dot correction ")
                        .suffix(" mm"),
                );
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.enhance_radius)
                        .range(0.0..=20.0)
                        .speed(0.25)
                        .prefix("Enhance radius ")
                        .suffix(" px"),
                );
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.enhance_amount)
                        .range(0.0..=5.0)
                        .speed(0.05)
                        .prefix("Enhance amount "),
                );
                ui.checkbox(&mut dialog.raster_settings.pass_through, "Pass-through");
            });
            if dialog.raster_settings.dither == DitherMode::Threshold {
                ui.add(
                    egui::DragValue::new(&mut dialog.raster_settings.ramp_length_mm)
                        .range(0.0..=20.0)
                        .speed(0.1)
                        .prefix("Ramp length ")
                        .suffix(" mm"),
                );
            }
            egui::ComboBox::from_id_salt("adjust_fill_grouping")
                .selected_text(match dialog.raster_settings.fill_grouping {
                    pf_core::FillGrouping::AllAtOnce => "All images at once",
                    pf_core::FillGrouping::Grouped => "Grouped images",
                    pf_core::FillGrouping::Individual => "Each image individually",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut dialog.raster_settings.fill_grouping,
                        pf_core::FillGrouping::AllAtOnce,
                        "All images at once",
                    );
                    ui.selectable_value(
                        &mut dialog.raster_settings.fill_grouping,
                        pf_core::FillGrouping::Grouped,
                        "Grouped images",
                    );
                    ui.selectable_value(
                        &mut dialog.raster_settings.fill_grouping,
                        pf_core::FillGrouping::Individual,
                        "Each image individually",
                    );
                });
            dialog.raster_settings.dot_width_correction_mm = dialog
                .raster_settings
                .dot_width_correction_mm
                .min((dialog.raster_settings.interval_mm - 0.001).max(0.0));
            ui.weak(crate::panels::layers::dither_description(
                dialog.raster_settings.dither,
            ));
            crate::panels::layers::paint_dither_sample(
                ui,
                dialog.raster_settings.dither,
                dialog.raster_settings.cells_per_inch,
                dialog.raster_settings.halftone_angle_deg,
            );
            ui.checkbox(&mut dialog.invert_preview, "Invert display (preview only)");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut dialog.speed_mm_min)
                        .range(1.0..=60000.0)
                        .speed(10.0)
                        .suffix(" mm/min"),
                );
                ui.add(
                    egui::DragValue::new(&mut dialog.power_percent)
                        .range(0.1..=100.0)
                        .speed(0.5)
                        .suffix(" % power"),
                );
                ui.add(
                    egui::DragValue::new(&mut dialog.passes)
                        .range(1..=100)
                        .prefix("Passes "),
                );
            });
            ui.label("Cut settings apply to all objects assigned to this layer.");
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Apply").clicked() {
                    accepted = true;
                }
                if ui.button("Cancel").clicked() {
                    cancelled = true;
                }
            });
        });
    state.image_presets = presets;
    if let Some(error) = preset_export_error {
        state.set_status(
            StatusLevel::Error,
            format!("Could not export preset: {error}"),
        );
    }
    if accepted {
        let Some(current) = state.document.shape(dialog.image_id).cloned() else {
            return;
        };
        if !current.locked {
            let mut image = match current.kind {
                ShapeKind::Image(image) => image,
                _ => return,
            };
            let image_changed = image.brightness() != dialog.brightness
                || image.contrast() != dialog.contrast
                || image.gamma() != dialog.gamma;
            if image_changed {
                image.set_adjustments(dialog.brightness, dialog.contrast, dialog.gamma);
            }
            let mut commands = Vec::new();
            if image_changed {
                commands.push(Command::SetShapeGeometry {
                    id: dialog.image_id,
                    kind: ShapeKind::Image(image),
                    transform: current.transform,
                });
            }
            if let Some(layer) = state.document.layer(dialog.layer_id) {
                if layer.image_settings != dialog.raster_settings {
                    commands.push(Command::SetLayerImageSettings {
                        id: dialog.layer_id,
                        settings: dialog.raster_settings,
                    });
                }
                if layer.speed_mm_min != dialog.speed_mm_min {
                    commands.push(Command::SetLayerSpeed {
                        id: dialog.layer_id,
                        speed: dialog.speed_mm_min,
                    });
                }
                if layer.power_percent != dialog.power_percent {
                    commands.push(Command::SetLayerPower {
                        id: dialog.layer_id,
                        power: dialog.power_percent,
                    });
                }
                if layer.passes != dialog.passes {
                    commands.push(Command::SetLayerPasses {
                        id: dialog.layer_id,
                        passes: dialog.passes,
                    });
                }
            }
            let command = if commands.is_empty() {
                None
            } else if commands.len() == 1 {
                Some(commands.remove(0))
            } else {
                Some(Command::Batch {
                    label: "Adjust Image",
                    commands,
                })
            };
            if let Some(command) = command
                && let Err(error) = state.history.apply(&mut state.document, command)
            {
                state.set_status(
                    StatusLevel::Error,
                    format!("Could not adjust image: {error}"),
                );
            }
            if image_changed {
                state.raster_texture_keys.remove(&dialog.image_id);
            }
        }
    } else if !cancelled && window.is_some() {
        state.adjust_image_dialog = Some(dialog);
    }
}

fn show_preview_texture(
    ui: &mut egui::Ui,
    texture: &mut Option<TextureHandle>,
    name: &str,
    pixels: &image::RgbaImage,
    dirty: bool,
) {
    if texture.is_none() || dirty {
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [pixels.width() as usize, pixels.height() as usize],
            pixels.as_raw(),
        );
        if let Some(handle) = texture {
            handle.set(color, egui::TextureOptions::LINEAR);
        } else {
            *texture = Some(
                ui.ctx()
                    .load_texture(name, color, egui::TextureOptions::LINEAR),
            );
        }
    }
    let handle = texture.as_ref().expect("texture loaded above");
    ui.image((handle.id(), egui::vec2(360.0, 300.0)));
}

fn decode_preview(image: &ImageShape) -> image::RgbaImage {
    image::load_from_memory(image.encoded())
        .map(|image| image.thumbnail(1000, 800).to_rgba8())
        .unwrap_or_else(|_| image::RgbaImage::new(1, 1))
}

fn apply_preview_enhance(image: &mut image::RgbaImage, radius: f64, amount: f64) {
    if radius <= 0.0 || amount <= 0.0 {
        return;
    }
    let blurred = image::imageops::blur(image, radius.min(20.0) as f32);
    for (pixel, blur) in image.pixels_mut().zip(blurred.pixels()) {
        for channel in 0..3 {
            pixel[channel] = (f64::from(pixel[channel])
                + (f64::from(pixel[channel]) - f64::from(blur[channel])) * amount)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

fn apply_adjustments(
    rgba: &mut image::RgbaImage,
    brightness: f64,
    contrast: f64,
    gamma: f64,
    invert: bool,
) {
    let contrast_factor = 2.0_f64.powf(contrast / 50.0);
    let mut lookup = [0_u8; 256];
    for (input, output) in lookup.iter_mut().enumerate() {
        let value = input as f64 / 255.0;
        let adjusted = (((value - 0.5) * contrast_factor + 0.5 + brightness).clamp(0.0, 1.0))
            .powf(1.0 / gamma.max(0.1));
        let output_value = (adjusted * 255.0).round() as u8;
        *output = if invert {
            255 - output_value
        } else {
            output_value
        };
    }
    for pixel in rgba.pixels_mut() {
        for channel in &mut pixel.0[..3] {
            *channel = lookup[usize::from(*channel)];
        }
    }
}

fn apply_preview_mask(
    rgba: &mut image::RgbaImage,
    image: &ImageShape,
    image_transform: Transform,
    mask_paths: &[Vec<pf_core::Polyline>],
) {
    if mask_paths.is_empty() || rgba.width() == 0 || rgba.height() == 0 {
        return;
    }
    let width = f64::from(rgba.width());
    let height = f64::from(rgba.height());
    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let local = Point::new(
            (f64::from(x) + 0.5) * image.width_mm() / width,
            image.height_mm() - (f64::from(y) + 0.5) * image.height_mm() / height,
        );
        let world = image_transform.apply_point(local);
        if !mask_paths
            .iter()
            .any(|paths| point_in_polylines(world, paths))
        {
            pixel.0[3] = 0;
        }
    }
}

fn show_convert_dialog(ctx: &egui::Context, state: &mut AppState) {
    let Some(mut dialog) = state.convert_bitmap_dialog.take() else {
        return;
    };
    let bounds = selection_bounds(state);
    let dimensions = bounds.map(|bounds| {
        (
            (bounds.width() * dialog.dpi / 25.4).ceil() as u64,
            (bounds.height() * dialog.dpi / 25.4).ceil() as u64,
        )
    });
    let mut accept = false;
    let mut cancel = false;
    let window = egui::Window::new("Convert to Bitmap")
        .resizable(false)
        .show(ctx, |ui| {
            ui.label("Render selected vectors as a new grayscale image.");
            egui::ComboBox::from_label("Render type").selected_text(match dialog.render_mode {
                BitmapRenderMode::Outlines => "Outlines",
                BitmapRenderMode::Filled => "Fill all closed areas",
                BitmapRenderMode::UseLayerSettings => "Use layer settings",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut dialog.render_mode, BitmapRenderMode::Outlines, "Outlines");
                ui.selectable_value(&mut dialog.render_mode, BitmapRenderMode::Filled, "Fill all closed areas");
                ui.selectable_value(&mut dialog.render_mode, BitmapRenderMode::UseLayerSettings, "Use layer settings");
            });
            ui.add(egui::Slider::new(&mut dialog.dpi, 25.0..=1200.0).text("DPI"));
            if let Some((width, height)) = dimensions { ui.label(format!("Output: {width} × {height} pixels")); }
            ui.label("Closed paths are required for filled output. Conversion replaces the selected vectors.");
            ui.horizontal(|ui| {
                if ui.button("Convert").clicked() { accept = true; }
                if ui.button("Cancel").clicked() { cancel = true; }
            });
        });
    if accept {
        convert_to_bitmap(state, dialog);
    } else if !cancel && window.is_some() {
        state.convert_bitmap_dialog = Some(dialog);
    }
}

fn selection_bounds(state: &AppState) -> Option<Rect> {
    state
        .selection
        .iter()
        .filter_map(|id| state.document.shape(*id))
        .filter_map(pf_core::Shape::bounds)
        .reduce(|a, b| a.union(&b))
}

fn convert_to_bitmap(state: &mut AppState, dialog: ConvertBitmapDialog) {
    let ids: Vec<_> = state
        .selection
        .iter()
        .copied()
        .filter(|id| {
            state
                .document
                .shape(*id)
                .is_some_and(|shape| !matches!(shape.kind, ShapeKind::Image(_)) && !shape.locked)
        })
        .collect();
    if ids.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "Select unlocked vector shapes to convert",
        );
        return;
    }
    let Some(bounds) = ids
        .iter()
        .filter_map(|id| state.document.shape(*id))
        .filter_map(pf_core::Shape::bounds)
        .reduce(|a, b| a.union(&b))
    else {
        return;
    };
    let width = (bounds.width() * dialog.dpi / 25.4).ceil().max(1.0) as u32;
    let height = (bounds.height() * dialog.dpi / 25.4).ceil().max(1.0) as u32;
    if u64::from(width) * u64::from(height) > MAX_BITMAP_PIXELS {
        state.set_status(
            StatusLevel::Error,
            "Bitmap is too large. Lower the DPI or reduce the selection size.",
        );
        return;
    }
    let geometry: Vec<_> = ids
        .iter()
        .filter_map(|id| state.document.shape(*id))
        .map(|shape| {
            let mode_fill = match dialog.render_mode {
                BitmapRenderMode::Outlines => false,
                BitmapRenderMode::Filled => true,
                BitmapRenderMode::UseLayerSettings => state
                    .document
                    .layer(shape.layer_id)
                    .is_some_and(|layer| layer.mode == LayerMode::Fill),
            };
            let flat =
                pf_core::flatten_path(&shape.world_path(), (25.4 / dialog.dpi / 3.0).max(0.02))
                    .unwrap_or_default();
            (flat, mode_fill)
        })
        .collect();
    let mut pixels = image::GrayImage::from_pixel(width, height, image::Luma([255]));
    let pixel_mm = 25.4 / dialog.dpi;
    for py in 0..height {
        for px in 0..width {
            let point = Point::new(
                bounds.min.x + (f64::from(px) + 0.5) * pixel_mm,
                bounds.max.y - (f64::from(py) + 0.5) * pixel_mm,
            );
            let dark = geometry.iter().any(|(paths, fill)| {
                (*fill && point_in_polylines(point, paths))
                    || paths.iter().any(|poly| {
                        poly.points.windows(2).any(|seg| {
                            distance_to_segment(point, seg[0], seg[1]) <= pixel_mm * 0.55
                        })
                    })
            });
            if dark {
                pixels.put_pixel(px, py, image::Luma([0]));
            }
        }
    }
    let mut encoded = Cursor::new(Vec::new());
    if image::DynamicImage::ImageLuma8(pixels)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .is_err()
    {
        state.set_status(StatusLevel::Error, "Could not encode the converted image");
        return;
    }
    let image = match ImageShape::new(
        encoded.into_inner(),
        width,
        height,
        bounds.width(),
        bounds.height(),
    ) {
        Ok(image) => image,
        Err(error) => {
            state.set_status(
                StatusLevel::Error,
                format!("Bitmap conversion failed: {error}"),
            );
            return;
        }
    };
    let existing_layer = state
        .document
        .layers()
        .iter()
        .find(|layer| layer.mode == LayerMode::Image)
        .map(|layer| layer.id);
    let create_layer = existing_layer.is_none();
    let layer = existing_layer.unwrap_or_else(|| LayerId(state.document.next_layer_id()));
    let mut commands = Vec::new();
    if create_layer {
        commands.push(Command::AddLayerWithMode {
            name: "Image".into(),
            color: [0, 0, 255],
            mode: LayerMode::Image,
        });
    }
    commands.push(Command::CreateShape {
        kind: ShapeKind::Image(image),
        transform: Transform::translate(bounds.min.x, bounds.min.y),
        layer: Some(layer),
    });
    commands.push(Command::DeleteShapes(ids.clone()));
    match state.history.apply(
        &mut state.document,
        Command::Batch {
            label: "Convert to Bitmap",
            commands,
        },
    ) {
        Ok(()) => {
            let new_id = state.document.shapes().last().map(|shape| shape.id);
            state.selection = new_id.into_iter().collect();
            state.selected_layer = Some(layer);
            state.display = crate::display::DisplayCache::default();
            state.set_status(StatusLevel::Info, "Selected vectors converted to a bitmap");
        }
        Err(error) => state.set_status(
            StatusLevel::Error,
            format!("Bitmap conversion failed: {error}"),
        ),
    }
}

fn point_in_polylines(point: Point, polylines: &[pf_core::Polyline]) -> bool {
    let mut inside = false;
    for polyline in polylines.iter().filter(|polyline| polyline.closed) {
        let points = &polyline.points;
        if points.len() < 3 {
            continue;
        }
        let mut previous = points.len() - 1;
        for current in 0..points.len() {
            let a = points[current];
            let b = points[previous];
            if (a.y > point.y) != (b.y > point.y)
                && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
            {
                inside = !inside;
            }
            previous = current;
        }
    }
    inside
}

fn distance_to_segment(point: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length2 = dx * dx + dy * dy;
    let t = if length2 <= f64::EPSILON {
        0.0
    } else {
        (((point.x - a.x) * dx + (point.y - a.y) * dy) / length2).clamp(0.0, 1.0)
    };
    point.distance(Point::new(a.x + t * dx, a.y + t * dy))
}

pub fn apply_mask(state: &mut AppState) {
    let ids = state.selection.clone();
    let Some(image_id) = ids
        .iter()
        .rev()
        .find(|id| {
            state
                .document
                .shape(**id)
                .is_some_and(|shape| matches!(shape.kind, ShapeKind::Image(_)))
        })
        .copied()
    else {
        return;
    };
    let vectors: Vec<_> = ids
        .into_iter()
        .filter(|id| *id != image_id)
        .filter_map(|id| {
            state
                .document
                .shape(id)
                .filter(|shape| {
                    !shape.locked
                        && state
                            .document
                            .layer(shape.layer_id)
                            .is_some_and(|layer| layer.mode == LayerMode::Line)
                        && shape
                            .kind
                            .to_path()
                            .subpaths()
                            .iter()
                            .all(|path| path.is_closed())
                })
                .map(|_| id)
        })
        .collect();
    if vectors.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "Select an image and one or more closed vector shapes to apply a mask",
        );
        return;
    }
    let Some(shape) = state.document.shape(image_id).cloned() else {
        return;
    };
    let ShapeKind::Image(mut image) = shape.kind else {
        return;
    };
    let mut masks = image.mask_shape_ids().to_vec();
    for id in vectors {
        if !masks.contains(&id) {
            masks.push(id);
        }
    }
    image.set_mask_shape_ids(masks);
    actions::set_shape_geometry(state, image_id, ShapeKind::Image(image), shape.transform);
    state.raster_texture_keys.remove(&image_id);
    state.set_status(
        StatusLevel::Info,
        "Image mask applied; the vector mask remains editable",
    );
}

pub fn crop_image(state: &mut AppState) {
    apply_mask(state);
    if let Some(id) = selected_image(state)
        && let Some(shape) = state.document.shape(id)
        && let ShapeKind::Image(image) = &shape.kind
        && !image.mask_shape_ids().is_empty()
    {
        remove_mask(state, true);
    }
}

pub fn remove_mask(state: &mut AppState, flatten: bool) {
    let Some(id) = selected_image(state) else {
        return;
    };
    let Some(shape) = state.document.shape(id).cloned() else {
        return;
    };
    let ShapeKind::Image(mut image) = shape.kind else {
        return;
    };
    if flatten && !image.mask_shape_ids().is_empty() {
        let mut pixels = render_canvas_preview(
            &image,
            shape.transform,
            state,
            image.brightness(),
            image.contrast(),
            image.gamma(),
            false,
        );
        // Baking the mask deletes vector pixels outside the revealed region.
        // `render_rgba` already applies the mask and preserves alpha.
        let mut encoded = Cursor::new(Vec::new());
        if image::DynamicImage::ImageRgba8(std::mem::take(&mut pixels))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .is_err()
        {
            return;
        }
        image.replace_encoded(encoded.into_inner(), image.width_px(), image.height_px());
        image.set_adjustments(0.0, 0.0, 1.0);
    }
    let mask_ids = image.mask_shape_ids().to_vec();
    image.clear_mask();
    let mut commands = vec![Command::SetShapeGeometry {
        id,
        kind: ShapeKind::Image(image),
        transform: shape.transform,
    }];
    if flatten {
        let remove: Vec<_> = mask_ids
            .into_iter()
            .filter(|mask_id| {
                state
                    .document
                    .shape(*mask_id)
                    .is_some_and(|mask| !mask.locked)
            })
            .collect();
        if !remove.is_empty() {
            commands.push(Command::DeleteShapes(remove));
        }
    }
    let command = if commands.len() == 1 {
        commands.remove(0)
    } else {
        Command::Batch {
            label: "Flatten image mask",
            commands,
        }
    };
    if let Err(error) = state.history.apply(&mut state.document, command) {
        state.set_status(
            StatusLevel::Error,
            format!("Could not update image mask: {error}"),
        );
        return;
    }
    state.raster_texture_keys.remove(&id);
    if flatten {
        state.set_status(StatusLevel::Info, "Image mask flattened into the bitmap");
    } else {
        state.set_status(StatusLevel::Info, "Image mask removed");
    }
}

fn render_rgba(
    image: &ImageShape,
    brightness: f64,
    contrast: f64,
    gamma: f64,
    invert: bool,
) -> image::RgbaImage {
    let mut rgba = image::load_from_memory(image.encoded()).map_or_else(
        |_| image::RgbaImage::new(image.width_px(), image.height_px()),
        |img| img.to_rgba8(),
    );
    apply_adjustments(&mut rgba, brightness, contrast, gamma, invert);
    rgba
}

pub fn texture_key(
    id: ShapeId,
    image: &ImageShape,
    image_transform: Transform,
    state: &AppState,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    // The generation changes when pixels/adjustments/masks change, but not
    // when an unrelated shape moves or raster scan settings are edited.
    image.render_generation().hash(&mut hasher);
    image.width_px().hash(&mut hasher);
    image.height_px().hash(&mut hasher);
    image.brightness().to_bits().hash(&mut hasher);
    image.contrast().to_bits().hash(&mut hasher);
    image.gamma().to_bits().hash(&mut hasher);
    image.mask_shape_ids().hash(&mut hasher);
    // Mask rasterization samples the source image in world coordinates. Keep
    // it correct when the image or mask geometry changes; unmasked images do
    // not need pixel regeneration when they are moved, rotated, or scaled.
    if !image.mask_shape_ids().is_empty() {
        state.history.revision().hash(&mut hasher);
        for value in [
            image_transform.a,
            image_transform.b,
            image_transform.c,
            image_transform.d,
            image_transform.e,
            image_transform.f,
        ] {
            value.to_bits().hash(&mut hasher);
        }
    }
    hasher.finish()
}

pub fn render_for_canvas(
    image: &ImageShape,
    image_transform: Transform,
    state: &AppState,
) -> image::RgbaImage {
    render_canvas_preview(
        image,
        image_transform,
        state,
        image.brightness(),
        image.contrast(),
        image.gamma(),
        false,
    )
}

fn render_canvas_preview(
    image: &ImageShape,
    image_transform: Transform,
    state: &AppState,
    brightness: f64,
    contrast: f64,
    gamma: f64,
    invert: bool,
) -> image::RgbaImage {
    let masks: Vec<_> = image
        .mask_shape_ids()
        .iter()
        .filter_map(|id| state.document.shape(*id).cloned())
        .collect();
    let mask_paths: Vec<_> = masks
        .iter()
        .filter_map(|shape| pf_core::flatten_path(&shape.world_path(), 0.2).ok())
        .collect();
    let mut rgba = render_rgba(image, brightness, contrast, gamma, invert);
    if !mask_paths.is_empty() {
        for (x, y, pixel) in rgba.enumerate_pixels_mut() {
            let local = Point::new(
                (f64::from(x) + 0.5) * image.width_mm() / f64::from(image.width_px()),
                image.height_mm()
                    - (f64::from(y) + 0.5) * image.height_mm() / f64::from(image.height_px()),
            );
            let world = image_transform.apply_point(local);
            if !mask_paths
                .iter()
                .any(|paths| point_in_polylines(world, paths))
            {
                pixel.0[3] = 0;
            }
        }
    }
    rgba
}

pub fn refresh_or_replace(state: &mut AppState, replace: bool, fit: bool) {
    let Some(id) = selected_image(state) else {
        return;
    };
    let Some(shape) = state.document.shape(id).cloned() else {
        return;
    };
    if shape.locked {
        state.set_status(StatusLevel::Warning, "Unlock the image before replacing it");
        return;
    }
    let source = if replace {
        rfd::FileDialog::new()
            .set_title(if fit {
                "Replace Image to Fit"
            } else {
                "Replace Image"
            })
            .add_filter(
                "Images",
                &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"],
            )
            .pick_file()
    } else {
        match &shape.kind {
            ShapeKind::Image(image) => image.source_path().map(std::path::PathBuf::from),
            _ => None,
        }
    };
    let Some(path) = source else {
        if !replace {
            state.set_status(
                StatusLevel::Warning,
                "This image has no original file path to refresh",
            );
        }
        return;
    };
    let result = std::fs::read(&path)
        .map_err(|error| error.to_string())
        .and_then(|bytes| pf_io::import_raster(bytes).map_err(|error| error.to_string()));
    let Ok(import) = result else {
        state.set_status(StatusLevel::Error, "Could not read the replacement image");
        return;
    };
    let ShapeKind::Image(mut image) = shape.kind else {
        return;
    };
    let width_mm = if replace && !fit {
        f64::from(import.width_px) / 96.0 * 25.4
    } else {
        image.width_mm()
    };
    let height_mm = if replace && !fit {
        f64::from(import.height_px) / 96.0 * 25.4
    } else {
        image.height_mm()
    };
    image.replace_source_image(
        import.encoded,
        import.width_px,
        import.height_px,
        width_mm,
        height_mm,
        Some(path.to_string_lossy().into_owned()),
    );
    actions::set_shape_geometry(state, id, ShapeKind::Image(image), shape.transform);
    state.raster_texture_keys.remove(&id);
    state.set_status(
        StatusLevel::Info,
        if replace {
            "Image replaced"
        } else {
            "Image refreshed from its source file"
        },
    );
}
