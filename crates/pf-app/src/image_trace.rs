//! Preview and apply binary raster contours as editable vector paths.

use std::collections::HashMap;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::thread;

use egui::{Color32, Pos2, Rect, Sense, Stroke};
use pf_core::{ImageShape, Path, Point, Segment, ShapeId, ShapeKind, SubPath};

use crate::actions;
use crate::state::{AppState, StatusLevel};

const MAX_TRACE_EDGES: usize = 250_000;
const MAX_SKELETON_ITERATIONS: usize = 512;
const MAX_CENTERLINE_PIXELS: u64 = 4_000_000;

type TraceWorkerOutput = (Option<Arc<Vec<u8>>>, Vec<TracePath>);
type TraceWorkerResponse = (u64, Result<TraceWorkerOutput, String>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TraceMode {
    Contour,
    Centerline,
    Sketch,
}

#[derive(Debug, Clone)]
struct TracePath {
    points: Vec<Point>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct TraceOptions {
    cutoff: u8,
    threshold: u8,
    transparency: bool,
    ignore_less_than: u32,
    boundary: Option<[u32; 4]>,
    optimize: f32,
    smoothness: f32,
    mode: TraceMode,
    sketch_window_radius: u32,
    sketch_sensitivity: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PixelBoundary {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

#[derive(Debug)]
pub struct TraceDialog {
    image_id: ShapeId,
    width: u32,
    height: u32,
    rgba: Option<Arc<Vec<u8>>>,
    worker: Option<Receiver<TraceWorkerResponse>>,
    generation: u64,
    tracing: bool,
    pub cutoff: u8,
    pub threshold: u8,
    pub trace_transparency: bool,
    pub ignore_less_than: u32,
    pub smoothness: f32,
    pub optimize: f32,
    pub fade_image: bool,
    pub show_points: bool,
    pub remove_source: bool,
    boundary: Option<PixelBoundary>,
    boundary_start: Option<[f32; 2]>,
    pan_start: Option<(Pos2, egui::Vec2)>,
    paths: Vec<TracePath>,
    mode: TraceMode,
    sketch_window_radius: u32,
    sketch_sensitivity: f32,
    preview_zoom: f32,
    preview_pan: egui::Vec2,
    preview_error: Option<String>,
    maximized: bool,
    restore_rect: Option<Rect>,
    restore_pending: bool,
}

impl TraceDialog {
    fn key(
        &self,
    ) -> (
        u8,
        u8,
        bool,
        u32,
        f32,
        f32,
        Option<PixelBoundary>,
        TraceMode,
        u32,
        f32,
    ) {
        (
            self.cutoff,
            self.threshold,
            self.trace_transparency,
            self.ignore_less_than,
            self.smoothness,
            self.optimize,
            self.boundary,
            self.mode,
            self.sketch_window_radius,
            self.sketch_sensitivity,
        )
    }

    fn poll_worker(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        match worker.try_recv() {
            Ok((generation, result)) => {
                if generation == self.generation {
                    self.tracing = false;
                    match result {
                        Ok((rgba, contours)) => {
                            if rgba.is_some() {
                                self.rgba = rgba;
                            }
                            self.paths = contours;
                            self.preview_error = None;
                        }
                        Err(error) => {
                            self.paths.clear();
                            self.preview_error = Some(error);
                        }
                    }
                }
            }
            Err(TryRecvError::Empty) => self.worker = Some(worker),
            Err(TryRecvError::Disconnected) => {
                self.tracing = false;
                self.preview_error = Some("Image trace stopped unexpectedly".into());
            }
        }
    }

    fn recompute(&mut self) {
        let Some(rgba) = self.rgba.as_ref().cloned() else {
            return;
        };
        self.preview_error = None;
        let width = self.width;
        let height = self.height;
        let options = self.trace_options();
        self.spawn_worker(move || {
            trace_contours_for_options(&rgba, width, height, options)
                .map(|contours| (None, contours))
        });
    }

    fn trace_options(&self) -> TraceOptions {
        TraceOptions {
            cutoff: self.cutoff,
            threshold: self.threshold,
            transparency: self.trace_transparency,
            ignore_less_than: self.ignore_less_than,
            boundary: self.boundary.map(|b| [b.left, b.top, b.right, b.bottom]),
            optimize: self.optimize,
            smoothness: self.smoothness,
            mode: self.mode,
            sketch_window_radius: self.sketch_window_radius,
            sketch_sensitivity: self.sketch_sensitivity,
        }
    }

    fn spawn_worker(
        &mut self,
        work: impl FnOnce() -> Result<TraceWorkerOutput, String> + Send + 'static,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let (sender, receiver) = mpsc::channel();
        self.worker = Some(receiver);
        self.tracing = true;
        match thread::Builder::new()
            .name("image-trace-preview".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or_else(|payload| {
                        let message = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                            .unwrap_or("unknown panic");
                        Err(format!("Image trace failed safely: {message}"))
                    });
                let _ = sender.send((generation, result));
            }) {
            Ok(_) => {}
            Err(error) => {
                self.worker = None;
                self.tracing = false;
                self.preview_error = Some(format!("Could not start image trace: {error}"));
            }
        }
    }
}

pub fn open(state: &mut AppState, image_id: ShapeId) {
    let Some(shape) = state.document.shape(image_id) else {
        return;
    };
    let ShapeKind::Image(image) = &shape.kind else {
        return;
    };
    let encoded = image.encoded().to_vec();
    let width = image.width_px();
    let height = image.height_px();
    let mut dialog = TraceDialog {
        image_id,
        width,
        height,
        rgba: None,
        worker: None,
        generation: 0,
        tracing: false,
        cutoff: 0,
        threshold: 128,
        trace_transparency: false,
        ignore_less_than: 8,
        smoothness: 0.25,
        optimize: 0.2,
        fade_image: true,
        show_points: true,
        remove_source: false,
        mode: TraceMode::Contour,
        sketch_window_radius: 15,
        sketch_sensitivity: 0.2,
        preview_zoom: 1.0,
        preview_pan: egui::Vec2::ZERO,
        boundary: None,
        boundary_start: None,
        pan_start: None,
        paths: Vec::new(),
        preview_error: None,
        maximized: false,
        restore_rect: None,
        restore_pending: false,
    };
    let options = dialog.trace_options();
    dialog.spawn_worker(move || {
        let decoded = image::load_from_memory(&encoded)
            .map_err(|error| format!("Could not open image for tracing: {error}"))?
            .to_rgba8()
            .into_raw();
        let rgba = Arc::new(decoded);
        let contours = trace_contours_for_options(&rgba, width, height, options)?;
        Ok((Some(rgba), contours))
    });
    state.trace_dialog = Some(dialog);
}

pub fn show_dialog(ctx: &egui::Context, state: &mut AppState) {
    let Some(mut dialog) = state.trace_dialog.take() else {
        return;
    };
    dialog.poll_worker();
    if state.document.shape(dialog.image_id).is_none() {
        return;
    }
    if dialog.tracing {
        ctx.request_repaint_after(std::time::Duration::from_millis(40));
    }
    let old_key = dialog.key();
    let mut open = true;
    let mut apply = false;
    let mut close = false;
    let mut toggle_maximize = false;
    let restore_pending = dialog.restore_pending;
    let mut window = egui::Window::new("Trace Image")
        .default_size([850.0, 570.0])
        .resizable(!dialog.maximized)
        .open(&mut open)
        .constrain_to(ctx.content_rect());
    if dialog.maximized {
        window = window.fixed_rect(ctx.content_rect().shrink(8.0));
    } else if restore_pending && let Some(rect) = dialog.restore_rect {
        window = window.fixed_rect(rect);
    }
    let window_response = window.show(ctx, |ui| {
            let available = ui.available_size();
            let options_width = 300.0_f32.min((available.x * 0.42).max(250.0));
            let preview_width = (available.x - options_width - 16.0).max(240.0);
            let panel_height = (available.y - 34.0).max(180.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(preview_width, panel_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                    ui.heading("Trace preview");
                    ui.horizontal(|ui| {
                        if ui.small_button("−").on_hover_text("Zoom out").clicked() {
                            dialog.preview_zoom = (dialog.preview_zoom / 1.25).clamp(0.2, 8.0);
                        }
                        ui.label(format!("{:.0}%", dialog.preview_zoom * 100.0));
                        if ui.small_button("+").on_hover_text("Zoom in").clicked() {
                            dialog.preview_zoom = (dialog.preview_zoom * 1.25).clamp(0.2, 8.0);
                        }
                        if ui.small_button("Fit").on_hover_text("Fit image to preview").clicked() {
                            dialog.preview_zoom = 1.0;
                            dialog.preview_pan = egui::Vec2::ZERO;
                        }
                        ui.label("Scroll to zoom · Shift-drag to pan · drag to crop");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if dialog.maximized { "Restore" } else { "Maximize" };
                            if ui.small_button(label).clicked() {
                                toggle_maximize = true;
                            }
                        });
                    });
                    let available = egui::vec2(ui.available_width(), (ui.available_height() - 22.0).max(80.0));
                    let sense = if dialog.rgba.is_some() {
                        Sense::click_and_drag()
                    } else {
                        Sense::hover()
                    };
                    let (rect, response) = ui.allocate_exact_size(available, sense);
                    if let Some(texture) = state.raster_textures.get(&dialog.image_id) {
                        let fit_scale = (rect.width() / dialog.width as f32).min(rect.height() / dialog.height as f32);
                        if response.hovered() {
                            let (scroll, pointer) = ctx.input(|input| {
                                (input.smooth_scroll_delta.y, input.pointer.hover_pos())
                            });
                            if scroll.abs() > 0.0
                                && let Some(pointer) = pointer
                                && rect.contains(pointer)
                            {
                                let factor = (scroll / 300.0).exp();
                                let old_center = rect.center() + dialog.preview_pan;
                                let new_zoom = (dialog.preview_zoom * factor).clamp(0.2, 8.0);
                                let applied_factor = new_zoom / dialog.preview_zoom;
                                dialog.preview_pan += (pointer - old_center) * (1.0 - applied_factor);
                                dialog.preview_zoom = new_zoom;
                            }
                        }
                        let scale = fit_scale * dialog.preview_zoom;
                        let size = egui::vec2(dialog.width as f32 * scale, dialog.height as f32 * scale);
                        let image_rect = Rect::from_center_size(rect.center() + dialog.preview_pan, size);
                        let alpha = if dialog.fade_image { 105 } else { 255 };
                        ui.painter().with_clip_rect(rect).image(texture.id(), image_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::from_white_alpha(alpha));
                        if response.drag_started_by(egui::PointerButton::Primary)
                            && let Some(pointer) = response.interact_pointer_pos()
                            && image_rect.contains(pointer)
                        {
                            if ctx.input(|input| input.modifiers.shift) {
                                dialog.pan_start = Some((pointer, dialog.preview_pan));
                                dialog.boundary_start = None;
                            } else {
                                dialog.boundary_start = Some(screen_to_pixel(pointer, image_rect, dialog.width, dialog.height));
                                dialog.pan_start = None;
                            }
                        }
                        if response.dragged_by(egui::PointerButton::Primary)
                            && let (Some((start, pan)), Some(pointer)) = (dialog.pan_start, response.interact_pointer_pos())
                        {
                            dialog.preview_pan = pan + (pointer - start);
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary)
                            && let (Some(start), Some(pointer)) = (dialog.boundary_start.take(), response.interact_pointer_pos())
                        {
                            let end = screen_to_pixel(pointer, image_rect, dialog.width, dialog.height);
                            let left = start[0].min(end[0]).floor().clamp(0.0, dialog.width as f32) as u32;
                            let top = start[1].min(end[1]).floor().clamp(0.0, dialog.height as f32) as u32;
                            let right = start[0].max(end[0]).ceil().clamp(0.0, dialog.width as f32) as u32;
                            let bottom = start[1].max(end[1]).ceil().clamp(0.0, dialog.height as f32) as u32;
                            dialog.boundary = (right > left && bottom > top).then_some(PixelBoundary { left, top, right, bottom });
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary) {
                            dialog.pan_start = None;
                        }
                        let preview_painter = ui.painter().with_clip_rect(rect);
                        for trace_path in &dialog.paths {
                            if trace_path.points.len() < 2 { continue; }
                            let points = trace_path_preview_points(
                                trace_path,
                                image_rect,
                                dialog.width,
                                dialog.height,
                                dialog.smoothness,
                            );
                            let shape = if trace_path.closed {
                                egui::Shape::closed_line(points.clone(), Stroke::new(1.2, Color32::from_rgb(180, 45, 235)))
                            } else {
                                egui::Shape::line(points.clone(), Stroke::new(1.2, Color32::from_rgb(180, 45, 235)))
                            };
                            preview_painter.add(shape);
                            if dialog.show_points {
                                let node_points: Vec<_> = trace_path.points.iter().map(|point| pixel_to_screen(*point, image_rect, dialog.width, dialog.height)).collect();
                                for point in node_points.iter().step_by((node_points.len() / 500).max(1)) {
                                    preview_painter.circle_filled(*point, 1.6, Color32::from_rgb(180, 45, 235));
                                }
                            }
                        }
                        if let Some(boundary) = dialog.boundary {
                            let min = pixel_to_screen(Point::new(f64::from(boundary.left), f64::from(boundary.top)), image_rect, dialog.width, dialog.height);
                            let max = pixel_to_screen(Point::new(f64::from(boundary.right), f64::from(boundary.bottom)), image_rect, dialog.width, dialog.height);
                            preview_painter.rect_stroke(Rect::from_two_pos(min, max), 0.0, Stroke::new(1.0, Color32::YELLOW), egui::StrokeKind::Middle);
                        }
                    } else {
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Image preview unavailable", egui::FontId::default(), Color32::WHITE);
                    }
                    ui.label(format!("{} × {} px · {} traced path(s)", dialog.width, dialog.height, dialog.paths.len()));
                },
                );
                ui.separator();
                ui.allocate_ui_with_layout(
                    egui::vec2(options_width, panel_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                    ui.heading("Trace options");
                    egui::ComboBox::from_label("Trace mode")
                        .selected_text(match dialog.mode {
                            TraceMode::Contour => "Contour",
                            TraceMode::Centerline => "Centerline",
                            TraceMode::Sketch => "Sketch",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut dialog.mode, TraceMode::Contour, "Contour");
                            ui.selectable_value(&mut dialog.mode, TraceMode::Centerline, "Centerline");
                            ui.selectable_value(&mut dialog.mode, TraceMode::Sketch, "Sketch");
                        });
                    ui.add_enabled_ui(
                        dialog.rgba.is_some()
                            && !dialog.trace_transparency
                            && dialog.mode != TraceMode::Sketch,
                        |ui| {
                        ui.add(egui::Slider::new(&mut dialog.cutoff, 0..=255).text("Cutoff"));
                        ui.add(egui::Slider::new(&mut dialog.threshold, 0..=255).text("Threshold"));
                    });
                    ui.add_enabled(dialog.rgba.is_some(), egui::Checkbox::new(&mut dialog.trace_transparency, "Trace transparency"));
                    ui.add_enabled_ui(dialog.rgba.is_some(), |ui| {
                        let min_size_suffix = if dialog.mode == TraceMode::Centerline { " px" } else { " px²" };
                        ui.add(egui::DragValue::new(&mut dialog.ignore_less_than).range(0..=1_000_000).prefix("Ignore < ").suffix(min_size_suffix));
                        if dialog.mode == TraceMode::Sketch {
                            ui.add(egui::Slider::new(&mut dialog.sketch_window_radius, 3..=64).text("Local radius"));
                            ui.add(egui::Slider::new(&mut dialog.sketch_sensitivity, 0.05..=0.8).text("Sensitivity"));
                        }
                        ui.add(egui::Slider::new(&mut dialog.smoothness, 0.0..=1.33).text("Smoothness"));
                        ui.add(egui::Slider::new(&mut dialog.optimize, 0.0..=3.0).text("Optimize"));
                    });
                    ui.checkbox(&mut dialog.fade_image, "Fade image");
                    ui.checkbox(&mut dialog.show_points, "Show points");
                    if ui.button("Clear boundary").clicked() { dialog.boundary = None; }
                    ui.checkbox(&mut dialog.remove_source, "Remove source image after tracing");
                    if let Some(error) = &dialog.preview_error { ui.colored_label(ui.visuals().error_fg_color, error); }
                    if dialog.tracing { ui.horizontal(|ui| { ui.spinner(); ui.label("Preparing trace preview…"); }); }
                    ui.separator();
                    match dialog.mode {
                        TraceMode::Sketch => ui.label("Local adaptive contrast handles uneven lighting; adjust radius and sensitivity."),
                        _ => ui.label("Brightness range: values inside the cutoff/threshold range become traced regions."),
                    };
                    ui.label("Scroll to zoom; hold Shift and drag to pan. Drag to set a trace boundary.");
                },
                );
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add_enabled(!dialog.tracing && dialog.rgba.is_some(), egui::Button::new("Apply Trace")).clicked() { apply = true; }
                if ui.button("Cancel").clicked() { close = true; }
            });
        });
    if let Some(rect) = window_response.map(|response| response.response.rect)
        && toggle_maximize
    {
        if dialog.maximized {
            dialog.maximized = false;
            dialog.restore_pending = true;
        } else {
            dialog.restore_rect = Some(rect);
            dialog.maximized = true;
            dialog.restore_pending = false;
        }
    }
    if restore_pending {
        dialog.restore_pending = false;
    }
    if old_key != dialog.key() {
        dialog.recompute();
    }
    if apply {
        if dialog.paths.is_empty() {
            state.set_status(
                StatusLevel::Warning,
                "No image regions matched these trace settings",
            );
        } else {
            apply_trace(state, &dialog, dialog.remove_source);
            close = true;
        }
    }
    if !close && open {
        state.trace_dialog = Some(dialog);
    }
}

