use std::collections::HashMap;
use std::ops::RangeInclusive;

use egui::emath::Numeric;
use pf_core::{
    Command, DitherMode, FillGrouping, FillRule, Layer, LayerId, LayerMode, MachineProfile,
    PowerMode, VectorFillGrouping,
};

use crate::actions;
use crate::state::AppState;

const MAX_PASSES: u32 = 100;
const SWATCH_PX: f32 = 14.0;
const MODES: [LayerMode; 3] = [LayerMode::Line, LayerMode::Fill, LayerMode::Image];

/// A change requested while drawing the panel. Edits are applied after the
/// frame's widgets so the layer list is not borrowed while it changes.
#[derive(Debug, Clone, PartialEq)]
enum Edit {
    Apply(Command),
    /// Part of a continuous gesture: dragging a value or typing a name.
    Merge(Command),
    /// The gesture ended; the next change starts a new undo step.
    Seal,
    Select(LayerId),
    OpenLayerControl(LayerId),
    AssignSelection(LayerId),
}

pub fn show_layers(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("Layers");
    let mut add_layer = false;
    ui.horizontal(|ui| {
        ui.label("New layer");
        egui::color_picker::color_edit_button_srgb(ui, &mut state.draft_layer_color);
        add_layer = ui
            .button("Add layer")
            .on_hover_text("Create and select a layer with this color")
            .clicked();
    });
    if add_layer {
        let name = format!("Layer {}", state.document.layers().len() + 1);
        actions::add_layer(state, name, state.draft_layer_color);
    }
    let Some(current) = current_layer(state) else {
        ui.weak("No layers yet. Add one here or click a color swatch in the bottom palette.");
        return;
    };
    let mut edits = Vec::new();
    ui.weak("Double-click a layer to edit its full settings.");
    layer_table(ui, state, current, &mut edits);
    ui.separator();
    if !state.selection.is_empty() {
        ui.add_enabled_ui(true, |ui| {
            if ui.button("Move selection to current layer").clicked() {
                edits.push(Edit::AssignSelection(current));
            }
        });
    }
    for edit in edits {
        run(state, edit);
    }
}

/// Opens the detailed LightBurn-style layer editor in a separate window.
pub fn show_layer_control_dialog(ctx: &egui::Context, state: &mut AppState) {
    let Some(id) = state.layer_control_dialog else {
        return;
    };
    let Some(layer) = state.document.layer(id).cloned() else {
        state.layer_control_dialog = None;
        return;
    };
    let mut open = true;
    let mut edits = Vec::new();
    let has_selection = !state.selection.is_empty();
    egui::Window::new("Layer Settings")
        .default_width(560.0)
        .default_height(620.0)
        .min_width(420.0)
        .resizable(true)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.heading(&layer.name);
            ui.horizontal(|ui| {
                ui.label("Layer color");
                let mut color = layer.color;
                if egui::color_picker::color_edit_button_srgb(ui, &mut color).changed() {
                    edits.push(Edit::Apply(Command::SetLayerColor { id, color }));
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                layer_editor(ui, &layer, &state.profile, has_selection, &mut edits);
                if layer.mode == LayerMode::Image {
                    raster_editor(ui, &layer, &mut edits);
                }
                if layer.mode == LayerMode::Fill {
                    fill_editor(ui, &layer, &mut edits);
                }
            });
        });
    for edit in edits {
        run(state, edit);
    }
    if !open {
        state.layer_control_dialog = None;
    }
}

