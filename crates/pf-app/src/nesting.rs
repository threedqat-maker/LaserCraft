//! Built-in part nesting for selected vectors inside a selected work-area rectangle.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

use egui::{Context, DragValue};
use geo::{Buffer, Coord, Intersects, LineString, MultiPolygon, Polygon};
use pf_core::{Command, Point, Shape, ShapeKind, Transform, flatten_path};

use crate::state::{AppState, NestingWorker, NestingWorkerEvent, StatusLevel};
use crate::{actions, modifiers};

const FLAT_TOLERANCE_MM: f64 = 0.08;

#[derive(Clone)]
struct NestPart {
    shapes: Vec<Shape>,
    bounds: pf_core::Rect,
    geometry: Option<MultiPolygon<f64>>,
    buffered: Option<MultiPolygon<f64>>,
}

#[derive(Clone)]
struct PlacedPart {
    bounds: pf_core::Rect,
    geometry: MultiPolygon<f64>,
    buffered: MultiPolygon<f64>,
}

#[derive(Clone, Copy)]
struct NestOptions {
    true_mode: bool,
    spacing: f64,
    lock_rotation: bool,
    rotation_step: f64,
    optimization_seconds: f64,
}

struct LayoutResult {
    transforms: Vec<(pf_core::ShapeId, Transform)>,
    placed: usize,
    top: f64,
    right: f64,
}

/// Presents shared options for Quick Nest and True Nest.
pub fn show_dialog(ctx: &Context, state: &mut AppState) {
    if !state.nesting_dialog_open {
        return;
    }
    if state.nesting_worker.is_some() {
        let mut open = state.nesting_dialog_open;
        egui::Window::new("Nesting")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                if let Some(worker) = state.nesting_worker.as_ref() {
                    ui.label(format!(
                        "Searching layouts: {} of {} placement attempts",
                        worker.completed, worker.total
                    ));
                    ui.add(
                        egui::ProgressBar::new(if worker.total == 0 {
                            0.0
                        } else {
                            worker.completed as f32 / worker.total as f32
                        })
                        .show_percentage(),
                    );
                    if ui.button("Stop and keep the best layout so far").clicked() {
                        worker.cancel.store(true, Ordering::Relaxed);
                    }
                }
            });
        if !open {
            if let Some(worker) = state.nesting_worker.as_ref() {
                worker.cancel.store(true, Ordering::Relaxed);
            }
        }
        state.nesting_dialog_open = open;
        return;
    }
    let mut open = state.nesting_dialog_open;
    let mut run = false;
    let mut external = false;
    egui::Window::new("Nesting")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.label("Select an axis-aligned rectangle as the container, then select the parts to arrange inside it.");
            let candidate_containers = state
                .selection
                .iter()
                .filter_map(|id| state.document.shape(*id))
                .filter(|shape| {
                    matches!(shape.kind, ShapeKind::Rect(_))
                        && !state.document.is_grouped_shape(shape.id)
                        && is_axis_aligned(shape.transform)
                })
                .map(|shape| shape.id)
                .collect::<Vec<_>>();
            let selected_units = modifiers::size_selection_units(state);
            let parts_count = selected_units
                .iter()
                .filter(|(_, _, shapes, _)| {
                    !shapes
                        .iter()
                        .any(|shape| candidate_containers.contains(&shape.id))
                })
                .count();
            let ready = candidate_containers.len() == 1 && parts_count > 0;
            if ready {
                ui.label(format!(
                    "Selection detected: 1 container and {parts_count} part(s)."
                ));
            } else if candidate_containers.len() != 1 {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    "Select exactly one ungrouped, axis-aligned rectangle as the container.",
                );
            } else {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    "Select at least one part in addition to the container.",
                );
            }
            ui.horizontal(|ui| {
                ui.selectable_value(&mut state.nesting_true_mode, false, "Quick Nest");
                ui.selectable_value(&mut state.nesting_true_mode, true, "True Nest");
            });
            ui.label(if state.nesting_true_mode {
                "True Nest checks closed contours; raster images use their full rectangular bounds."
            } else {
                "Quick Nest packs object bounding boxes and allows 0° / 90° orientations."
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("Part spacing");
                ui.add(DragValue::new(&mut state.nesting_padding_mm).range(0.0..=100.0).speed(0.1).suffix(" mm"));
            });
            ui.horizontal(|ui| {
                ui.label("Container edge buffer");
                ui.add(DragValue::new(&mut state.nesting_edge_buffer_mm).range(0.0..=1000.0).speed(0.1).suffix(" mm"));
            });
            ui.checkbox(&mut state.nesting_lock_inner, "Keep enclosed objects with their surrounding part");
            ui.checkbox(&mut state.nesting_lock_rotation, "Lock part rotation");
            if state.nesting_true_mode {
                ui.horizontal(|ui| {
                    ui.label("Rotation increment");
                    ui.add(DragValue::new(&mut state.nesting_rotation_step_degrees).range(1.0..=90.0).speed(1.0).suffix("°"));
                });
                ui.horizontal(|ui| {
                    ui.label("Optimization time");
                    ui.add(DragValue::new(&mut state.nesting_optimization_seconds).range(0.1..=30.0).speed(0.1).suffix(" s"));
                });
            }
            ui.add_enabled(false, egui::Checkbox::new(&mut state.nesting_allow_multiple_pages, "Continue onto additional pages (workspace pages are not supported yet)"));
            ui.separator();
            if let Some(notice) = state.nesting_notice.as_ref() {
                ui.colored_label(egui::Color32::LIGHT_RED, notice);
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(ready, egui::Button::new("Nest")).clicked() { run = true; }
                if ui.add_enabled(ready, egui::Button::new("Prepare for SVGNest…")).clicked() { external = true; }
                if ui.button("Cancel").clicked() { state.nesting_dialog_open = false; }
            });
        });
    state.nesting_dialog_open = open && state.nesting_dialog_open;
    if run {
        start_nesting(state);
    }
    if external {
        export_for_svgnest(ctx, state);
    }
}