fn apply_trace(state: &mut AppState, dialog: &TraceDialog, remove_source: bool) {
    let Some(shape) = state.document.shape(dialog.image_id) else {
        return;
    };
    let (ShapeKind::Image(image), transform, layer) =
        (&shape.kind, shape.transform, shape.layer_id)
    else {
        return;
    };
    let paths: Vec<_> = dialog
        .paths
        .iter()
        .filter_map(|trace_path| trace_path_to_path(trace_path, image, dialog.smoothness))
        .collect();
    if paths.is_empty() {
        return;
    }
    state.selected_layer = Some(layer);
    for path in paths {
        actions::create_shape(state, ShapeKind::Path(path), transform);
    }
    actions::group_selection(state);
    if remove_source {
        actions::delete_shape(state, dialog.image_id);
    }
    state.set_status(
        StatusLevel::Info,
        "Image trace added as grouped editable vectors",
    );
}

fn trace_path_to_path(trace_path: &TracePath, image: &ImageShape, smoothness: f32) -> Option<Path> {
    if trace_path.points.len() < if trace_path.closed { 3 } else { 2 } {
        return None;
    }
    let points: Vec<_> = trace_path
        .points
        .iter()
        .map(|p| {
            Point::new(
                p.x * image.width_mm() / f64::from(image.width_px()),
                image.height_mm() - p.y * image.height_mm() / f64::from(image.height_px()),
            )
        })
        .collect();
    let n = points.len();
    let segment_count = if trace_path.closed { n } else { n - 1 };
    let segments = if segment_count > 0 {
        (0..segment_count)
            .map(|i| {
                let (p1, ctrl1, ctrl2, p2) =
                    trace_segment_controls(&points, trace_path.closed, i, smoothness);
                if smoothness > 0.0 && n > if trace_path.closed { 3 } else { 2 } {
                    Segment::CubicBezier {
                        from: p1,
                        ctrl1,
                        ctrl2,
                        to: p2,
                    }
                } else {
                    Segment::Line { from: p1, to: p2 }
                }
            })
            .collect()
    } else {
        return None;
    };
    SubPath::new(segments, trace_path.closed)
        .ok()
        .map(|subpath| Path::new(vec![subpath]))
}