fn raster_editor(ui: &mut egui::Ui, layer: &Layer, edits: &mut Vec<Edit>) {
    if layer.mode != LayerMode::Image {
        return;
    }

    let mut settings = layer.image_settings;
    let mut changed = false;
    let mut dragging = false;
    let mut drag_stopped = false;
    ui.separator();
    ui.heading("Image engraving");
    egui::Grid::new("raster_settings")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Dither");
            egui::ComboBox::from_id_salt("raster_dither")
                .selected_text(dither_name(settings.dither))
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
                        if ui
                            .selectable_value(&mut settings.dither, mode, dither_name(mode))
                            .clicked()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();

            ui.label("Line interval");
            ui.add_enabled_ui(!settings.pass_through, |ui| {
                changed |= raster_value(
                    ui,
                    &mut settings.interval_mm,
                    0.02..=2.0,
                    0.01,
                    " mm",
                    &mut dragging,
                    &mut drag_stopped,
                );
            });
            ui.end_row();

            ui.label("Resolution");
            let mut dpi = 25.4 / settings.interval_mm;
            let dpi_response = ui.add_enabled(
                !settings.pass_through,
                egui::DragValue::new(&mut dpi)
                    .range(12.7..=1270.0)
                    .speed(1.0)
                    .suffix(" DPI"),
            );
            if dpi_response.changed() {
                settings.interval_mm = (25.4 / dpi).clamp(0.02, 2.0);
                changed = true;
                dragging |= dpi_response.dragged();
                drag_stopped |= dpi_response.drag_stopped();
            }
            ui.end_row();

            ui.label("Scan angle");
            changed |= raster_value(
                ui,
                &mut settings.scan_angle_deg,
                -180.0..=180.0,
                0.5,
                "°",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();

            if settings.dither == DitherMode::Threshold {
                ui.label("Threshold");
                changed |= raster_u8(
                    ui,
                    &mut settings.threshold,
                    &mut dragging,
                    &mut drag_stopped,
                );
                ui.end_row();
            }

            if settings.dither == DitherMode::Halftone {
                ui.label("Cells per inch");
                changed |= raster_value(
                    ui,
                    &mut settings.cells_per_inch,
                    1.0..=1000.0,
                    0.5,
                    "",
                    &mut dragging,
                    &mut drag_stopped,
                );
                ui.end_row();
                ui.label("Halftone angle");
                changed |= raster_value(
                    ui,
                    &mut settings.halftone_angle_deg,
                    -180.0..=180.0,
                    0.5,
                    "°",
                    &mut dragging,
                    &mut drag_stopped,
                );
                ui.end_row();
            }

            ui.label("Brightness");
            changed |= raster_value(
                ui,
                &mut settings.brightness,
                -1.0..=1.0,
                0.01,
                "",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("Contrast");
            changed |= raster_value(
                ui,
                &mut settings.contrast,
                -100.0..=100.0,
                1.0,
                "",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("Gamma");
            changed |= raster_value(
                ui,
                &mut settings.gamma,
                0.1..=4.0,
                0.05,
                "",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("Enhance radius");
            changed |= raster_value(
                ui,
                &mut settings.enhance_radius,
                0.0..=20.0,
                0.25,
                " px",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("Enhance amount");
            changed |= raster_value(
                ui,
                &mut settings.enhance_amount,
                0.0..=5.0,
                0.05,
                "",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("");
            changed |= ui
                .checkbox(&mut settings.invert, "Invert engraving")
                .changed();
            ui.end_row();

            ui.label("Bidirectional scan");
            changed |= ui
                .checkbox(&mut settings.bidirectional, "Alternate row direction")
                .changed();
            ui.end_row();
            ui.label("Overscan");
            changed |= raster_value(
                ui,
                &mut settings.overscan_percent,
                0.0..=50.0,
                0.1,
                "% speed",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("Pass-through");
            changed |= ui
                .checkbox(&mut settings.pass_through, "Use source pixels directly")
                .changed();
            ui.end_row();
            if settings.dither == DitherMode::Threshold {
                ui.label("Ramp length");
                changed |= raster_value(
                    ui,
                    &mut settings.ramp_length_mm,
                    0.0..=20.0,
                    0.1,
                    " mm",
                    &mut dragging,
                    &mut drag_stopped,
                );
                ui.end_row();
            }
            ui.label("Fill grouping");
            egui::ComboBox::from_id_salt("raster_fill_grouping")
                .selected_text(fill_grouping_name(settings.fill_grouping))
                .show_ui(ui, |ui| {
                    for grouping in [
                        FillGrouping::AllAtOnce,
                        FillGrouping::Grouped,
                        FillGrouping::Individual,
                    ] {
                        if ui
                            .selectable_value(
                                &mut settings.fill_grouping,
                                grouping,
                                fill_grouping_name(grouping),
                            )
                            .clicked()
                        {
                            changed = true;
                        }
                    }
                });
            ui.end_row();
            ui.label("Dot width correction");
            changed |= raster_value(
                ui,
                &mut settings.dot_width_correction_mm,
                0.0..=settings.interval_mm.min(2.0),
                0.01,
                " mm",
                &mut dragging,
                &mut drag_stopped,
            );
            ui.end_row();
            ui.label("");
            changed |= ui
                .checkbox(&mut settings.skip_blank_runs, "Skip blank runs")
                .changed();
            ui.end_row();
        });
    ui.weak(if settings.pass_through {
        "Pass-through engraves the image's stored pixels at native resolution; interval and DPI are ignored."
    } else {
        "These image-processing settings apply to every image on this layer."
    });
    ui.weak(dither_description(settings.dither));
    paint_dither_sample(
        ui,
        settings.dither,
        settings.cells_per_inch,
        settings.halftone_angle_deg,
    );

    if changed {
        if let Err(error) = settings.validate() {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            return;
        }
        let command = Command::SetLayerImageSettings {
            id: layer.id,
            settings,
        };
        edits.push(if dragging {
            Edit::Merge(command)
        } else {
            Edit::Apply(command)
        });
    }
    if drag_stopped {
        edits.push(Edit::Seal);
    }
}

fn fill_grouping_name(grouping: FillGrouping) -> &'static str {
    match grouping {
        FillGrouping::AllAtOnce => "All images at once",
        FillGrouping::Grouped => "Grouped images",
        FillGrouping::Individual => "Each image individually",
    }
}

fn raster_value(
    ui: &mut egui::Ui,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
    suffix: &str,
    dragging: &mut bool,
    drag_stopped: &mut bool,
) -> bool {
    let response = ui.add(
        egui::DragValue::new(value)
            .range(range)
            .speed(speed)
            .suffix(suffix),
    );
    *dragging |= response.dragged();
    *drag_stopped |= response.drag_stopped();
    response.changed()
}

fn raster_u8(
    ui: &mut egui::Ui,
    value: &mut u8,
    dragging: &mut bool,
    drag_stopped: &mut bool,
) -> bool {
    let response = ui.add(egui::DragValue::new(value).range(0..=255));
    *dragging |= response.dragged();
    *drag_stopped |= response.drag_stopped();
    response.changed()
}

pub(crate) fn dither_name(mode: DitherMode) -> &'static str {
    match mode {
        DitherMode::Threshold => "Threshold",
        DitherMode::Bayer4x4 => "Ordered",
        DitherMode::Atkinson => "Atkinson",
        DitherMode::FloydSteinberg => "Dither",
        DitherMode::Stucki => "Stucki",
        DitherMode::JarvisJudiceNinke => "Jarvis",
        DitherMode::Newsprint => "Newsprint",
        DitherMode::Halftone => "Halftone",
        DitherMode::Sketch => "Sketch",
        DitherMode::Grayscale => "Grayscale",
    }
}

pub(crate) fn dither_description(mode: DitherMode) -> &'static str {
    match mode {
        DitherMode::Threshold => "Two-tone output for artwork that is already black and white.",
        DitherMode::Bayer4x4 => "Ordered dots form a regular grid; useful for flat artwork.",
        DitherMode::Atkinson => "Retains detail in shaded images, with reduced detail in extremes.",
        DitherMode::FloydSteinberg => {
            "Dithered diffusion gives smooth photo shading without a regular pattern."
        }
        DitherMode::Stucki => "Smooth photo shading with faster processing than Jarvis.",
        DitherMode::JarvisJudiceNinke => "High quality photo shading with smooth midtones.",
        DitherMode::Newsprint => "A fixed-angle grid of dots imitates printed newsprint.",
        DitherMode::Halftone => "A rotated dot grid; cell density and angle are adjustable.",
        DitherMode::Sketch => {
            "High-pass edge mode emphasizes boundaries in drawings and handwriting."
        }
        DitherMode::Grayscale => "Varies laser power continuously to engrave tonal detail.",
    }
}

pub(crate) fn paint_dither_sample(
    ui: &mut egui::Ui,
    mode: DitherMode,
    cells_per_inch: f64,
    angle: f64,
) {
    let width = 48_u32;
    let height = 12_u32;
    let source_pixels: Vec<_> = (0..height)
        .flat_map(|_| (0..width).map(|x| ((x * 255) / (width - 1)) as u8))
        .collect();
    let Ok(source) = pf_core::GrayImage::new(width, height, source_pixels) else {
        return;
    };
    let sample = pf_core::prepare_for_engraving(
        &source,
        f64::from(width),
        f64::from(height),
        pf_core::RasterSettings {
            dither: mode,
            interval_mm: 1.0,
            cells_per_inch: cells_per_inch.clamp(1.0, 40.0),
            halftone_angle_deg: angle,
            ..Default::default()
        },
    )
    .ok();
    let Some(sample) = sample else { return };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(192.0, 48.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let cell = egui::vec2(rect.width() / width as f32, rect.height() / height as f32);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let value = sample.pixels()[y * width as usize + x];
            let color = egui::Color32::from_gray(value);
            let min = rect.min + egui::vec2(x as f32 * cell.x, y as f32 * cell.y);
            painter.rect_filled(egui::Rect::from_min_size(min, cell), 0.0, color);
        }
    }
    painter.rect_stroke(
        rect,
        0.0,
        ui.visuals().widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
}

/// The layer shown in the editor: the chosen one if it still exists,
/// otherwise the first layer.
fn current_layer(state: &AppState) -> Option<LayerId> {
    let doc = &state.document;
    state
        .selected_layer
        .filter(|id| doc.layer(*id).is_some())
        .or_else(|| doc.layers().first().map(|l| l.id))
}

fn layer_table(ui: &mut egui::Ui, state: &AppState, current: LayerId, edits: &mut Vec<Edit>) {
    let mut counts: HashMap<LayerId, usize> = HashMap::new();
    for shape in state.document.shapes() {
        *counts.entry(shape.layer_id).or_default() += 1;
    }
    let layers = state.document.layers();
    let last = layers.len().saturating_sub(1);
    for (index, layer) in layers.iter().enumerate() {
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    swatch(ui, layer.color);
                    ui.vertical(|ui| {
                        let response = ui.selectable_label(layer.id == current, &layer.name);
                        if response.double_clicked() {
                            edits.push(Edit::OpenLayerControl(layer.id));
                        } else if response.clicked() {
                            edits.push(Edit::Select(layer.id));
                        }
                        ui.weak(format!(
                            "{} · {} object(s) · {} mm/min · {}%",
                            mode_name(layer.mode),
                            counts.get(&layer.id).copied().unwrap_or(0),
                            number(layer.speed_mm_min),
                            number(layer.power_percent)
                        ));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let down = ui.add_enabled(index < last, egui::Button::new("▼").small());
                        if down.on_hover_text("Cut later").clicked() {
                            edits.push(Edit::Apply(Command::MoveLayer {
                                id: layer.id,
                                to: index + 1,
                            }));
                        }
                        let up = ui.add_enabled(index > 0, egui::Button::new("▲").small());
                        if up.on_hover_text("Cut earlier").clicked() {
                            edits.push(Edit::Apply(Command::MoveLayer {
                                id: layer.id,
                                to: index - 1,
                            }));
                        }
                        let mut output = layer.output_enabled;
                        if ui
                            .checkbox(&mut output, "")
                            .on_hover_text("Include in output")
                            .changed()
                        {
                            edits.push(Edit::Apply(Command::SetLayerOutput {
                                id: layer.id,
                                enabled: output,
                            }));
                        }
                        if ui
                            .small_button("Edit")
                            .on_hover_text("Open detailed layer settings")
                            .clicked()
                        {
                            edits.push(Edit::OpenLayerControl(layer.id));
                        }
                    });
                });
            });
    }
}