/// Applies worker progress and commits its final transforms on the UI thread.
pub fn poll_worker(state: &mut AppState) {
    let Some(worker) = state.nesting_worker.as_mut() else {
        return;
    };
    let mut events = Vec::new();
    let mut disconnected = false;
    loop {
        match worker.receiver.try_recv() {
            Ok(event) => events.push(event),
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => {
                disconnected = true;
                break;
            }
        }
    }
    for event in events {
        match event {
            NestingWorkerEvent::Progress(completed, total) => {
                if let Some(worker) = state.nesting_worker.as_mut() {
                    worker.completed = completed;
                    worker.total = total;
                }
            }
            NestingWorkerEvent::Finished {
                transforms,
                placed,
                total,
                skipped,
                cancelled,
            } => {
                if !transforms.is_empty() {
                    actions::apply(state, Command::SetTransforms(transforms));
                }
                state.nesting_worker = None;
                if placed == 0 {
                    let message = if skipped > 0 {
                        format!(
                            "No supported parts fit. {skipped} open or degenerate part(s) were skipped."
                        )
                    } else {
                        "No selected parts fit inside the container with the current settings."
                            .to_owned()
                    };
                    state.nesting_notice = Some(message.clone());
                    state.set_status(StatusLevel::Warning, message);
                } else {
                    state.nesting_dialog_open = false;
                    let unplaced = total.saturating_sub(placed);
                    let stop_note = if cancelled {
                        " Search stopped early."
                    } else {
                        ""
                    };
                    let skipped_note = if skipped > 0 {
                        format!(" {skipped} open or degenerate part(s) were skipped.")
                    } else {
                        String::new()
                    };
                    state.set_status(
                        StatusLevel::Info,
                        format!("Placed {placed} of {total} part(s); {unplaced} that did not fit were left in place.{skipped_note}{stop_note}"),
                    );
                }
                return;
            }
        }
    }
    if disconnected {
        state.nesting_worker = None;
        state.nesting_dialog_open = false;
        state.set_status(StatusLevel::Error, "Nesting worker stopped unexpectedly.");
    }
}