fn trace_path_preview_points(
    trace_path: &TracePath,
    image_rect: Rect,
    width: u32,
    height: u32,
    smoothness: f32,
) -> Vec<Pos2> {
    let points = &trace_path.points;
    let n = points.len();
    let segment_count = if trace_path.closed {
        n
    } else {
        n.saturating_sub(1)
    };
    if segment_count == 0 {
        return Vec::new();
    }
    let curved = smoothness > 0.0 && n > if trace_path.closed { 3 } else { 2 };
    let steps = if curved { 12 } else { 1 };
    let mut preview = Vec::with_capacity(segment_count * steps + 1);
    for i in 0..segment_count {
        let (p1, ctrl1, ctrl2, p2) =
            trace_segment_controls(points, trace_path.closed, i, smoothness);
        let first_step = usize::from(i > 0);
        for step in first_step..=steps {
            let t = step as f64 / steps as f64;
            let point = if curved {
                let one_minus_t = 1.0 - t;
                let start_weight = one_minus_t * one_minus_t * one_minus_t;
                let ctrl1_weight = 3.0 * one_minus_t * one_minus_t * t;
                let ctrl2_weight = 3.0 * one_minus_t * t * t;
                let end_weight = t * t * t;
                Point::new(
                    p1.x * start_weight
                        + ctrl1.x * ctrl1_weight
                        + ctrl2.x * ctrl2_weight
                        + p2.x * end_weight,
                    p1.y * start_weight
                        + ctrl1.y * ctrl1_weight
                        + ctrl2.y * ctrl2_weight
                        + p2.y * end_weight,
                )
            } else {
                p1 + (p2 - p1) * t
            };
            preview.push(pixel_to_screen(point, image_rect, width, height));
        }
    }
    preview
}