fn layer_editor(
    ui: &mut egui::Ui,
    layer: &Layer,
    profile: &MachineProfile,
    has_selection: bool,
    edits: &mut Vec<Edit>,
) {
    let id = layer.id;
    egui::Grid::new("layer_editor")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Name");
            let mut name = layer.name.clone();
            let response = ui.text_edit_singleline(&mut name);
            if response.changed() {
                edits.push(Edit::Merge(Command::SetLayerName { id, name }));
            }
            if response.lost_focus() {
                edits.push(Edit::Seal);
            }
            ui.end_row();

            ui.label("Mode");
            let mut mode = layer.mode;
            egui::ComboBox::from_id_salt("layer_mode")
                .selected_text(mode_name(mode))
                .show_ui(ui, |ui| {
                    for option in MODES {
                        ui.selectable_value(&mut mode, option, mode_name(option));
                    }
                });
            if mode != layer.mode {
                edits.push(Edit::Apply(Command::SetLayerMode { id, mode }));
            }
            ui.end_row();

            ui.label("Speed");
            edit_number(
                ui,
                edits,
                layer.speed_mm_min,
                1.0..=profile.max_feed_mm_min(),
                " mm/min",
                10.0,
                |speed| Command::SetLayerSpeed { id, speed },
            );
            ui.end_row();

            ui.label("Power");
            edit_number(
                ui,
                edits,
                layer.power_percent,
                0.0..=profile.max_power_percent(),
                " %",
                0.1,
                |power| Command::SetLayerPower { id, power },
            );
            ui.end_row();

            ui.label("Passes");
            edit_number(
                ui,
                edits,
                layer.passes,
                1..=MAX_PASSES,
                "",
                0.05,
                |passes| Command::SetLayerPasses { id, passes },
            );
            ui.end_row();

            ui.label("Output");
            let mut output = layer.output_enabled;
            if ui.checkbox(&mut output, "Include in output").changed() {
                edits.push(Edit::Apply(Command::SetLayerOutput {
                    id,
                    enabled: output,
                }));
            }
            ui.end_row();

            ui.label("Laser mode");
            let mut power_mode = layer.power_mode;
            ui.vertical(|ui| {
                ui.radio_value(&mut power_mode, PowerMode::M4Dynamic, "M4 dynamic")
                    .on_hover_text(
                        "Power follows the actual speed and is off while stopped. \
                         The safer choice for GRBL laser mode.",
                    );
                ui.radio_value(&mut power_mode, PowerMode::M3Constant, "M3 constant")
                    .on_hover_text(
                        "Constant power whatever the speed, so corners and \
                         slow-downs burn deeper.",
                    );
            });
            if power_mode != layer.power_mode {
                edits.push(Edit::Apply(Command::SetLayerPowerMode {
                    id,
                    mode: power_mode,
                }));
            }
            ui.end_row();

            if layer.mode == LayerMode::Line {
                ui.label("Kerf offset");
                edit_number(
                    ui,
                    edits,
                    layer.kerf_offset_mm,
                    -10.0..=10.0,
                    " mm",
                    0.01,
                    |offset_mm| Command::SetLayerKerfOffset { id, offset_mm },
                );
                ui.end_row();

                ui.label("Cut tabs");
                let mut tabs = layer.tab_settings;
                let enabled = ui.checkbox(&mut tabs.enabled, "Leave uncut bridges");
                if enabled.changed() {
                    edits.push(Edit::Apply(Command::SetLayerTabSettings {
                        id,
                        settings: tabs,
                    }));
                }
                ui.end_row();
                if tabs.enabled {
                    ui.label("Tab count");
                    let count = ui.add(egui::DragValue::new(&mut tabs.count).range(1..=20));
                    if count.changed() {
                        edits.push(Edit::Merge(Command::SetLayerTabSettings {
                            id,
                            settings: tabs,
                        }));
                    }
                    if count.drag_stopped() {
                        edits.push(Edit::Seal);
                    }
                    ui.end_row();
                    ui.label("Tab width");
                    let width = ui.add(
                        egui::DragValue::new(&mut tabs.width_mm)
                            .range(0.1..=50.0)
                            .suffix(" mm")
                            .speed(0.1),
                    );
                    if width.changed() {
                        edits.push(Edit::Merge(Command::SetLayerTabSettings {
                            id,
                            settings: tabs,
                        }));
                    }
                    if width.drag_stopped() {
                        edits.push(Edit::Seal);
                    }
                    ui.end_row();
                    ui.weak(
                        "Tabs apply evenly to closed cut paths. Preview shows bridges in amber.",
                    );
                    ui.end_row();
                }
            }
        });

    for warning in limit_warnings(layer, profile) {
        ui.colored_label(ui.visuals().error_fg_color, warning);
    }
    if layer.mode == LayerMode::Line && layer.kerf_offset_mm != 0.0 {
        ui.weak("Closed paths are offset for kerf compensation. Open paths are unchanged.");
    }
    ui.add_space(6.0);
    let assign = ui.add_enabled(
        has_selection,
        egui::Button::new("Move selected shapes to this layer"),
    );
    if assign.clicked() {
        edits.push(Edit::AssignSelection(id));
    }
}