fn export_for_svgnest(ctx: &Context, state: &mut AppState) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("SVG", &["svg"])
        .set_file_name("lasercraft-nesting.svg")
        .save_file()
    else {
        return;
    };
    let shapes = state
        .selection
        .iter()
        .filter_map(|id| state.document.shape(*id))
        .collect::<Vec<_>>();
    let Some(bounds) = shapes
        .iter()
        .filter_map(|shape| shape.bounds())
        .reduce(|a, b| a.union(&b))
    else {
        state.set_status(
            StatusLevel::Warning,
            "Select closed vector shapes and a container before preparing an SVGNest file.",
        );
        return;
    };
    let width = bounds.width();
    let height = bounds.height();
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let mut body = String::new();
    for shape in shapes {
        if matches!(shape.kind, ShapeKind::Image(_)) {
            continue;
        }
        let Ok(lines) = flatten_path(&shape.world_path(), FLAT_TOLERANCE_MM) else {
            continue;
        };
        let closed: Vec<_> = lines
            .into_iter()
            .filter(|line| line.closed && line.points.len() >= 4)
            .collect();
        if closed.is_empty() {
            continue;
        }
        body.push_str("<path fill=\"#000000\" fill-rule=\"evenodd\" stroke=\"none\" d=\"");
        for line in closed {
            if let Some(first) = line.points.first() {
                body.push_str(&format!(
                    "M {:.6} {:.6} ",
                    first.x - bounds.min.x,
                    height - (first.y - bounds.min.y)
                ));
            }
            for point in line.points.iter().skip(1) {
                body.push_str(&format!(
                    "L {:.6} {:.6} ",
                    point.x - bounds.min.x,
                    height - (point.y - bounds.min.y)
                ));
            }
            body.push_str("Z ");
        }
        body.push_str("\"/>\n");
    }
    if body.is_empty() {
        state.set_status(StatusLevel::Warning, "SVGNest export needs at least one closed vector shape. Raster images and open paths are skipped.");
        return;
    }
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.6}mm\" height=\"{height:.6}mm\" viewBox=\"0 0 {width:.6} {height:.6}\">\n{body}</svg>\n"
    );
    match std::fs::write(&path, svg) {
        Ok(()) => {
            ctx.open_url(egui::OpenUrl::new_tab("https://svgnest.com"));
            state.set_status(StatusLevel::Info, format!("SVGNest input saved to {}. Import it into SVGNest, run the nest, download its SVG, then import that file back into LaserCraft.", path.display()));
        }
        Err(error) => state.set_status(
            StatusLevel::Error,
            format!("Could not save SVGNest input: {error}"),
        ),
    }
}