fn trace_segment_controls(
    points: &[Point],
    closed: bool,
    index: usize,
    smoothness: f32,
) -> (Point, Point, Point, Point) {
    let n = points.len();
    let p0 = if index == 0 && !closed {
        points[0]
    } else {
        points[(index + n - 1) % n]
    };
    let p1 = points[index];
    let p2 = if index + 1 < n {
        points[index + 1]
    } else {
        points[0]
    };
    let p3 = if index + 2 < n {
        points[index + 2]
    } else if closed {
        points[(index + 2) % n]
    } else {
        p2
    };
    let k = f64::from(smoothness / 1.33) / 6.0;
    (p1, p1 + (p2 - p0) * k, p2 - (p3 - p1) * k, p2)
}

fn screen_to_pixel(point: Pos2, image_rect: Rect, width: u32, height: u32) -> [f32; 2] {
    [
        ((point.x - image_rect.left()) / image_rect.width()) * width as f32,
        ((point.y - image_rect.top()) / image_rect.height()) * height as f32,
    ]
}

fn pixel_to_screen(point: Point, image_rect: Rect, width: u32, height: u32) -> Pos2 {
    Pos2::new(
        image_rect.left() + point.x as f32 / width as f32 * image_rect.width(),
        image_rect.top() + point.y as f32 / height as f32 * image_rect.height(),
    )
}