fn fill_editor(ui: &mut egui::Ui, layer: &Layer, edits: &mut Vec<Edit>) {
    let mut settings = layer.fill_settings;
    let mut changed = false;
    ui.separator();
    ui.heading("Vector fill");
    egui::Grid::new("vector_fill_settings")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            ui.label("Line interval");
            let interval_response = ui.add(
                egui::DragValue::new(&mut settings.line_interval_mm)
                    .range(0.01..=10.0)
                    .suffix(" mm")
                    .speed(0.01),
            );
            changed |= interval_response.changed();
            if interval_response.drag_stopped() {
                edits.push(Edit::Seal);
            }
            ui.end_row();

            ui.label("Angle");
            let angle_response = ui.add(
                egui::DragValue::new(&mut settings.angle_deg)
                    .range(-360.0..=360.0)
                    .suffix("°")
                    .speed(1.0),
            );
            changed |= angle_response.changed();
            if angle_response.drag_stopped() {
                edits.push(Edit::Seal);
            }
            ui.end_row();

            ui.label("Fill rule");
            let old_rule = settings.rule;
            egui::ComboBox::from_id_salt("vector_fill_rule")
                .selected_text(match settings.rule {
                    FillRule::EvenOdd => "Even-odd",
                    FillRule::NonZero => "Non-zero winding",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut settings.rule, FillRule::EvenOdd, "Even-odd");
                    ui.selectable_value(&mut settings.rule, FillRule::NonZero, "Non-zero winding");
                });
            changed |= settings.rule != old_rule;
            ui.end_row();

            ui.label("Fill grouping");
            let old_grouping = settings.grouping;
            egui::ComboBox::from_id_salt("vector_fill_grouping")
                .selected_text(match settings.grouping {
                    VectorFillGrouping::AllAtOnce => "All shapes at once",
                    VectorFillGrouping::Grouped => "Groups together",
                    VectorFillGrouping::Individual => "Each shape individually",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut settings.grouping,
                        VectorFillGrouping::AllAtOnce,
                        "All shapes at once",
                    );
                    ui.selectable_value(
                        &mut settings.grouping,
                        VectorFillGrouping::Grouped,
                        "Groups together",
                    );
                    ui.selectable_value(
                        &mut settings.grouping,
                        VectorFillGrouping::Individual,
                        "Each shape individually",
                    );
                });
            changed |= settings.grouping != old_grouping;
            ui.end_row();

            ui.label("Cross-hatch");
            changed |= ui
                .checkbox(&mut settings.cross_hatch, "Add perpendicular pass")
                .changed();
            ui.end_row();
        });
    if changed {
        edits.push(Edit::Merge(Command::SetLayerFillSettings {
            id: layer.id,
            settings,
        }));
    }
    ui.weak(match settings.rule {
        FillRule::EvenOdd => "Alternating nested contours create holes regardless of direction.",
        FillRule::NonZero => "Nested contours create holes when their winding directions oppose.",
    });
}