fn start_nesting(state: &mut AppState) {
    if state.nesting_worker.is_some() {
        return;
    }
    state.nesting_notice = None;
    let units = modifiers::size_selection_units(state);
    let target_candidates: Vec<_> = state
        .selection
        .iter()
        .filter_map(|id| state.document.shape(*id))
        .filter(|shape| {
            matches!(shape.kind, ShapeKind::Rect(_))
                && !state.document.is_grouped_shape(shape.id)
                && is_axis_aligned(shape.transform)
        })
        .collect();
    if target_candidates.len() != 1 {
        set_nesting_warning(
            state,
            "Nesting needs exactly one selected, axis-aligned rectangle as the container.",
        );
        return;
    }
    let target = target_candidates[0];
    let Some(container) = target.bounds() else {
        set_nesting_warning(
            state,
            "The selected container rectangle has invalid dimensions.",
        );
        return;
    };
    let inner = state.nesting_edge_buffer_mm.max(0.0);
    let usable = pf_core::Rect::new(
        Point::new(container.min.x + inner, container.min.y + inner),
        Point::new(container.max.x - inner, container.max.y - inner),
    );
    if usable.width() <= 0.0 || usable.height() <= 0.0 {
        set_nesting_warning(
            state,
            "The edge buffer leaves no usable area inside the container.",
        );
        return;
    }
    let target_id = target.id;
    let mut parts = Vec::new();
    for (_, _, shapes, bounds) in units {
        if shapes.iter().any(|shape| shape.id == target_id) {
            continue;
        }
        parts.push(NestPart {
            shapes,
            bounds,
            geometry: None,
            buffered: None,
        });
    }
    if state.nesting_lock_inner {
        parts = cluster_contained_parts(parts);
    }
    if parts.is_empty() {
        set_nesting_warning(
            state,
            "Select at least one part in addition to the container rectangle.",
        );
        return;
    }
    let original_parts = parts.len();
    if state.nesting_true_mode {
        let clearance = state.nesting_padding_mm.max(0.0) * 0.5;
        parts.retain_mut(|part| {
            let Some(geometry) = geometry_for_part(&part.shapes, Transform::IDENTITY) else {
                return false;
            };
            part.buffered = Some(with_clearance(&geometry, clearance));
            part.geometry = Some(geometry);
            true
        });
        if parts.is_empty() {
            set_nesting_warning(
                state,
                "True Nest needs at least one closed, non-degenerate part. Open or degenerate shapes cannot be contour-nested; use Quick Nest to place them by their bounds.",
            );
            return;
        }
    }
    let skipped = original_parts.saturating_sub(parts.len());
    let options = NestOptions {
        true_mode: state.nesting_true_mode,
        spacing: state.nesting_padding_mm.max(0.0),
        lock_rotation: state.nesting_lock_rotation,
        rotation_step: state.nesting_rotation_step_degrees,
        optimization_seconds: state.nesting_optimization_seconds,
    };
    let total = parts.len();
    let progress_total = (if options.true_mode { 24 } else { 1 }) * total;
    let (sender, receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let spawned = thread::Builder::new()
        .name("true-nest-optimizer".into())
        .spawn(move || {
            let result = optimize_layouts(parts, usable, options, &worker_cancel, &sender);
            let _ = sender.send(NestingWorkerEvent::Finished {
                transforms: result.transforms,
                placed: result.placed,
                total,
                skipped,
                cancelled: worker_cancel.load(Ordering::Relaxed),
            });
        });
    match spawned {
        Ok(_) => {
            state.nesting_worker = Some(NestingWorker {
                receiver,
                cancel,
                completed: 0,
                total: progress_total,
            });
            state.set_status(StatusLevel::Info, "Searching for a compact layout…");
        }
        Err(error) => set_nesting_error(state, format!("Could not start nesting search: {error}")),
    }
}

fn set_nesting_warning(state: &mut AppState, message: &str) {
    state.nesting_notice = Some(message.to_owned());
    state.set_status(StatusLevel::Warning, message);
}

fn set_nesting_error(state: &mut AppState, message: String) {
    state.nesting_notice = Some(message.clone());
    state.set_status(StatusLevel::Error, message);
}

fn optimize_layouts(
    parts: Vec<NestPart>,
    usable: pf_core::Rect,
    options: NestOptions,
    cancel: &AtomicBool,
    progress: &mpsc::Sender<NestingWorkerEvent>,
) -> LayoutResult {
    let trials = if options.true_mode { 24 } else { 1 };
    let deadline = Instant::now()
        + Duration::from_secs_f64(if options.true_mode {
            options.optimization_seconds.clamp(0.1, 30.0)
        } else {
            30.0
        });
    let mut best: Option<LayoutResult> = None;
    for trial in 0..trials {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            break;
        }
        let mut order = parts.clone();
        order.sort_by(|a, b| compare_parts(a, b, trial % 5));
        let order_len = order.len();
        if order_len > 0 {
            order.rotate_left((trial / 5) % order_len);
            if (trial / 5) % 2 == 1 {
                order.reverse();
            }
        }
        let layout = pack_order(
            &order, usable, options, deadline, cancel, progress, trial, trials,
        );
        if best
            .as_ref()
            .is_none_or(|current| layout_is_better(&layout, current))
        {
            best = Some(layout);
        }
        if cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    best.unwrap_or(LayoutResult {
        transforms: Vec::new(),
        placed: 0,
        top: usable.min.y,
        right: usable.min.x,
    })
}

fn compare_parts(a: &NestPart, b: &NestPart, ordering: usize) -> std::cmp::Ordering {
    let area = |part: &NestPart| part.bounds.width() * part.bounds.height();
    let width = |part: &NestPart| part.bounds.width();
    let height = |part: &NestPart| part.bounds.height();
    match ordering {
        1 => b
            .bounds
            .width()
            .max(b.bounds.height())
            .total_cmp(&a.bounds.width().max(a.bounds.height())),
        2 => height(b).total_cmp(&height(a)),
        3 => width(b).total_cmp(&width(a)),
        4 => (b.bounds.width() + b.bounds.height())
            .total_cmp(&(a.bounds.width() + a.bounds.height())),
        _ => area(b).total_cmp(&area(a)),
    }
}

fn layout_is_better(candidate: &LayoutResult, current: &LayoutResult) -> bool {
    candidate.placed > current.placed
        || (candidate.placed == current.placed
            && (candidate.top < current.top - 1e-7
                || ((candidate.top - current.top).abs() <= 1e-7
                    && candidate.right < current.right - 1e-7)))
}

fn pack_order(
    parts: &[NestPart],
    usable: pf_core::Rect,
    options: NestOptions,
    deadline: Instant,
    cancel: &AtomicBool,
    progress: &mpsc::Sender<NestingWorkerEvent>,
    trial: usize,
    trial_count: usize,
) -> LayoutResult {
    let mut placed: Vec<PlacedPart> = Vec::new();
    let mut transforms = Vec::new();
    let mut top = usable.min.y;
    let mut right = usable.min.x;
    for (part_index, part) in parts.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) || (options.true_mode && Instant::now() >= deadline) {
            break;
        }
        let mut candidates = Vec::new();
        for angle in allowed_angles(options, trial) {
            if cancel.load(Ordering::Relaxed) || (options.true_mode && Instant::now() >= deadline) {
                break;
            }
            let rotation = Transform::rotate_about(part.bounds.center(), angle.to_radians());
            let rotated_bounds = transformed_bounds(&part.shapes, rotation).unwrap_or(part.bounds);
            let mut xs = vec![usable.min.x - rotated_bounds.min.x];
            let mut ys = vec![usable.min.y - rotated_bounds.min.y];
            for prior in &placed {
                xs.push(prior.bounds.max.x + options.spacing - rotated_bounds.min.x);
                ys.push(prior.bounds.max.y + options.spacing - rotated_bounds.min.y);
                if options.true_mode {
                    xs.push(prior.bounds.min.x - options.spacing - rotated_bounds.max.x);
                    ys.push(prior.bounds.min.y - options.spacing - rotated_bounds.max.y);
                }
            }
            // Prepare each part's contours and clearance once before search;
            // each candidate orientation only needs an affine coordinate map.
            let rotated_geometry = part
                .geometry
                .as_ref()
                .map(|geometry| transform_geometry(geometry, rotation));
            let rotated_buffered = part
                .buffered
                .as_ref()
                .map(|geometry| transform_geometry(geometry, rotation));
            let mut offsets = if options.true_mode {
                // Build a bounded grid from recent placed-part edges. Pairing
                // X edges only with the container's left edge (and Y edges
                // only with its bottom edge) produced an L-shaped layout and
                // left the middle of the container unused.
                const MAX_GRID_PARTS: usize = 12;
                const MAX_GRID_OFFSETS: usize = 128;
                let left = usable.min.x - rotated_bounds.min.x;
                let bottom = usable.min.y - rotated_bounds.min.y;
                let mut x_positions = vec![left];
                let mut y_positions = vec![bottom];
                for prior in placed.iter().rev().take(MAX_GRID_PARTS) {
                    x_positions.extend([
                        prior.bounds.max.x + options.spacing - rotated_bounds.min.x,
                        prior.bounds.min.x - options.spacing - rotated_bounds.max.x,
                    ]);
                    y_positions.extend([
                        prior.bounds.max.y + options.spacing - rotated_bounds.min.y,
                        prior.bounds.min.y - options.spacing - rotated_bounds.max.y,
                    ]);
                }
                x_positions.sort_by(f64::total_cmp);
                x_positions.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
                y_positions.sort_by(f64::total_cmp);
                y_positions.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
                let mut offsets = x_positions
                    .iter()
                    .flat_map(|dx| y_positions.iter().map(move |dy| (*dx, *dy)))
                    .collect::<Vec<_>>();
                offsets.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
                offsets.truncate(MAX_GRID_OFFSETS);
                offsets
            } else {
                xs.sort_by(f64::total_cmp);
                xs.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
                ys.sort_by(f64::total_cmp);
                ys.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
                xs.iter()
                    .flat_map(|dx| ys.iter().map(move |dy| (*dx, *dy)))
                    .collect()
            };
            if let Some(geometry) = rotated_geometry.as_ref() {
                offsets.extend(contour_contact_offsets(geometry, &placed, options.spacing));
            }
            offsets.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
            offsets.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6);
            for (dx, dy) in offsets {
                if cancel.load(Ordering::Relaxed)
                    || (options.true_mode && Instant::now() >= deadline)
                {
                    break;
                }
                let bounds = translate_rect(rotated_bounds, dx, dy);
                if !rect_inside(usable, bounds) {
                    continue;
                }
                let geometry = if options.true_mode {
                    rotated_geometry
                        .as_ref()
                        .and_then(|geometry| translate_geometry(geometry, dx, dy))
                } else {
                    None
                };
                let buffered = if options.true_mode {
                    rotated_buffered
                        .as_ref()
                        .and_then(|geometry| translate_geometry(geometry, dx, dy))
                } else {
                    None
                };
                let fits = if options.true_mode {
                    buffered.as_ref().is_some_and(|geometry| {
                        contours_fit(bounds, geometry, &placed, options.spacing)
                    })
                } else {
                    !placed.iter().any(|prior| {
                        rects_overlap_with_spacing(bounds, prior.bounds, options.spacing)
                    })
                };
                if !fits {
                    continue;
                }
                let candidate_top = top.max(bounds.max.y);
                let candidate_right = right.max(bounds.max.x);
                candidates.push((
                    candidate_top,
                    candidate_right,
                    bounds.min.y,
                    bounds.min.x,
                    angle,
                    dx,
                    dy,
                    bounds,
                    geometry,
                ));
            }
        }
        if let Some((candidate_top, candidate_right, _, _, angle, dx, dy, bounds, geometry)) =
            candidates.into_iter().min_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.total_cmp(&b.2))
                    .then(a.3.total_cmp(&b.3))
            })
        {
            top = candidate_top;
            right = candidate_right;
            let transform = Transform::rotate_about(part.bounds.center(), angle.to_radians())
                .then(Transform::translate(dx, dy));
            transforms.extend(
                part.shapes
                    .iter()
                    .map(|shape| (shape.id, shape.transform.then(transform))),
            );
            let geometry = geometry.unwrap_or_else(|| rect_geometry(bounds));
            placed.push(PlacedPart {
                bounds,
                buffered: with_clearance(&geometry, options.spacing * 0.5),
                geometry,
            });
        }
        let _ = progress.send(NestingWorkerEvent::Progress(
            trial * parts.len() + part_index + 1,
            trial_count * parts.len(),
        ));
    }
    LayoutResult {
        transforms,
        placed: placed.len(),
        top,
        right,
    }
}