fn trace_contours_for_options(
    rgba: &[u8],
    width: u32,
    height: u32,
    options: TraceOptions,
) -> Result<Vec<TracePath>, String> {
    let mut paths = match options.mode {
        TraceMode::Contour => trace_contours(
            rgba,
            width,
            height,
            options.cutoff,
            options.threshold,
            options.transparency,
            options.ignore_less_than,
            options.boundary,
            options.optimize,
        )
        .map(|contours| {
            contours
                .into_iter()
                .map(|points| TracePath {
                    points,
                    closed: true,
                })
                .collect()
        }),
        TraceMode::Centerline => trace_centerlines(
            rgba,
            width,
            height,
            options.cutoff,
            options.threshold,
            options.transparency,
            options.ignore_less_than,
            options.boundary,
            options.optimize,
        ),
        TraceMode::Sketch => trace_sketch(
            rgba,
            width,
            height,
            options.transparency,
            options.ignore_less_than,
            options.boundary,
            options.optimize,
            options.sketch_window_radius,
            options.sketch_sensitivity,
        )
        .map(|contours| {
            contours
                .into_iter()
                .map(|points| TracePath {
                    points,
                    closed: true,
                })
                .collect()
        }),
    }?;
    smooth_trace_paths(&mut paths, options.smoothness);
    Ok(paths)
}

fn smooth_trace_paths(paths: &mut [TracePath], smoothness: f32) {
    let passes = ((smoothness.clamp(0.0, 1.33) / 1.33) * 6.0).ceil() as usize;
    if passes == 0 {
        return;
    }
    for path in paths {
        let len = path.points.len();
        if len < 3 {
            continue;
        }
        for _ in 0..passes {
            let original = path.points.clone();
            for (index, point) in path.points.iter_mut().enumerate() {
                if !path.closed && (index == 0 || index + 1 == len) {
                    continue;
                }
                let previous = if index == 0 { len - 1 } else { index - 1 };
                let next = if index + 1 == len { 0 } else { index + 1 };
                let neighbor_midpoint = original[previous].lerp(original[next], 0.5);
                *point = original[index].lerp(neighbor_midpoint, 0.35);
            }
        }
    }
}

fn trace_contours(
    rgba: &[u8],
    width: u32,
    height: u32,
    cutoff: u8,
    threshold: u8,
    transparency: bool,
    ignore_less_than: u32,
    boundary: Option<[u32; 4]>,
    optimize: f32,
) -> Result<Vec<Vec<Point>>, String> {
    let (mask, [x0, y0, x1, y1]) = make_trace_mask(
        rgba,
        width,
        height,
        cutoff,
        threshold,
        transparency,
        boundary,
    )?;
    trace_mask_contours(
        mask,
        width,
        height,
        [x0, y0, x1, y1],
        ignore_less_than,
        optimize,
    )
}

fn trace_mask_contours(
    mask: Vec<bool>,
    width: u32,
    height: u32,
    [x0, y0, x1, y1]: [u32; 4],
    ignore_less_than: u32,
    optimize: f32,
) -> Result<Vec<Vec<Point>>, String> {
    if x1 <= x0 || y1 <= y0 {
        return Ok(Vec::new());
    }
    let mut edges = Vec::<((u32, u32), (u32, u32))>::new();
    let filled = |x: i64, y: i64| -> bool {
        x >= 0
            && y >= 0
            && x < i64::from(width)
            && y < i64::from(height)
            && mask[y as usize * width as usize + x as usize]
    };
    for y in y0..y1 {
        for x in x0..x1 {
            if !filled(i64::from(x), i64::from(y)) {
                continue;
            }
            let (x1, y1) = (x + 1, y + 1);
            if !filled(i64::from(x), i64::from(y) - 1) {
                push_edge(&mut edges, ((x, y), (x1, y)))?;
            }
            if !filled(i64::from(x) + 1, i64::from(y)) {
                push_edge(&mut edges, ((x1, y), (x1, y1)))?;
            }
            if !filled(i64::from(x), i64::from(y) + 1) {
                push_edge(&mut edges, ((x1, y1), (x, y1)))?;
            }
            if !filled(i64::from(x) - 1, i64::from(y)) {
                push_edge(&mut edges, ((x, y1), (x, y)))?;
            }
        }
    }
    let mut outgoing: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (index, (start, _)) in edges.iter().enumerate() {
        outgoing.entry(*start).or_default().push(index);
    }
    let mut used = vec![false; edges.len()];
    let mut contours = Vec::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        let start = edges[first].0;
        let mut contour = vec![Point::new(f64::from(start.0), f64::from(start.1))];
        let mut edge_index = first;
        for _ in 0..=edges.len() {
            if used[edge_index] {
                break;
            }
            used[edge_index] = true;
            let (from, to) = edges[edge_index];
            contour.push(Point::new(f64::from(to.0), f64::from(to.1)));
            if to == start {
                break;
            }
            let incoming = direction(from, to);
            let Some(candidates) = outgoing.get(&to) else {
                break;
            };
            let next = candidates
                .iter()
                .copied()
                .filter(|index| !used[*index])
                .min_by_key(|index| {
                    turn_rank(incoming, direction(edges[*index].0, edges[*index].1))
                });
            let Some(next) = next else {
                break;
            };
            edge_index = next;
        }
        if contour.len() >= 4 && contour.first() == contour.last() {
            contour.pop();
            if polygon_area(&contour).abs() >= f64::from(ignore_less_than) {
                let simplified = if optimize > 0.0 {
                    simplify_loop(&contour, f64::from(optimize) * 0.8)
                } else {
                    contour
                };
                if simplified.len() >= 3 {
                    contours.push(simplified);
                }
            }
        }
    }
    Ok(contours)
}

