//! Shape and temporary-line measurements shown by the Ruler tool.

use egui::{Color32, Stroke};
use pf_core::{Path, Point, Segment, ShapeId, flatten_path};

use crate::state::{AppState, CanvasTool};

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentMeasurement {
    pub length_mm: f64,
    pub start: Point,
    pub end: Point,
    pub arc: Option<(f64, Point)>,
    pub index: Option<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub shape_id: Option<ShapeId>,
    pub nodes: usize,
    pub lines: usize,
    pub curves: usize,
    pub perimeter_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub closed: bool,
    pub area_mm2: Option<f64>,
    pub segment: Option<SegmentMeasurement>,
}

pub fn measure_shape_at(state: &AppState, point: Point) -> Option<Measurement> {
    let tolerance = 6.0 / state.viewport.zoom().max(0.001);
    let mut best: Option<(ShapeId, f64, Option<(usize, usize, Segment)>)> = None;
    for shape in state.document.shapes() {
        let path = shape.world_path();
        let mut nearest: Option<(f64, usize, usize, Segment)> = None;
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for (segment_index, &segment) in subpath.segments().iter().enumerate() {
                let (distance, _) = closest_on_segment(segment, point);
                if nearest
                    .as_ref()
                    .is_none_or(|(best_distance, ..)| distance < *best_distance)
                {
                    nearest = Some((distance, subpath_index, segment_index, segment));
                }
            }
        }
        if let Some((distance, subpath, segment, geometry)) = nearest
            && distance <= tolerance
            && best
                .as_ref()
                .is_none_or(|(_, best_distance, _)| distance < *best_distance)
        {
            best = Some((shape.id, distance, Some((subpath, segment, geometry))));
        }
    }
    let (shape_id, _, selected_segment) = best?;
    let shape = state.document.shape(shape_id)?;
    let path = shape.world_path();
    let mut nodes = 0;
    let mut lines = 0;
    let mut curves = 0;
    let mut perimeter_mm = 0.0;
    let mut closed = !path.subpaths().is_empty();
    for subpath in path.subpaths() {
        let count = subpath.segments().len();
        nodes += if subpath.is_closed() {
            count
        } else {
            count + 1
        };
        closed &= subpath.is_closed();
        for segment in subpath.segments() {
            match segment {
                Segment::Line { .. } => lines += 1,
                _ => curves += 1,
            }
            perimeter_mm += segment_length(*segment);
        }
    }
    let bounds = shape.bounds()?;
    let area_mm2 = closed.then(|| approximate_area(&path)).flatten();
    let segment = selected_segment.map(|(subpath, index, geometry)| {
        let details = segment_details(geometry);
        SegmentMeasurement {
            length_mm: details.length_mm,
            start: details.start,
            end: details.end,
            arc: details.arc,
            index: Some((subpath, index)),
        }
    });
    Some(Measurement {
        shape_id: Some(shape_id),
        nodes,
        lines,
        curves,
        perimeter_mm,
        width_mm: bounds.width(),
        height_mm: bounds.height(),
        closed,
        area_mm2,
        segment,
    })
}

pub fn measure_drag(start: Point, end: Point) -> Measurement {
    let segment = Segment::Line {
        from: start,
        to: end,
    };
    let details = segment_details(segment);
    Measurement {
        shape_id: None,
        nodes: 2,
        lines: 1,
        curves: 0,
        perimeter_mm: details.length_mm,
        width_mm: (end.x - start.x).abs(),
        height_mm: (end.y - start.y).abs(),
        closed: false,
        area_mm2: None,
        segment: Some(details),
    }
}

fn segment_details(segment: Segment) -> SegmentMeasurement {
    let arc = match segment {
        Segment::Arc { center, radii, .. }
            if (radii.x - radii.y).abs() <= 1e-6 * radii.x.abs().max(radii.y.abs()).max(1.0) =>
        {
            Some((radii.x, center))
        }
        _ => None,
    };
    SegmentMeasurement {
        length_mm: segment_length(segment),
        start: segment.start(),
        end: segment.end(),
        arc,
        index: None,
    }
}

fn segment_length(segment: Segment) -> f64 {
    let mut previous = segment.start();
    (1..=48)
        .map(|step| {
            let next = segment.point_at(step as f64 / 48.0);
            let distance = previous.distance(next);
            previous = next;
            distance
        })
        .sum()
}