/// A `DragValue` that records one undo step per drag. Values outside
/// `range` are shown as they are, never clamped silently.
fn edit_number<N: Numeric>(
    ui: &mut egui::Ui,
    edits: &mut Vec<Edit>,
    value: N,
    range: RangeInclusive<N>,
    suffix: &str,
    speed: f64,
    command: impl Fn(N) -> Command,
) {
    let mut edited = value;
    let response = ui.add(
        egui::DragValue::new(&mut edited)
            .range(range)
            .clamp_existing_to_range(false)
            .suffix(suffix)
            .speed(speed),
    );
    if response.changed() && edited != value {
        edits.push(if response.dragged() {
            Edit::Merge(command(edited))
        } else {
            Edit::Apply(command(edited))
        });
    }
    if response.drag_stopped() {
        edits.push(Edit::Seal);
    }
}

fn run(state: &mut AppState, edit: Edit) {
    match edit {
        Edit::Apply(command) => actions::apply(state, command),
        Edit::Merge(command) => actions::apply_merged(state, command),
        Edit::Seal => state.history.seal(),
        Edit::Select(id) => state.selected_layer = Some(id),
        Edit::OpenLayerControl(id) => {
            state.selected_layer = Some(id);
            state.layer_control_dialog = Some(id);
        }
        Edit::AssignSelection(id) => actions::assign_selection(state, id),
    }
}