fn trace_centerlines(
    rgba: &[u8],
    width: u32,
    height: u32,
    cutoff: u8,
    threshold: u8,
    transparency: bool,
    ignore_less_than: u32,
    boundary: Option<[u32; 4]>,
    optimize: f32,
) -> Result<Vec<TracePath>, String> {
    let (mut skeleton, [x0, y0, x1, y1]) = make_trace_mask(
        rgba,
        width,
        height,
        cutoff,
        threshold,
        transparency,
        boundary,
    )?;
    let crop_pixels = u64::from(x1.saturating_sub(x0)) * u64::from(y1.saturating_sub(y0));
    if crop_pixels > MAX_CENTERLINE_PIXELS {
        return Err("centerline trace is limited to 4 megapixels; crop the image first".into());
    }
    if x1 <= x0 || y1 <= y0 {
        return Ok(Vec::new());
    }
    thin_skeleton(&mut skeleton, width, height, [x0, y0, x1, y1])?;
    skeleton_paths(&skeleton, width, height, ignore_less_than, optimize)
}

fn trace_sketch(
    rgba: &[u8],
    width: u32,
    height: u32,
    transparency: bool,
    ignore_less_than: u32,
    boundary: Option<[u32; 4]>,
    optimize: f32,
    window_radius: u32,
    sensitivity: f32,
) -> Result<Vec<Vec<Point>>, String> {
    let (mask, bounds) = make_sketch_mask(
        rgba,
        width,
        height,
        transparency,
        boundary,
        window_radius,
        sensitivity,
    )?;
    trace_mask_contours(mask, width, height, bounds, ignore_less_than, optimize)
}

/// Sauvola-style adaptive thresholding with sliding window sums. The temporary
/// storage is one grayscale crop plus per-column accumulators, not full-size
/// summed-area tables.
fn make_sketch_mask(
    rgba: &[u8],
    width: u32,
    height: u32,
    transparency: bool,
    boundary: Option<[u32; 4]>,
    window_radius: u32,
    sensitivity: f32,
) -> Result<(Vec<bool>, [u32; 4]), String> {
    if transparency {
        return make_trace_mask(rgba, width, height, 0, 255, true, boundary);
    }
    let pixel_count = u64::from(width) * u64::from(height);
    let expected = usize::try_from(pixel_count)
        .ok()
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "image dimensions are too large to trace".to_owned())?;
    if rgba.len() != expected {
        return Err("image pixel buffer is invalid".into());
    }
    let [x0, y0, x1, y1] = boundary.unwrap_or([0, 0, width, height]);
    let bounds = [x0.min(width), y0.min(height), x1.min(width), y1.min(height)];
    let [x0, y0, x1, y1] = bounds;
    let roi_width = (x1 - x0) as usize;
    let roi_height = (y1 - y0) as usize;
    let mut mask = vec![false; pixel_count as usize];
    if roi_width == 0 || roi_height == 0 {
        return Ok((mask, bounds));
    }
    let mut gray = vec![255_u8; roi_width * roi_height];
    for y in 0..roi_height {
        for x in 0..roi_width {
            let src = ((y + y0 as usize) * width as usize + x + x0 as usize) * 4;
            gray[y * roi_width + x] = if rgba[src + 3] == 0 {
                255
            } else {
                ((u32::from(rgba[src]) * 299
                    + u32::from(rgba[src + 1]) * 587
                    + u32::from(rgba[src + 2]) * 114)
                    / 1000) as u8
            };
        }
    }
    let radius = window_radius.max(1) as usize;
    let mut column_sum = vec![0_u64; roi_width];
    let mut column_square_sum = vec![0_u64; roi_width];
    for y in 0..=radius.min(roi_height - 1) {
        for x in 0..roi_width {
            let value = u64::from(gray[y * roi_width + x]);
            column_sum[x] += value;
            column_square_sum[x] += value * value;
        }
    }
    let sensitivity = f64::from(sensitivity.clamp(0.0, 1.0));
    for y in 0..roi_height {
        if y > 0 {
            if y > radius {
                let outgoing_y = y - radius - 1;
                for x in 0..roi_width {
                    let value = u64::from(gray[outgoing_y * roi_width + x]);
                    column_sum[x] -= value;
                    column_square_sum[x] -= value * value;
                }
            }
            let incoming_y = y + radius;
            if incoming_y < roi_height {
                for x in 0..roi_width {
                    let value = u64::from(gray[incoming_y * roi_width + x]);
                    column_sum[x] += value;
                    column_square_sum[x] += value * value;
                }
            }
        }
        let mut local_sum = 0_u64;
        let mut local_square_sum = 0_u64;
        for x in 0..=radius.min(roi_width - 1) {
            local_sum += column_sum[x];
            local_square_sum += column_square_sum[x];
        }
        for x in 0..roi_width {
            let left = x.saturating_sub(radius);
            let right = (x + radius).min(roi_width - 1);
            let top = y.saturating_sub(radius);
            let bottom = (y + radius).min(roi_height - 1);
            let count = ((right - left + 1) * (bottom - top + 1)) as f64;
            let mean = local_sum as f64 / count;
            let variance = (local_square_sum as f64 / count - mean * mean).max(0.0);
            let local_threshold =
                (mean * (1.0 + sensitivity * (variance.sqrt() / 128.0 - 1.0))).clamp(0.0, 255.0);
            let index = (y + y0 as usize) * width as usize + x + x0 as usize;
            let source = index * 4;
            mask[index] =
                rgba[source + 3] > 0 && f64::from(gray[y * roi_width + x]) < local_threshold;
            if x + 1 < roi_width {
                if x >= radius {
                    let outgoing_x = x - radius;
                    local_sum -= column_sum[outgoing_x];
                    local_square_sum -= column_square_sum[outgoing_x];
                }
                let incoming_x = x + radius + 1;
                if incoming_x < roi_width {
                    local_sum += column_sum[incoming_x];
                    local_square_sum += column_square_sum[incoming_x];
                }
            }
        }
    }
    Ok((mask, bounds))
}