fn closest_on_segment(segment: Segment, point: Point) -> (f64, Point) {
    let mut best = (f64::INFINITY, segment.start());
    let mut previous = segment.start();
    for step in 1..=48 {
        let next = segment.point_at(step as f64 / 48.0);
        let candidate = closest_on_line(point, previous, next);
        let distance = candidate.distance(point);
        if distance < best.0 {
            best = (distance, candidate);
        }
        previous = next;
    }
    best
}

fn closest_on_line(point: Point, start: Point, end: Point) -> Point {
    let delta = end - start;
    let length_squared = delta.dot(delta);
    if length_squared <= f64::EPSILON {
        return start;
    }
    let t = ((point - start).dot(delta) / length_squared).clamp(0.0, 1.0);
    start + delta * t
}

fn approximate_area(path: &Path) -> Option<f64> {
    let polylines = flatten_path(path, 0.05).ok()?;
    let mut area = 0.0;
    for polyline in polylines.into_iter().filter(|line| line.closed) {
        for pair in polyline.points.windows(2) {
            area += pair[0].x * pair[1].y - pair[1].x * pair[0].y;
        }
        if let (Some(first), Some(last)) = (polyline.points.first(), polyline.points.last())
            && *first != *last
        {
            area += last.x * first.y - first.x * last.y;
        }
    }
    Some(area.abs() / 2.0)
}

pub fn handle_measure_input(
    ui: &egui::Ui,
    response: &egui::Response,
    state: &mut AppState,
) -> bool {
    if state.canvas_tool != CanvasTool::Measure {
        return false;
    }
    let viewport = state.viewport;
    let to_world = |position: egui::Pos2| {
        viewport.to_world(Point::new(f64::from(position.x), f64::from(position.y)))
    };
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(position) = ui.input(|input| input.pointer.press_origin())
    {
        let point = to_world(position);
        state.measure_drag = Some((point, point));
    }
    if state.measure_drag.is_some()
        && response.dragged_by(egui::PointerButton::Primary)
        && let Some(position) = response.interact_pointer_pos()
    {
        let (start, _) = state.measure_drag.unwrap_or((Point::ORIGIN, Point::ORIGIN));
        let mut end = to_world(position);
        if ui.input(|input| input.modifiers.shift) {
            let delta = end - start;
            let angle = (delta.y.atan2(delta.x) / std::f64::consts::FRAC_PI_4).round()
                * std::f64::consts::FRAC_PI_4;
            let length = delta.length();
            end = start + pf_core::Vec2::new(length * angle.cos(), length * angle.sin());
        }
        state.measure_drag = Some((start, end));
    }
    if response.drag_stopped_by(egui::PointerButton::Primary)
        && let Some((start, end)) = state.measure_drag.take()
    {
        state.measurement = Some(measure_drag(start, end));
        state.show_measurement = true;
    } else if response.clicked_by(egui::PointerButton::Primary)
        && let Some(position) = response.interact_pointer_pos()
    {
        let point = to_world(position);
        if let Some(measurement) = measure_shape_at(state, point) {
            state.measurement = Some(measurement);
            state.show_measurement = true;
        } else {
            state.set_status(
                crate::state::StatusLevel::Info,
                "Click or drag over a shape to measure it",
            );
        }
    }
    if !state.show_measurement && state.measure_drag.is_none() {
        if let Some(position) = response.hover_pos()
            && let Some(measurement) = measure_shape_at(state, to_world(position))
        {
            state.measurement = Some(measurement.clone());
            response.clone().on_hover_ui(|ui| {
                ui.label(format!(
                    "{} nodes · {} lines · {} curves",
                    measurement.nodes, measurement.lines, measurement.curves
                ));
                ui.label(format!(
                    "{:.2} × {:.2} mm",
                    measurement.width_mm, measurement.height_mm
                ));
                ui.label(format!("Perimeter: {:.2} mm", measurement.perimeter_mm));
                if let Some(segment) = &measurement.segment {
                    ui.label(format!("Segment: {:.2} mm", segment.length_mm));
                }
            });
        } else {
            state.measurement = None;
        }
    }
    true
}