fn swatch(ui: &mut egui::Ui, [r, g, b]: [u8; 3]) {
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(SWATCH_PX), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 2.0, egui::Color32::from_rgb(r, g, b));
}

fn mode_name(mode: LayerMode) -> &'static str {
    match mode {
        LayerMode::Line => "Line",
        LayerMode::Fill => "Fill",
        LayerMode::Image => "Image",
    }
}

#[cfg(test)]
fn settings_summary(layer: &Layer) -> String {
    let passes = if layer.passes == 1 {
        String::new()
    } else {
        format!(" · ×{}", layer.passes)
    };
    format!(
        "{} mm/min · {} %{passes}",
        number(layer.speed_mm_min),
        number(layer.power_percent)
    )
}

/// Whole numbers without decimals, others with one.
fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// Settings above the machine profile's limits. Export refuses these
/// layers (`pf_gcode::validate`); the panel only points them out.
fn limit_warnings(layer: &Layer, profile: &MachineProfile) -> Vec<String> {
    let mut warnings = Vec::new();
    if layer.speed_mm_min > profile.max_feed_mm_min() {
        warnings.push(format!(
            "Speed is above the machine maximum of {} mm/min.",
            number(profile.max_feed_mm_min())
        ));
    }
    if layer.power_percent > profile.max_power_percent() {
        warnings.push(format!(
            "Power is above the machine maximum of {} %.",
            number(profile.max_power_percent())
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_core::{Point, Rect};

    fn layer() -> Layer {
        Layer::new(LayerId(3), "Cut", [255, 0, 0])
    }

    fn limited_profile() -> MachineProfile {
        MachineProfile::new(
            Rect::new(Point::ORIGIN, Point::new(300.0, 200.0)),
            pf_core::Origin::BottomLeft,
            1000,
            3000.0,
            50.0,
            0.0,
        )
        .unwrap()
    }

    fn state_with_layers() -> (AppState, LayerId, LayerId) {
        let mut state = AppState::new();
        let a = state.document.add_layer("Red", [255, 0, 0]).unwrap();
        let b = state.document.add_layer("Blue", [0, 0, 255]).unwrap();
        (state, a, b)
    }

    #[test]
    fn summary_shows_speed_power_and_extra_passes() {
        let mut l = layer();
        assert_eq!(settings_summary(&l), "1000 mm/min · 10 %");
        l.power_percent = 12.5;
        l.passes = 3;
        assert_eq!(settings_summary(&l), "1000 mm/min · 12.5 % · ×3");
    }

    #[test]
    fn limits_are_pointed_out_not_clamped() {
        let mut l = layer();
        assert!(limit_warnings(&l, &limited_profile()).is_empty());
        l.speed_mm_min = 4000.0;
        l.power_percent = 80.0;
        let warnings = limit_warnings(&l, &limited_profile());
        assert_eq!(
            warnings,
            vec![
                "Speed is above the machine maximum of 3000 mm/min.",
                "Power is above the machine maximum of 50 %.",
            ]
        );
        assert_eq!(l.power_percent, 80.0);
    }

    #[test]
    fn current_layer_falls_back_to_the_first() {
        let (mut state, a, b) = state_with_layers();
        assert_eq!(current_layer(&state), Some(a));
        state.selected_layer = Some(b);
        assert_eq!(current_layer(&state), Some(b));
        state.selected_layer = Some(LayerId(99));
        assert_eq!(current_layer(&state), Some(a));
        assert_eq!(current_layer(&AppState::new()), None);
    }

    #[test]
    fn merged_edits_and_seal_make_one_undo_step_per_gesture() {
        let (mut state, a, _) = state_with_layers();
        for speed in [1100.0, 1200.0, 1300.0] {
            run(
                &mut state,
                Edit::Merge(Command::SetLayerSpeed { id: a, speed }),
            );
        }
        run(&mut state, Edit::Seal);
        run(
            &mut state,
            Edit::Merge(Command::SetLayerSpeed {
                id: a,
                speed: 1400.0,
            }),
        );
        actions::undo(&mut state);
        assert_eq!(state.document.layer(a).unwrap().speed_mm_min, 1300.0);
        actions::undo(&mut state);
        assert_eq!(state.document.layer(a).unwrap().speed_mm_min, 1000.0);
    }

    #[test]
    fn select_and_assign_route_to_state_and_actions() {
        let (mut state, a, b) = state_with_layers();
        let shape = state
            .document
            .add_shape(
                pf_core::ShapeKind::Rect(pf_core::RectShape::new(1.0, 1.0, 0.0).unwrap()),
                pf_core::Transform::identity(),
                a,
            )
            .unwrap();
        run(&mut state, Edit::Select(b));
        assert_eq!(state.selected_layer, Some(b));
        state.selection = vec![shape];
        run(&mut state, Edit::AssignSelection(b));
        assert_eq!(state.document.shape(shape).unwrap().layer_id, b);
        assert_eq!(state.history.undo_label(), Some("Assign to layer"));
    }

    #[test]
    fn panel_renders_headless() {
        let (mut state, _, _) = state_with_layers();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_layers(ui, &mut state);
            });
            // No renderer here to upload font textures to.
            output.textures_delta.clear();
        }
        // Drawing alone never edits the document.
        assert!(!state.history.can_undo());
    }
}