fn allowed_angles(options: NestOptions, trial: usize) -> Vec<f64> {
    if options.lock_rotation {
        return vec![0.0];
    }
    if !options.true_mode {
        return vec![0.0, 90.0];
    }
    let step = options.rotation_step.clamp(1.0, 90.0);
    let count = (360.0 / step).ceil() as usize;
    // Distribute the full set of requested angles across layout trials.
    // Trying every rotation for every part in every trial made larger jobs
    // spend the time limit evaluating only a few parts. Each trial explores
    // up to six evenly spaced angles; later trials shift the sample so the
    // full rotation range is still covered over time.
    let per_trial = count.min(6);
    let stride = count.div_ceil(per_trial);
    (0..per_trial)
        .map(|i| ((trial + i * stride) % count) as f64 * step)
        .filter(|angle| *angle < 360.0)
        .collect()
}

fn is_axis_aligned(transform: Transform) -> bool {
    transform.b.abs() < 1e-8
        && transform.c.abs() < 1e-8
        && transform.a.abs() > 1e-8
        && transform.d.abs() > 1e-8
}

fn transformed_bounds(shapes: &[Shape], transform: Transform) -> Option<pf_core::Rect> {
    shapes
        .iter()
        .filter_map(|shape| shape.world_path().transform(&transform).bounds())
        .reduce(|a, b| a.union(&b))
}