pub fn show_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.show_measurement {
        return;
    }
    let Some(measurement) = state.measurement.clone() else {
        state.show_measurement = false;
        return;
    };
    let factor = if state.measurement_inches {
        1.0 / 25.4
    } else {
        1.0
    };
    let unit = if state.measurement_inches { "in" } else { "mm" };
    let mut close = false;
    egui::Window::new("Measurement")
        .collapsible(false)
        .resizable(false)
        .open(&mut state.show_measurement)
        .show(ctx, |ui| {
            ui.columns(2, |columns| {
                columns[0].label(format!("Nodes: {}", measurement.nodes));
                columns[1].label(format!(
                    "Segment Length: {:.2} {unit}",
                    measurement
                        .segment
                        .as_ref()
                        .map_or(0.0, |s| s.length_mm * factor)
                ));
                columns[0].label(format!("Lines: {}", measurement.lines));
                if let Some(segment) = &measurement.segment {
                    columns[1].label(format!(
                        "Start Point: {:.2}x, {:.2}y",
                        segment.start.x * factor,
                        segment.start.y * factor
                    ));
                } else {
                    columns[1].label("Start Point: —");
                }
                columns[0].label(format!("Curves: {}", measurement.curves));
                if let Some(segment) = &measurement.segment {
                    columns[1].label(format!(
                        "End Point: {:.2}x, {:.2}y",
                        segment.end.x * factor,
                        segment.end.y * factor
                    ));
                } else {
                    columns[1].label("End Point: —");
                }
                columns[0].label(format!(
                    "Perimeter Length: {:.2} {unit}",
                    measurement.perimeter_mm * factor
                ));
                if let Some(segment) = &measurement.segment {
                    columns[1].label(format!(
                        "Difference: {:.2}x, {:.2}y",
                        (segment.end.x - segment.start.x) * factor,
                        (segment.end.y - segment.start.y) * factor
                    ));
                    columns[1].label(format!(
                        "Angle: {:.2}°",
                        (segment.end.y - segment.start.y)
                            .atan2(segment.end.x - segment.start.x)
                            .to_degrees()
                    ));
                    if let Some((radius, center)) = segment.arc {
                        columns[1].label(format!("Arc Radius: {:.2} {unit}", radius * factor));
                        columns[1].label(format!(
                            "Arc Center: {:.2}x, {:.2}y",
                            center.x * factor,
                            center.y * factor
                        ));
                    } else {
                        columns[1].label("Arc Radius: —");
                        columns[1].label("Arc Center: —");
                    }
                }
                columns[0].label(format!(
                    "Width: {:.2} {unit}",
                    measurement.width_mm * factor
                ));
                columns[0].label(format!(
                    "Height: {:.2} {unit}",
                    measurement.height_mm * factor
                ));
                columns[0].label(format!(
                    "Closed/Open: {}",
                    if measurement.closed { "Closed" } else { "Open" }
                ));
                columns[0].label(format!(
                    "Area: {}",
                    measurement.area_mm2.map_or_else(
                        || "—".into(),
                        |area| format!("{:.2} {unit}²", area * factor * factor)
                    )
                ));
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(unit).clicked() {
                    state.measurement_inches = !state.measurement_inches;
                }
                if ui.button("OK").clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.show_measurement = false;
    }
}

pub fn draw_preview(painter: &egui::Painter, state: &AppState) {
    if let Some((start, end)) = state.measure_drag {
        painter.line_segment(
            [screen_point(state, start), screen_point(state, end)],
            Stroke::new(1.5, Color32::from_rgb(180, 70, 230)),
        );
    }
    if let Some(Measurement {
        shape_id: Some(shape_id),
        segment: Some(segment),
        ..
    }) = &state.measurement
        && let Some((subpath_index, segment_index)) = segment.index
        && let Some(shape) = state.document.shape(*shape_id)
        && let Some(geometry) = shape
            .world_path()
            .subpaths()
            .get(subpath_index)
            .and_then(|subpath| subpath.segments().get(segment_index))
    {
        let points = (0..=48)
            .map(|step| screen_point(state, geometry.point_at(step as f64 / 48.0)))
            .collect::<Vec<_>>();
        painter.add(egui::Shape::line(
            points,
            Stroke::new(2.5, Color32::from_rgb(180, 70, 230)),
        ));
    }
}

fn screen_point(state: &AppState, point: Point) -> egui::Pos2 {
    let screen = state.viewport.to_screen(point);
    egui::pos2(screen.x as f32, screen.y as f32)
}