fn make_trace_mask(
    rgba: &[u8],
    width: u32,
    height: u32,
    cutoff: u8,
    threshold: u8,
    transparency: bool,
    boundary: Option<[u32; 4]>,
) -> Result<(Vec<bool>, [u32; 4]), String> {
    let pixel_count = u64::from(width) * u64::from(height);
    let expected = usize::try_from(pixel_count)
        .ok()
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "image dimensions are too large to trace".to_owned())?;
    if rgba.len() != expected {
        return Err("image pixel buffer is invalid".into());
    }
    let [x0, y0, x1, y1] = boundary.unwrap_or([0, 0, width, height]);
    let bounds = [x0.min(width), y0.min(height), x1.min(width), y1.min(height)];
    let [x0, y0, x1, y1] = bounds;
    let mut mask = vec![false; pixel_count as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            let at = (y as usize * width as usize + x as usize) * 4;
            let [r, g, b, a] = [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]];
            // Weighted luminance requires more than 16 bits (255 * 587 exceeds u16).
            let gray =
                ((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000) as u8;
            mask[y as usize * width as usize + x as usize] = if transparency {
                a > 0
            } else {
                a > 0 && gray >= cutoff && gray <= threshold
            };
        }
    }
    Ok((mask, bounds))
}

fn thin_skeleton(
    mask: &mut [bool],
    width: u32,
    height: u32,
    [x0, y0, x1, y1]: [u32; 4],
) -> Result<(), String> {
    if width < 3 || height < 3 {
        return Ok(());
    }
    let width = width as usize;
    let mut removals = Vec::new();
    for _ in 0..MAX_SKELETON_ITERATIONS {
        let mut changed = false;
        for phase in 0..2 {
            removals.clear();
            for y in y0.max(1)..y1.min(height as u32 - 1) {
                for x in x0.max(1)..x1.min(width as u32 - 1) {
                    let center = y as usize * width + x as usize;
                    if !mask[center] {
                        continue;
                    }
                    let p = [
                        mask[center - width],
                        mask[center - width + 1],
                        mask[center + 1],
                        mask[center + width + 1],
                        mask[center + width],
                        mask[center + width - 1],
                        mask[center - 1],
                        mask[center - width - 1],
                    ];
                    let neighbors = p.iter().filter(|&&on| on).count();
                    if !(2..=6).contains(&neighbors) {
                        continue;
                    }
                    let transitions = (0..8)
                        .filter(|&index| !p[index] && p[(index + 1) % 8])
                        .count();
                    if transitions != 1 {
                        continue;
                    }
                    let (n, e, s, w) = (p[0], p[2], p[4], p[6]);
                    let removable = if phase == 0 {
                        !(n && e && s) && !(e && s && w)
                    } else {
                        !(n && e && w) && !(n && s && w)
                    };
                    if removable {
                        removals.push(center);
                    }
                }
            }
            if !removals.is_empty() {
                changed = true;
                for &index in &removals {
                    mask[index] = false;
                }
            }
        }
        if !changed {
            return Ok(());
        }
    }
    Err("centerline thinning did not converge; crop the image or simplify it".into())
}

fn skeleton_paths(
    skeleton: &[bool],
    width: u32,
    height: u32,
    ignore_less_than: u32,
    optimize: f32,
) -> Result<Vec<TracePath>, String> {
    let mut visited = vec![0_u8; skeleton.len()];
    let mut paths = Vec::new();
    let mut edge_count = 0;
    for index in 0..skeleton.len() {
        if !skeleton[index] {
            continue;
        }
        let neighbors = skeleton_neighbors(skeleton, width, height, index);
        if neighbors.is_empty() || neighbors.len() == 2 {
            continue;
        }
        for &(next, direction) in &neighbors {
            if edge_visited(&visited, index, direction) {
                continue;
            }
            let path = walk_skeleton_path(
                skeleton,
                width,
                height,
                &mut visited,
                index,
                next,
                direction,
                &mut edge_count,
            )?;
            keep_skeleton_path(path, ignore_less_than, optimize, &mut paths);
        }
    }
    // Remaining unvisited edges are closed loops with no endpoint or junction.
    for index in 0..skeleton.len() {
        if !skeleton[index] {
            continue;
        }
        for &(next, direction) in &skeleton_neighbors(skeleton, width, height, index) {
            if edge_visited(&visited, index, direction) {
                continue;
            }
            let path = walk_skeleton_path(
                skeleton,
                width,
                height,
                &mut visited,
                index,
                next,
                direction,
                &mut edge_count,
            )?;
            keep_skeleton_path(path, ignore_less_than, optimize, &mut paths);
        }
    }
    Ok(paths)
}

fn skeleton_neighbors(
    skeleton: &[bool],
    width: u32,
    height: u32,
    index: usize,
) -> Vec<(usize, u8)> {
    const DIRECTIONS: [(i32, i32); 8] = [
        (0, -1),
        (1, -1),
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
    ];
    let x = (index % width as usize) as i32;
    let y = (index / width as usize) as i32;
    let mut result = Vec::with_capacity(8);
    for (direction, (dx, dy)) in DIRECTIONS.into_iter().enumerate() {
        let (nx, ny) = (x + dx, y + dy);
        if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
            continue;
        }
        let next = ny as usize * width as usize + nx as usize;
        if !skeleton[next] {
            continue;
        }
        if dx != 0 && dy != 0 {
            let side_a = y as usize * width as usize + nx as usize;
            let side_b = ny as usize * width as usize + x as usize;
            if skeleton[side_a] || skeleton[side_b] {
                continue;
            }
        }
        result.push((next, direction as u8));
    }
    result
}