fn translate_rect(bounds: pf_core::Rect, dx: f64, dy: f64) -> pf_core::Rect {
    pf_core::Rect::new(
        Point::new(bounds.min.x + dx, bounds.min.y + dy),
        Point::new(bounds.max.x + dx, bounds.max.y + dy),
    )
}

fn rect_inside(container: pf_core::Rect, part: pf_core::Rect) -> bool {
    part.min.x >= container.min.x - 1e-7
        && part.min.y >= container.min.y - 1e-7
        && part.max.x <= container.max.x + 1e-7
        && part.max.y <= container.max.y + 1e-7
}

fn cluster_contained_parts(parts: Vec<NestPart>) -> Vec<NestPart> {
    let mut clusters: Vec<NestPart> = Vec::new();
    for part in parts {
        let mut merged = part;
        let mut index = 0;
        while index < clusters.len() {
            let other = clusters[index].bounds;
            if rect_inside(other, merged.bounds) || rect_inside(merged.bounds, other) {
                let previous = clusters.remove(index);
                merged.shapes.extend(previous.shapes);
                merged.bounds = merged.bounds.union(&previous.bounds);
                index = 0;
            } else {
                index += 1;
            }
        }
        clusters.push(merged);
    }
    clusters
}

fn rects_overlap_with_spacing(a: pf_core::Rect, b: pf_core::Rect, spacing: f64) -> bool {
    a.min.x < b.max.x + spacing - 1e-7
        && a.max.x > b.min.x - spacing + 1e-7
        && a.min.y < b.max.y + spacing - 1e-7
        && a.max.y > b.min.y - spacing + 1e-7
}

fn geometry_for_part(shapes: &[Shape], transform: Transform) -> Option<MultiPolygon<f64>> {
    let transformed = shapes
        .iter()
        .cloned()
        .map(|mut shape| {
            shape.transform = shape.transform.then(transform);
            shape
        })
        .collect::<Vec<_>>();
    modifiers::geometry_from_shapes(&transformed).ok()
}

fn transform_geometry(geometry: &MultiPolygon<f64>, transform: Transform) -> MultiPolygon<f64> {
    let map_ring = |ring: &LineString<f64>| {
        LineString::new(
            ring.0
                .iter()
                .map(|point| Coord {
                    x: transform.a * point.x + transform.c * point.y + transform.e,
                    y: transform.b * point.x + transform.d * point.y + transform.f,
                })
                .collect(),
        )
    };
    MultiPolygon(
        geometry
            .0
            .iter()
            .map(|polygon| {
                Polygon::new(
                    map_ring(polygon.exterior()),
                    polygon.interiors().iter().map(map_ring).collect(),
                )
            })
            .collect(),
    )
}

/// Adds placements where vertices on the two true contours can approach one
/// another. This finds tight fits that bounding-box corner candidates miss.
fn contour_contact_offsets(
    candidate: &MultiPolygon<f64>,
    placed: &[PlacedPart],
    spacing: f64,
) -> Vec<(f64, f64)> {
    // Contact sampling is deliberately bounded: True Nest explores many
    // rotations and layouts, so a large cross-product here can consume the
    // entire time budget on only a handful of parts.
    const MAX_POINTS_PER_PART: usize = 32;
    const MAX_PRIOR_PARTS: usize = 8;
    const MAX_OFFSETS: usize = 96;
    let candidate_points = sampled_boundary_points(candidate, MAX_POINTS_PER_PART);
    if candidate_points.is_empty() {
        return Vec::new();
    }
    let clearance = spacing.max(0.0);
    let directions = [
        (0.0, 0.0),
        (clearance, 0.0),
        (-clearance, 0.0),
        (0.0, clearance),
        (0.0, -clearance),
    ];
    let mut offsets = Vec::new();
    let prior_count = placed.len().min(MAX_PRIOR_PARTS);
    let pairs_per_prior = (MAX_OFFSETS / (prior_count.max(1) * directions.len())).max(1);
    for (prior_index, prior) in placed.iter().rev().take(MAX_PRIOR_PARTS).enumerate() {
        let prior_points = sampled_boundary_points(&prior.geometry, MAX_POINTS_PER_PART);
        if prior_points.is_empty() {
            continue;
        }
        for pair in 0..pairs_per_prior {
            let candidate_point =
                candidate_points[(pair * 7 + prior_index * 3) % candidate_points.len()];
            let prior_point = prior_points[(pair * 11 + prior_index * 5) % prior_points.len()];
            for (gap_x, gap_y) in directions {
                offsets.push((
                    prior_point.x - candidate_point.x + gap_x,
                    prior_point.y - candidate_point.y + gap_y,
                ));
            }
        }
    }
    offsets
}