fn edge_visited(visited: &[u8], index: usize, direction: u8) -> bool {
    visited[index] & (1 << direction) != 0
}

fn mark_skeleton_edge(visited: &mut [u8], from: usize, to: usize, direction: u8) {
    visited[from] |= 1 << direction;
    visited[to] |= 1 << ((direction + 4) % 8);
}

#[allow(clippy::too_many_arguments)]
fn walk_skeleton_path(
    skeleton: &[bool],
    width: u32,
    height: u32,
    visited: &mut [u8],
    start: usize,
    mut current: usize,
    first_direction: u8,
    edge_count: &mut usize,
) -> Result<TracePath, String> {
    let to_point = |index: usize| {
        Point::new(
            (index % width as usize) as f64 + 0.5,
            (index / width as usize) as f64 + 0.5,
        )
    };
    let mut points = vec![to_point(start)];
    mark_skeleton_edge(visited, start, current, first_direction);
    *edge_count += 1;
    points.push(to_point(current));
    let mut previous = start;
    let mut closed = false;
    loop {
        if points.len() >= MAX_TRACE_EDGES {
            return Err("centerline trace is too complex; crop the image first".into());
        }
        let neighbors = skeleton_neighbors(skeleton, width, height, current);
        if neighbors.len() != 2 {
            break;
        }
        let Some(&(next, direction)) = neighbors.iter().find(|&&(next, direction)| {
            next != previous && !edge_visited(visited, current, direction)
        }) else {
            break;
        };
        mark_skeleton_edge(visited, current, next, direction);
        *edge_count += 1;
        if *edge_count > MAX_TRACE_EDGES {
            return Err("centerline trace is too complex; crop the image first".into());
        }
        if next == start {
            closed = true;
            break;
        }
        points.push(to_point(next));
        previous = current;
        current = next;
    }
    Ok(TracePath { points, closed })
}

fn keep_skeleton_path(
    mut path: TracePath,
    ignore_less_than: u32,
    optimize: f32,
    paths: &mut Vec<TracePath>,
) {
    let mut length = path
        .points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum::<f64>();
    if path.closed && path.points.len() > 1 {
        length += path.points[path.points.len() - 1].distance(path.points[0]);
    }
    if length < f64::from(ignore_less_than) {
        return;
    }
    if optimize > 0.0 {
        let tolerance = f64::from(optimize) * 0.8;
        if path.closed {
            path.points = simplify_loop(&path.points, tolerance);
        } else {
            rdp(&mut path.points, tolerance);
        }
    }
    if path.points.len() >= if path.closed { 3 } else { 2 } {
        paths.push(path);
    }
}

fn push_edge(
    edges: &mut Vec<((u32, u32), (u32, u32))>,
    edge: ((u32, u32), (u32, u32)),
) -> Result<(), String> {
    if edges.len() >= MAX_TRACE_EDGES {
        return Err("trace is too complex; crop the image or adjust trace settings".into());
    }
    edges.push(edge);
    Ok(())
}

fn direction(from: (u32, u32), to: (u32, u32)) -> u8 {
    if to.0 > from.0 {
        0
    } else if to.1 > from.1 {
        1
    } else if to.0 < from.0 {
        2
    } else {
        3
    }
}
fn turn_rank(incoming: u8, outgoing: u8) -> u8 {
    match outgoing.wrapping_sub(incoming) % 4 {
        1 => 0,
        0 => 1,
        3 => 2,
        _ => 3,
    }
}
fn polygon_area(points: &[Point]) -> f64 {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum::<f64>()
        .abs()
        / 2.0
}
fn simplify_loop(points: &[Point], tolerance: f64) -> Vec<Point> {
    if points.len() <= 4 || tolerance <= 0.0 {
        return points.to_vec();
    }
    // Split the closed ring at its farthest pair so iterative RDP preserves both arcs.
    let mut farthest = (0, 1, 0.0_f64);
    for (i, point) in points.iter().enumerate().skip(1) {
        let distance = points[0].distance(*point);
        if distance > farthest.2 {
            farthest = (0, i, distance);
        }
    }
    let mut first = points[farthest.0..=farthest.1].to_vec();
    let mut second = points[farthest.1..]
        .iter()
        .chain(points[..=farthest.0].iter())
        .copied()
        .collect::<Vec<_>>();
    rdp(&mut first, tolerance);
    rdp(&mut second, tolerance);
    let mut result = first;
    result.pop();
    result.extend(second);
    result.pop();
    result
}
fn rdp(points: &mut Vec<Point>, tolerance: f64) {
    if points.len() < 3 {
        return;
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        let a = points[start];
        let b = points[end];
        let mut farthest = (0.0, None);
        for index in start + 1..end {
            let distance = point_line_distance(points[index], a, b);
            if distance > farthest.0 {
                farthest = (distance, Some(index));
            }
        }
        if farthest.0 > tolerance
            && let Some(index) = farthest.1
        {
            keep[index] = true;
            stack.push((start, index));
            stack.push((index, end));
        }
    }
    *points = points
        .iter()
        .zip(keep)
        .filter_map(|(point, keep)| keep.then_some(*point))
        .collect();
}
fn point_line_distance(point: Point, a: Point, b: Point) -> f64 {
    let delta = b - a;
    let length = delta.dot(delta);
    if length == 0.0 {
        return point.distance(a);
    }
    let t = ((point - a).dot(delta) / length).clamp(0.0, 1.0);
    point.distance(a + delta * t)
}