fn sampled_boundary_points(geometry: &MultiPolygon<f64>, limit: usize) -> Vec<Coord<f64>> {
    let mut points = Vec::new();
    for polygon in &geometry.0 {
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
            if ring.0.is_empty() {
                continue;
            }
            let step = ring.0.len().div_ceil(limit).max(1);
            points.extend(ring.0.iter().step_by(step).copied());
            if points.len() >= limit {
                return points.into_iter().take(limit).collect();
            }
        }
    }
    points
}

fn translate_geometry(geometry: &MultiPolygon<f64>, dx: f64, dy: f64) -> Option<MultiPolygon<f64>> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    Some(MultiPolygon(
        geometry
            .0
            .iter()
            .map(|polygon| {
                let move_ring = |ring: &LineString<f64>| {
                    LineString::new(
                        ring.0
                            .iter()
                            .map(|point| Coord {
                                x: point.x + dx,
                                y: point.y + dy,
                            })
                            .collect(),
                    )
                };
                Polygon::new(
                    move_ring(polygon.exterior()),
                    polygon.interiors().iter().map(move_ring).collect(),
                )
            })
            .collect(),
    ))
}

fn contours_fit(
    candidate_bounds: pf_core::Rect,
    candidate_buffered: &MultiPolygon<f64>,
    placed: &[PlacedPart],
    spacing: f64,
) -> bool {
    !placed.iter().any(|prior| {
        rects_overlap_with_spacing(candidate_bounds, prior.bounds, spacing)
            && candidate_buffered.intersects(&prior.buffered)
    })
}

fn with_clearance(geometry: &MultiPolygon<f64>, clearance: f64) -> MultiPolygon<f64> {
    if clearance > 1e-8 {
        geometry.buffer(clearance)
    } else {
        geometry.clone()
    }
}

fn rect_geometry(rect: pf_core::Rect) -> MultiPolygon<f64> {
    MultiPolygon(vec![Polygon::new(
        LineString::new(vec![
            Coord {
                x: rect.min.x,
                y: rect.min.y,
            },
            Coord {
                x: rect.max.x,
                y: rect.min.y,
            },
            Coord {
                x: rect.max.x,
                y: rect.max.y,
            },
            Coord {
                x: rect.min.x,
                y: rect.max.y,
            },
            Coord {
                x: rect.min.x,
                y: rect.min.y,
            },
        ]),
        vec![],
    )])
}
