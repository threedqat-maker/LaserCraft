use std::collections::{HashMap, HashSet};

use egui::{Color32, CursorIcon, Painter, PointerButton, Pos2, Sense, Stroke};
use geo::algorithm::bool_ops::{BooleanOps, FillRule as GeoFillRule, OpType};
use geo::{Coord, LineString, MultiPolygon, Polygon, TriangulateEarcut};
use pf_core::{
    EllipseShape, Handle, LayerId, LayerMode, MarqueeMode, Path, Point, PolygonShape, Rect,
    RectShape, Segment, Shape, ShapeId, ShapeKind, SubPath, Transform, Vec2, Viewport, grid_step,
    handle_position, hit_handle, move_delta, pick_shape, rotate_delta, scale_delta,
    selection_bounds, shapes_in_rect,
};

use pf_gcode::GcodeError;

use crate::actions;
use crate::state::{
    AppState, CanvasTool, Interaction, LineMeasurement, LineNode, NodeHandleRef, NodeHandleSide,
    NodeRef, SegmentRef, StatusLevel, TrimPreview,
};
use crate::top_toolbar;

const FIT_MARGIN_PX: f64 = 24.0;
const MIN_GRID_PX: f64 = 10.0;
/// Every 10th grid line is drawn stronger.
const MAJOR_EVERY: i64 = 10;
/// Zoom factor per scrolled pixel; e^(0.002 · 50 px) ≈ 1.1 per wheel notch.
const SCROLL_ZOOM_RATE: f64 = 0.002;
const ORIGIN_MARK_PX: f32 = 12.0;

/// How close (px) the pointer must be to an outline to pick it.
const PICK_TOLERANCE_PX: f64 = 5.0;
const HANDLE_SIZE_PX: f32 = 7.0;
const HANDLE_HIT_PX: f64 = 6.0;
const LINE_CLOSE_SNAP_PX: f64 = 10.0;
/// Distance (px) of the rotate knob above the selection.
const ROTATE_OFFSET_PX: f64 = 22.0;
const NUDGE_MM: f64 = 1.0;
const NUDGE_FAST_MM: f64 = 10.0;
/// Rotation step while Shift is held.
const ROTATE_SNAP_DEG: f64 = 15.0;

const OUTSIDE_COLOR: Color32 = Color32::from_gray(70);
const BED_COLOR: Color32 = Color32::WHITE;
const BED_BORDER: Color32 = Color32::from_gray(40);
const GRID_MINOR: Color32 = Color32::from_gray(235);
const GRID_MAJOR: Color32 = Color32::from_gray(200);
const SELECTION_COLOR: Color32 = Color32::from_rgb(0, 120, 215);
const CROSSING_COLOR: Color32 = Color32::from_rgb(0, 150, 60);
const TRAVEL_COLOR: Color32 = Color32::from_gray(140);
const LASER_HEAD_COLOR: Color32 = Color32::from_rgb(230, 0, 120);
const LASER_HEAD_PX: f32 = 10.0;
const OUT_OF_BOUNDS_COLOR: Color32 = Color32::from_rgb(220, 30, 30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapKind {
    Node,
    Midpoint,
    Center,
    Intersection,
    Line,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SnapTarget {
    point: Point,
    kind: SnapKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct JoinEndpoint {
    shape_id: ShapeId,
    subpath: usize,
    at_start: bool,
}

pub fn show_canvas(ui: &mut egui::Ui, state: &mut AppState) {
    let response = ui.allocate_response(ui.available_size(), Sense::click_and_drag());
    let screen = to_rect(response.rect);

    if state.needs_fit {
        state.viewport = Viewport::fit(state.profile.work_area(), screen, FIT_MARGIN_PX);
        state.needs_fit = false;
    }
    state
        .display
        .sync(&state.document, state.history.revision());
    sync_raster_textures(ui.ctx(), state);
    let space_held = ui.input(|i| i.key_down(egui::Key::Space));
    handle_view_input(ui, &response, state, space_held);
    if !space_held {
        handle_tool_input(ui, &response, state);
    }
    if state.canvas_tool != CanvasTool::Line {
        let secondary_click = response.secondary_clicked()
            || ui.input(|input| input.pointer.button_clicked(PointerButton::Secondary));
        if secondary_click
            && let Some(pos) = ui
                .input(|input| input.pointer.interact_pos())
                .filter(|pos| response.rect.contains(*pos))
        {
            let point = state.viewport.to_world(to_point(pos));
            let target = pick_shape(
                &state.document,
                point,
                PICK_TOLERANCE_PX / state.viewport.zoom(),
            );
            state.canvas_context_menu_point = Some(point);
            state.canvas_context_menu_target = target;
            if let Some(id) = target {
                let members = selection_members(state, id);
                if !members
                    .iter()
                    .all(|member| state.selection.contains(member))
                {
                    state.selection = members;
                    state.selected_node = None;
                    state.selected_nodes.clear();
                    state.selected_segment = None;
                    state.selected_segment_point = None;
                }
                if state.text_editor.is_some() {
                    top_toolbar::finish_text_edit(state);
                }
            }
        }
        let menu = response.context_menu(|ui| {
            ui.set_min_width(220.0);
            if let Some(point) = state.canvas_context_menu_point {
                if state.canvas_context_menu_target.is_some() {
                    show_object_context_menu(ui, state);
                } else {
                    show_canvas_context_menu(ui, state, point);
                }
            }
        });
        if menu.is_none() {
            state.canvas_context_menu_point = None;
            state.canvas_context_menu_target = None;
        }
    }
    handle_keys(ui, state);
    top_toolbar::refresh_text_preview(state);

    state.cursor_mm = response
        .hover_pos()
        .map(|pos| state.viewport.to_world(to_point(pos)));
    if state.show_preview {
        actions::refresh_preview(state);
    }

    let shift = ui.input(|i| i.modifiers.shift);
    let alt = ui.input(|i| i.modifiers.alt);
    let command = ui.input(|i| i.modifiers.command);
    let pointer = ui
        .input(|i| i.pointer.latest_pos())
        .map(|pos| state.viewport.to_world(to_point(pos)))
        .map(|point| {
            if state.canvas_tool == CanvasTool::TwoPointTransform && state.two_point_pivot.is_some()
            {
                find_line_snap_target(state, point, alt, command)
                    .map_or(point, |target| target.point)
            } else if let Interaction::Move { start } = state.interaction {
                snap_selection_drag(state, start, point, alt, command)
            } else if matches!(state.interaction, Interaction::DrawShape { .. }) {
                find_line_snap_target(state, point, alt, command)
                    .map_or(point, |target| target.point)
            } else {
                point
            }
        });
    let line_measurement = active_line_measurement(state, pointer, shift, alt, command);
    if state.line_measurement != line_measurement {
        state.line_measurement = line_measurement;
        ui.ctx().request_repaint();
    }
    let preview = pointer.and_then(|p| drag_delta(&state.interaction, p, shift));
    if let Some(icon) = cursor_for(state, response.hover_pos().map(to_point), alt, command) {
        ui.ctx().set_cursor_icon(icon);
    }

    let painter = ui.painter_at(response.rect);
    painter.rect_filled(response.rect, 0.0, OUTSIDE_COLOR);
    draw_bed(&painter, state, screen);
    draw_persistent_guides(&painter, state, pointer);
    draw_shapes(&painter, state, screen, preview);
    draw_offset_preview(&painter, state);
    draw_boolean_preview(&painter, state);
    draw_array_preview(&painter, state);
    draw_copy_path_preview(&painter, state);
    draw_resize_slots_preview(&painter, state);
    draw_warp_deform_preview(&painter, state);
    draw_two_point_pivot(&painter, state);
    draw_rubber_band_preview(&painter, state);
    draw_optimize_preview(&painter, state);
    crate::measure::draw_preview(&painter, state);
    draw_text_preview(&painter, state);
    draw_shape_preview(&painter, state, pointer, shift, alt, command);
    draw_node_preview(&painter, state, pointer);
    draw_trim_preview(&painter, state);
    draw_node_handles(&painter, state, pointer);
    if state.show_preview {
        draw_toolpaths(&painter, state);
    }
    if state.text_editor.is_none() {
        draw_selection_frame(&painter, state, preview);
    }
    if alt
        && matches!(state.interaction, Interaction::Move { .. })
        && let Some(pointer) = pointer
    {
        draw_alignment_guides(&painter, state, pointer);
    }
    draw_laser_head(&painter, state);
    if let (Interaction::Marquee { start }, Some(end)) = (state.interaction, pointer) {
        draw_marquee(&painter, &state.viewport, start, end);
    }
    if let (Interaction::NodeMarquee { start, .. }, Some(end)) = (state.interaction, pointer) {
        draw_marquee(&painter, &state.viewport, start, end);
    }
    if state.show_frame_time {
        draw_frame_time(ui, &painter, response.rect);
    }
    show_canvas_text_editor(ui, state, response.rect);
}

fn show_object_context_menu(ui: &mut egui::Ui, state: &mut AppState) {
    let selected = !state.selection.is_empty();
    let selected_text = state
        .selection
        .iter()
        .any(|id| state.text_objects.contains_key(id));
    let selected_image = state.selection.iter().any(|id| {
        state
            .document
            .shape(*id)
            .is_some_and(|shape| matches!(shape.kind, ShapeKind::Image(_)))
    });
    let selected_vector = state.selection.iter().any(|id| {
        state
            .document
            .shape(*id)
            .is_some_and(|shape| !matches!(shape.kind, ShapeKind::Image(_)))
    });
    let has_open_path = state.selection.iter().any(|id| {
        state.document.shape(*id).is_some_and(|shape| {
            !matches!(shape.kind, ShapeKind::Image(_))
                && shape
                    .kind
                    .to_path()
                    .subpaths()
                    .iter()
                    .any(|path| !path.is_closed())
        })
    });
    let has_unconverted_shape = state.selection.iter().any(|id| {
        state.document.shape(*id).is_some_and(|shape| {
            !matches!(shape.kind, ShapeKind::Image(_) | ShapeKind::Path(_))
                || state.text_objects.contains_key(id)
                || state.primary_shapes.contains_key(id)
        })
    });
    let grouped = state
        .selection
        .iter()
        .any(|id| state.document.is_grouped_shape(*id));
    let mut grouping_units = HashSet::new();
    for id in &state.selection {
        if let Some(group_id) = state.document.root_group_for_shape(*id) {
            grouping_units.insert((true, group_id.0));
        } else {
            grouping_units.insert((false, id.0));
        }
    }
    let groupable = grouping_units.len() > 1;
    let roundable = state.selection.iter().any(|id| {
        state.document.shape(*id).is_some_and(|shape| {
            shape
                .world_path()
                .subpaths()
                .iter()
                .any(|subpath| !roundable_anchors(subpath).is_empty())
        })
    });

    if selected {
        ui.label(format!("{} selected", state.selection.len()));
    } else {
        ui.label("No object selected");
    }
    ui.separator();

    if ui.add_enabled(selected, egui::Button::new("Cut")).clicked() {
        actions::cut_selection(state);
        ui.close();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Copy"))
        .clicked()
    {
        actions::copy_selection(state);
        ui.close();
    }
    if ui
        .add_enabled(state.shape_clipboard.is_some(), egui::Button::new("Paste"))
        .clicked()
    {
        actions::paste_selection(state);
        ui.close();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Duplicate"))
        .clicked()
    {
        actions::duplicate_selection(state);
        ui.close();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Delete"))
        .clicked()
    {
        actions::delete_selection(state);
        ui.close();
    }

    ui.separator();
    if ui.button("Select all").clicked() {
        actions::select_all(state);
        ui.close();
    }
    if ui
        .add_enabled(groupable, egui::Button::new("Group"))
        .clicked()
    {
        actions::group_selection(state);
        ui.close();
    }
    if ui
        .add_enabled(grouped, egui::Button::new("Ungroup"))
        .clicked()
    {
        actions::ungroup_selection(state);
        ui.close();
    }
    let can_lock = state
        .selection
        .iter()
        .any(|id| state.document.shape(*id).is_some_and(|shape| !shape.locked));
    let can_unlock = state
        .selection
        .iter()
        .any(|id| state.document.shape(*id).is_some_and(|shape| shape.locked));
    if ui
        .add_enabled(can_lock, egui::Button::new("Lock Selected Shapes"))
        .clicked()
    {
        actions::set_selection_locked(state, true);
        ui.close();
    }
    if ui
        .add_enabled(can_unlock, egui::Button::new("Unlock Selected Shapes"))
        .clicked()
    {
        actions::set_selection_locked(state, false);
        ui.close();
    }

    if selected_text || selected_vector || selected_image {
        ui.separator();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Create Rubber-Band Outline…"))
        .clicked()
    {
        state.rubber_band_dialog_open = true;
        ui.close();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Warp Selection…"))
        .clicked()
    {
        actions::begin_warp_deform(state, crate::state::WarpMode::Perspective);
        ui.close();
    }
    if ui
        .add_enabled(selected, egui::Button::new("Deform Selection…"))
        .clicked()
    {
        actions::begin_warp_deform(state, crate::state::WarpMode::Mesh);
        ui.close();
    }
    if selected_vector {
        ui.menu_button("Path", |ui| {
            let editable = selected_vector && !grouped;
            if ui.add_enabled(editable, egui::Button::new("Resize Slots & Tabs…")).clicked() {
                state.resize_slots_dialog_open = true;
                ui.close();
            }
            if ui.add_enabled(crate::modifiers::can_copy_along_path(state), egui::Button::new("Copy Along Path…" )).clicked() {
                state.copy_path_dialog_open = true;
                ui.close();
            }
            if ui.add_enabled(crate::modifiers::can_cut_shapes(state), egui::Button::new("Cut Shapes (cutter selected last)"))
                .on_hover_text("Split selected closed vectors with the last selected ungrouped closed vector. The cutter is removed.")
                .clicked()
            {
                crate::modifiers::cut_shapes(state);
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(editable, egui::Button::new("Auto-Join Selected Paths with Tolerance…"))
                .clicked()
            {
                state.auto_join_dialog_open = true;
                ui.close();
            }
            if ui.add_enabled(editable, egui::Button::new("Trim Shapes (Ctrl/Cmd+K)" )).clicked() {
                state.canvas_tool = CanvasTool::Trim;
                state.trim_preview = None;
                ui.close();
            }
            if ui
                .add_enabled(editable && has_unconverted_shape, egui::Button::new("Convert to Path"))
                .clicked()
            {
                actions::convert_selection_to_paths(state);
                ui.close();
            }
            if ui
                .add_enabled(editable, egui::Button::new("Break Apart"))
                .clicked()
            {
                actions::break_apart_selection(state);
                ui.close();
            }
            if ui
                .add_enabled(editable && has_open_path, egui::Button::new("Close Path (0.5 mm)"))
                .clicked()
            {
                actions::close_selection_paths(state, 0.5, false);
                ui.close();
            }
            if ui
                .add_enabled(editable && has_open_path, egui::Button::new("Close Selected Paths with Tolerance…"))
                .clicked()
            {
                state.close_paths_dialog_open = true;
                ui.close();
            }
            if ui.add_enabled(editable, egui::Button::new("Optimize Selected Shapes…")).clicked() {
                state.optimize_shapes_dialog_open = true;
                ui.close();
            }
            if ui.button("Delete Duplicates in Document").clicked() {
                actions::delete_duplicate_shapes(state);
                ui.close();
            }
            ui.separator();
            if ui.add_enabled(actions::can_generate_path_from_cut(state), egui::Button::new("Generate Path From Cut")).clicked() {
                actions::generate_path_from_cut(state);
                ui.close();
            }
        });
    }
    if ui
        .add_enabled(selected_vector, egui::Button::new("Edit Nodes"))
        .clicked()
    {
        if grouped {
            state.set_status(
                StatusLevel::Warning,
                "Ungroup objects before editing their nodes",
            );
        } else {
            state.canvas_tool = CanvasTool::EditNodes;
        }
        ui.close();
    }
    if selected_vector && state.canvas_tool == CanvasTool::EditNodes {
        ui.menu_button("Node actions", |ui| show_node_editor_menu(ui, state));
    }
    if ui
        .add_enabled(selected_text, egui::Button::new("Edit Text"))
        .clicked()
    {
        if let Some(id) = state
            .selection
            .iter()
            .rev()
            .find(|id| state.text_objects.contains_key(id))
            .copied()
        {
            let position = state
                .document
                .shape(id)
                .map(|shape| shape.transform.apply_point(Point::ORIGIN))
                .unwrap_or(Point::ORIGIN);
            state.selection = vec![id];
            state.canvas_tool = CanvasTool::Text;
            top_toolbar::open_text_editor(state, position, Some(id));
        }
        ui.close();
    }
    if ui
        .add_enabled(selected_image, egui::Button::new("Trace Image…"))
        .clicked()
    {
        actions::trace_selected_image(state);
        ui.close();
    }
    if selected_image {
        if ui.button("Adjust Image…").clicked() {
            crate::image_tools::open_adjust_image(state);
            ui.close();
        }
        if ui.button("Refresh Image").clicked() {
            crate::image_tools::refresh_or_replace(state, false, false);
            ui.close();
        }
        if ui.button("Replace Image…").clicked() {
            crate::image_tools::refresh_or_replace(state, true, false);
            ui.close();
        }
        if ui.button("Replace Image to Fit…").clicked() {
            crate::image_tools::refresh_or_replace(state, true, true);
            ui.close();
        }
        let has_mask = state.selection.iter().any(|id| state.document.shape(*id).is_some_and(|shape| matches!(&shape.kind, ShapeKind::Image(image) if !image.mask_shape_ids().is_empty())));
        if selected_image
            && selected_vector
            && !grouped
            && ui.button("Apply Mask to Image").clicked()
        {
            crate::image_tools::apply_mask(state);
            ui.close();
        }
        if selected_image
            && selected_vector
            && !grouped
            && ui.button("Crop Image (destructive)").clicked()
        {
            crate::image_tools::crop_image(state);
            ui.close();
        }
        if has_mask {
            if ui.button("Remove Mask from Image").clicked() {
                crate::image_tools::remove_mask(state, false);
                ui.close();
            }
            if ui.button("Flatten Image Mask").clicked() {
                crate::image_tools::remove_mask(state, true);
                ui.close();
            }
        }
    }
    if selected_vector && ui.button("Convert to Bitmap…").clicked() {
        crate::image_tools::open_convert_bitmap(state);
        ui.close();
    }
    if ui
        .add_enabled(roundable, egui::Button::new("Round Corners"))
        .clicked()
    {
        state.canvas_tool = CanvasTool::RoundCorners;
        state.rounding_nodes.clear();
        ui.close();
    }
}

fn show_canvas_context_menu(ui: &mut egui::Ui, state: &mut AppState, point: Point) {
    if ui.button("Add horizontal guide here").clicked() {
        state.guides.push(crate::state::CanvasGuide {
            vertical: false,
            position_mm: point.y,
            locked: false,
        });
        state.page_revision += 1;
        ui.close();
    }
    if ui.button("Add vertical guide here").clicked() {
        state.guides.push(crate::state::CanvasGuide {
            vertical: true,
            position_mm: point.x,
            locked: false,
        });
        state.page_revision += 1;
        ui.close();
    }
    let guides = state.guides.clone();
    for (index, guide) in guides.into_iter().enumerate() {
        let axis = if guide.vertical {
            "Vertical"
        } else {
            "Horizontal"
        };
        ui.horizontal(|ui| {
            ui.label(format!("{axis} guide {:.1} mm", guide.position_mm));
            if ui
                .small_button(if guide.locked { "Unlock" } else { "Lock" })
                .clicked()
            {
                state.guides[index].locked = !guide.locked;
                state.page_revision += 1;
            }
            if ui.small_button("×").clicked() {
                state.guides.remove(index);
                state.page_revision += 1;
            }
        });
    }
}

fn text_edit_rect(state: &AppState) -> Option<egui::Rect> {
    let editor = state.text_editor.as_ref()?;
    let anchor = state.viewport.to_screen(editor.position);
    let font_size = (editor.style.size_mm * state.viewport.zoom()).clamp(8.0, 160.0) as f32;
    let longest_line = editor.text.lines().map(str::len).max().unwrap_or(0).max(1);
    let width = (font_size * longest_line as f32 * 0.68 + 20.0).clamp(72.0, 900.0);
    let rows = editor.text.lines().count().max(1) as f32;
    let height = (font_size * rows * 1.25 + 8.0).clamp(font_size + 8.0, 500.0);
    let x = match editor.style.align {
        crate::state::TextAlign::Left => anchor.x as f32,
        crate::state::TextAlign::Center => anchor.x as f32 - width / 2.0,
        crate::state::TextAlign::Right => anchor.x as f32 - width,
    };
    let y = anchor.y as f32 - font_size * 0.95;
    Some(egui::Rect::from_min_size(
        egui::pos2(x, y),
        egui::vec2(width, height),
    ))
}

fn show_canvas_text_editor(ui: &mut egui::Ui, state: &mut AppState, canvas: egui::Rect) {
    let Some(rect) = text_edit_rect(state) else {
        return;
    };
    let Some(editor) = state.text_editor.as_mut() else {
        return;
    };
    let font_size = (editor.style.size_mm * state.viewport.zoom()).clamp(8.0, 160.0) as f32;
    let rows = editor.text.lines().count().max(1);
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().text_cursor.stroke = Stroke::new(2.0, Color32::from_rgb(255, 0, 200));
            ui.put(
                rect.intersect(canvas),
                egui::TextEdit::multiline(&mut editor.text)
                    .font(egui::FontId::proportional(font_size))
                    .desired_width(rect.width())
                    .desired_rows(rows)
                    .align(match editor.style.align {
                        crate::state::TextAlign::Left => egui::Align2::LEFT_TOP,
                        crate::state::TextAlign::Center => egui::Align2::CENTER_TOP,
                        crate::state::TextAlign::Right => egui::Align2::RIGHT_TOP,
                    })
                    .frame(egui::Frame::NONE)
                    .text_color(Color32::TRANSPARENT),
            )
        })
        .inner;
    if editor.autofocus {
        response.request_focus();
        editor.autofocus = false;
    }
    let finish = ui.input(|input| input.key_pressed(egui::Key::Enter) && input.modifiers.command);
    let cancel = ui.input(|input| input.key_pressed(egui::Key::Escape));
    if response.changed() {
        ui.ctx().request_repaint();
    }
    if cancel {
        top_toolbar::cancel_text_edit(state);
    } else if finish {
        top_toolbar::finish_text_edit(state);
    } else {
        top_toolbar::refresh_text_preview(state);
    }
}

fn draw_text_preview(painter: &Painter, state: &AppState) {
    let Some(editor) = state.text_editor.as_ref() else {
        return;
    };
    let Some(path) = editor.preview_path.as_ref() else {
        return;
    };
    let transform = editor
        .shape_id
        .and_then(|id| state.document.shape(id).map(|shape| shape.transform))
        .unwrap_or_else(|| Transform::translate(editor.position.x, editor.position.y));
    let path = path.transform(&transform);
    let Ok(polylines) = pf_core::flatten_path(&path, 0.25) else {
        return;
    };
    let color = Color32::from_rgb(30, 30, 30);
    for polyline in polylines {
        let points = polyline
            .points
            .into_iter()
            .map(|point| to_pos(state.viewport.to_screen(point)))
            .collect::<Vec<_>>();
        if points.len() > 1 {
            painter.add(egui::Shape::line(points, Stroke::new(1.0, color)));
        }
    }
}

fn handle_view_input(
    ui: &egui::Ui,
    response: &egui::Response,
    state: &mut AppState,
    space_held: bool,
) {
    if response.dragged_by(PointerButton::Middle)
        || (space_held && response.dragged_by(PointerButton::Primary))
    {
        let d = response.drag_delta();
        state
            .viewport
            .pan(Vec2::new(f64::from(d.x), f64::from(d.y)));
    }

    if let Some(anchor) = response.hover_pos() {
        let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (f64::from(scroll) * SCROLL_ZOOM_RATE).exp() * f64::from(pinch);
        if factor != 1.0 {
            state.viewport.zoom_about(to_point(anchor), factor);
        }
    }

    let no_text_focus = ui.memory(|m| m.focused().is_none());
    if no_text_focus && ui.input(|i| i.key_pressed(egui::Key::F) || i.key_pressed(egui::Key::Home))
    {
        state.needs_fit = true;
    }
}

fn handle_tool_input(ui: &egui::Ui, response: &egui::Response, state: &mut AppState) {
    let vp = state.viewport;
    let world = |pos: Pos2| vp.to_world(to_point(pos));
    let shift = ui.input(|i| i.modifiers.shift);
    let from_center = ui.input(|i| i.modifiers.command);
    let alt = ui.input(|i| i.modifiers.alt);
    let command = from_center;

    if crate::measure::handle_measure_input(ui, response, state) {
        return;
    }

    if state.canvas_tool == CanvasTool::TwoPointTransform {
        if state.selection.is_empty() {
            state.two_point_pivot = None;
            state.set_status(
                StatusLevel::Warning,
                "Select one or more objects before transforming",
            );
            return;
        }
        if response.clicked_by(PointerButton::Primary)
            && state.two_point_pivot.is_none()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let raw = world(pos);
            state.two_point_pivot = Some(
                find_line_snap_target(state, raw, alt, command).map_or(raw, |target| target.point),
            );
            state.set_status(
                StatusLevel::Info,
                "Pivot set. Drag from a second point to rotate; hold Shift to scale",
            );
            return;
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(pivot) = state.two_point_pivot
            && let Some(press) = ui.input(|input| input.pointer.press_origin())
        {
            let raw = world(press);
            let start =
                find_line_snap_target(state, raw, alt, command).map_or(raw, |target| target.point);
            if start.distance(pivot) > 1e-8 {
                state.interaction = Interaction::TwoPointTransform { pivot, start };
            }
        }
        if response.drag_stopped_by(PointerButton::Primary)
            && let Some(pos) = ui.input(|input| input.pointer.latest_pos())
        {
            let raw = world(pos);
            let end =
                find_line_snap_target(state, raw, alt, command).map_or(raw, |target| target.point);
            finish_drag(state, end, shift);
        }
        return;
    }

    if state.canvas_tool == CanvasTool::WarpDeform {
        if response.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|input| input.pointer.press_origin())
        {
            let at = world(press);
            let tolerance = 12.0 / state.viewport.zoom().max(1e-6);
            if let Some(index) = state
                .warp_handles
                .iter()
                .enumerate()
                .filter_map(|(index, handle)| {
                    let distance = handle.distance(at);
                    (distance <= tolerance).then_some((index, distance))
                })
                .min_by(|left, right| left.1.total_cmp(&right.1))
                .map(|(index, _)| index)
            {
                state.interaction = Interaction::WarpHandle { index };
                state.warp_drag_start = Some(at);
                state.warp_drag_original_handles = state.warp_handles.clone();
            }
        }
        if let Interaction::WarpHandle { index } = state.interaction {
            if let Some(pos) = response.interact_pointer_pos()
                && let Some(start) = state.warp_drag_start
                && let Some(original) = state.warp_drag_original_handles.get(index).copied()
            {
                let pointer = world(pos);
                let mut delta = pointer - start;
                if alt {
                    if delta.x.abs() >= delta.y.abs() {
                        delta.y = 0.0;
                    } else {
                        delta.x = 0.0;
                    }
                }
                let mut handles = state.warp_drag_original_handles.clone();
                handles[index] = original + delta;
                if shift {
                    let paired = match state.warp_mode {
                        crate::state::WarpMode::Perspective if handles.len() == 4 => {
                            Some((index + 2) % 4)
                        }
                        crate::state::WarpMode::Mesh if handles.len() == 16 => {
                            Some((3 - index / 4) * 4 + (3 - index % 4))
                        }
                        _ => None,
                    };
                    if let Some(paired) = paired.filter(|paired| *paired != index)
                        && let Some(original_pair) = state.warp_drag_original_handles.get(paired)
                    {
                        handles[paired] = *original_pair - delta;
                    }
                }
                state.warp_handles = handles;
                if !actions::warp_handles_valid(state.warp_mode, &state.warp_handles) {
                    state.set_status(
                        StatusLevel::Warning,
                        "Warp grid would fold or cross itself; move the handles apart",
                    );
                }
                ui.ctx().request_repaint();
            }
            if response.drag_stopped_by(PointerButton::Primary) {
                state.interaction = Interaction::Idle;
                state.warp_drag_start = None;
                state.warp_drag_original_handles.clear();
            }
        }
        return;
    }

    if state.canvas_tool == CanvasTool::Trim {
        let at = response.hover_pos().map(|pos| world(pos));
        state.trim_preview = at.and_then(|point| nearest_trim_preview(state, point));
        if response.clicked_by(PointerButton::Primary) {
            if let Some(preview) = state.trim_preview {
                let preserve = ui.input(|input| input.modifiers.shift);
                match preview {
                    TrimPreview::Segment {
                        reference,
                        start_t,
                        end_t,
                        removed,
                    } => {
                        let auto_join = !ui.input(|input| input.modifiers.command);
                        trim_segment_interval(
                            state,
                            reference,
                            start_t,
                            end_t,
                            preserve.then_some(removed),
                            auto_join,
                        );
                    }
                    TrimPreview::DeleteSegment { reference, removed } => {
                        let auto_join = !ui.input(|input| input.modifiers.command);
                        trim_segment_interval(
                            state,
                            reference,
                            0.0,
                            1.0,
                            preserve.then_some(removed),
                            auto_join,
                        );
                    }
                    TrimPreview::DeleteShape(id) => {
                        delete_trimmed_shape(state, id, preserve);
                    }
                }
            }
        }
        return;
    }

    if state.canvas_tool == CanvasTool::RoundCorners {
        if response.clicked_by(PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            if let Some(node) = nearest_roundable_node(state, world(pos)) {
                if let Some(index) = state
                    .rounding_nodes
                    .iter()
                    .position(|selected| *selected == node)
                {
                    state.rounding_nodes.remove(index);
                } else {
                    state.rounding_nodes.push(node);
                }
                state.set_status(
                    StatusLevel::Info,
                    format!(
                        "{} corner(s) selected for rounding",
                        state.rounding_nodes.len()
                    ),
                );
            } else {
                state.set_status(
                    StatusLevel::Warning,
                    "Click a corner node on a selected straight-line shape",
                );
            }
        }
        return;
    }

    if state.canvas_tool == CanvasTool::Line {
        if response.drag_started_by(PointerButton::Primary)
            && let Some(press) = ui.input(|i| i.pointer.press_origin())
        {
            let raw = world(press);
            let snap = find_line_snap_target(state, raw, alt, command);
            let start = snap.map_or(raw, |target| target.point);
            state.interaction = Interaction::DrawLineHandle {
                start,
                join_allowed: !command && snap.is_some_and(|target| target.kind == SnapKind::Node),
            };
        }
        if response.drag_stopped_by(PointerButton::Primary)
            && let Interaction::DrawLineHandle {
                start,
                join_allowed,
            } = state.interaction
        {
            if should_close_line(state, start) {
                finish_line(state, true);
                state.interaction = Interaction::Idle;
                return;
            }
            let mut handle_end = ui
                .input(|i| i.pointer.latest_pos())
                .map(world)
                .unwrap_or(start);
            if shift {
                handle_end = constrain_line(start, handle_end, true);
            }
            let tangent = Vec2::new(handle_end.x - start.x, handle_end.y - start.y);
            push_line_node(state, start, true, Some(tangent), join_allowed);
            if let Some(last) = state.line_nodes.last() {
                state.interaction = Interaction::DrawShape {
                    tool: CanvasTool::Line,
                    start: last.point,
                    from_center: false,
                };
            }
            return;
        }
        if matches!(state.interaction, Interaction::DrawLineHandle { .. }) {
            return;
        }
        if response.clicked_by(PointerButton::Secondary) {
            finish_line(state, false);
            state.interaction = Interaction::Idle;
            return;
        }
        if response.clicked_by(PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let raw_point = world(pos);
            if !state.line_nodes.is_empty() && should_close_line(state, raw_point) {
                finish_line(state, true);
                state.interaction = Interaction::Idle;
                return;
            }
            let point = if let Some(last) = state.line_nodes.last().copied() {
                constrain_line(last.point, raw_point, shift)
            } else {
                raw_point
            };
            let snap = find_line_snap_target(state, point, alt, command);
            let point = snap.map_or(point, |target| target.point);
            let join_allowed = !command && snap.is_some_and(|target| target.kind == SnapKind::Node);
            if state.line_nodes.is_empty() {
                push_line_node(state, point, state.line_auto_smooth, None, join_allowed);
            } else if let Some(last) = state.line_nodes.last().copied()
                && last.point.distance(point) > 0.0
            {
                push_line_node(state, point, state.line_auto_smooth, None, join_allowed);
            }
            if let Some(last) = state.line_nodes.last() {
                state.interaction = Interaction::DrawShape {
                    tool: CanvasTool::Line,
                    start: last.point,
                    from_center: false,
                };
            }
        }
        return;
    }

    // Match LightBurn: double-clicking text with the selection tool enters
    // text editing directly.
    if state.canvas_tool == CanvasTool::Select
        && response.double_clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
        && let Some(id) = text_shape_at(state, world(pos))
    {
        state.selection = vec![id];
        state.canvas_tool = CanvasTool::Text;
        let anchor = state
            .document
            .shape(id)
            .map(|shape| shape.transform.apply_point(Point::ORIGIN))
            .unwrap_or_else(|| world(pos));
        top_toolbar::open_text_editor(state, anchor, Some(id));
        return;
    }

    if state.canvas_tool == CanvasTool::Text {
        if response.clicked_by(PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            if state.text_editor.is_some()
                && text_edit_rect(state).is_some_and(|rect| rect.contains(pos))
            {
                return;
            }
            if state.text_editor.is_some() {
                top_toolbar::finish_text_edit(state);
                state.canvas_tool = CanvasTool::Text;
            }
            let at = world(pos);
            if let Some(id) = pick_shape(
                &state.document,
                at,
                PICK_TOLERANCE_PX / state.viewport.zoom(),
            ) && state.document.is_grouped_shape(id)
            {
                state.selection = selection_members(state, id);
                state.set_status(
                    StatusLevel::Warning,
                    "Ungroup objects before editing text within a group",
                );
                return;
            }
            let text_id = text_shape_at(state, at).or_else(|| {
                pick_shape(&state.document, at, 3.0 / state.viewport.zoom())
                    .filter(|id| state.text_objects.contains_key(id))
            });
            if let Some(id) = text_id {
                state.selection = vec![id];
                let anchor = state
                    .document
                    .shape(id)
                    .map(|shape| shape.transform.apply_point(Point::ORIGIN))
                    .unwrap_or(at);
                top_toolbar::open_text_editor(state, anchor, Some(id));
            } else {
                state.selection.clear();
                top_toolbar::open_text_editor(state, at, None);
            }
        }
        return;
    }

    if response.drag_started_by(PointerButton::Primary)
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        state.interaction = match state.canvas_tool {
            CanvasTool::Select => begin_ruler_guide_drag(state, world(press), press)
                .or_else(|| begin_guide_drag(state, world(press)))
                .unwrap_or_else(|| begin_drag(state, world(press), shift)),
            CanvasTool::EditNodes => begin_node_drag(state, world(press), shift),
            tool => Interaction::DrawShape {
                tool,
                start: world(press),
                from_center,
            },
        };
    }
    if response.drag_stopped_by(PointerButton::Primary) {
        match ui.input(|i| i.pointer.latest_pos()) {
            Some(end) => {
                let end = world(end);
                let end = match state.interaction {
                    Interaction::Move { start } => {
                        snap_selection_drag(state, start, end, alt, command)
                    }
                    Interaction::DrawShape { .. } => {
                        find_line_snap_target(state, end, alt, command)
                            .map_or(end, |target| target.point)
                    }
                    _ => end,
                };
                finish_drag(state, end, shift)
            }
            None => state.interaction = Interaction::Idle,
        }
    }
    if response.clicked_by(PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        match state.canvas_tool {
            CanvasTool::Select => click_select(state, world(pos), shift),
            CanvasTool::EditNodes => select_node_at(state, world(pos), shift),
            _ => {}
        }
    }
}

fn text_shape_at(state: &AppState, at: Point) -> Option<ShapeId> {
    state
        .document
        .shapes()
        .iter()
        .rev()
        .filter(|shape| {
            state.text_objects.contains_key(&shape.id) && !state.document.is_grouped_shape(shape.id)
        })
        .find(|shape| {
            shape
                .bounds()
                .is_some_and(|bounds| bounds.contains_point(at))
        })
        .map(|shape| shape.id)
}

fn handle_keys(ui: &egui::Ui, state: &mut AppState) {
    let draw_order = ui.input_mut(|input| {
        let command = input.modifiers.command;
        if command && input.consume_key(egui::Modifiers::COMMAND, egui::Key::PageUp) {
            Some(actions::DrawOrderMove::Front)
        } else if command && input.consume_key(egui::Modifiers::COMMAND, egui::Key::PageDown) {
            Some(actions::DrawOrderMove::Back)
        } else if !command && input.consume_key(egui::Modifiers::NONE, egui::Key::PageUp) {
            Some(actions::DrawOrderMove::Forward)
        } else if !command && input.consume_key(egui::Modifiers::NONE, egui::Key::PageDown) {
            Some(actions::DrawOrderMove::Backward)
        } else {
            None
        }
    });
    if let Some(movement) = draw_order {
        actions::move_selection_in_draw_order(state, movement);
        return;
    }
    if ui.memory(|m| m.focused().is_some()) {
        return;
    }
    if state.canvas_tool == CanvasTool::RoundCorners {
        let (escape, apply) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if escape {
            state.rounding_nodes.clear();
            state.canvas_tool = CanvasTool::Select;
            state.set_status(StatusLevel::Info, "Corner rounding cancelled");
        } else if apply {
            crate::modifiers::apply_selected_corners(state);
            state.rounding_nodes.clear();
            state.canvas_tool = CanvasTool::Select;
        }
        return;
    }
    if state.canvas_tool == CanvasTool::Trim && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.trim_preview = None;
        state.canvas_tool = CanvasTool::Select;
        return;
    }
    if state.canvas_tool == CanvasTool::TwoPointTransform
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        state.two_point_pivot = None;
        state.interaction = Interaction::Idle;
        state.canvas_tool = CanvasTool::Select;
        state.set_status(StatusLevel::Info, "Two-Point Rotate / Scale cancelled");
        return;
    }
    if state.canvas_tool == CanvasTool::WarpDeform {
        let (escape, apply) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::Escape),
                input.key_pressed(egui::Key::Enter),
            )
        });
        if escape {
            actions::cancel_warp_deform(state);
            state.set_status(StatusLevel::Info, "Warp / deform cancelled");
        } else if apply {
            actions::apply_warp_deform_selection(state);
        }
        return;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        if matches!(
            state.interaction,
            Interaction::DrawShape {
                tool: CanvasTool::Line,
                ..
            } | Interaction::DrawLineHandle { .. }
        ) {
            finish_line(state, false);
            state.interaction = Interaction::Idle;
            return;
        }
        if state.interaction == Interaction::Idle {
            state.selection.clear();
            state.selected_node = None;
            state.selected_nodes.clear();
            state.selected_segment = None;
            state.selected_segment_point = None;
        } else {
            state.interaction = Interaction::Idle;
        }
    }
    if state.canvas_tool == CanvasTool::Line && ui.input(|input| input.key_pressed(egui::Key::S)) {
        state.line_auto_smooth = !state.line_auto_smooth;
        state.set_status(
            StatusLevel::Info,
            if state.line_auto_smooth {
                "Draw Lines: smooth-node mode"
            } else {
                "Draw Lines: corner-node mode"
            },
        );
    }
    if state.interaction != Interaction::Idle {
        return;
    }
    if state.canvas_tool == CanvasTool::EditNodes {
        let action = ui.input(|input| {
            [
                (egui::Key::S, NodeEditAction::Smooth),
                (egui::Key::L, NodeEditAction::ToLine),
                (egui::Key::C, NodeEditAction::Corner),
                (egui::Key::D, NodeEditAction::Delete),
                (egui::Key::I, NodeEditAction::InsertAtPointer),
                (egui::Key::M, NodeEditAction::InsertMidpoint),
                (egui::Key::B, NodeEditAction::Break),
                (egui::Key::T, NodeEditAction::Trim),
                (egui::Key::E, NodeEditAction::Extend),
            ]
            .into_iter()
            .find_map(|(key, action)| input.key_pressed(key).then_some(action))
        });
        if let Some(action) = action {
            apply_node_edit_action(state, action);
            return;
        }
        if ui.input(|input| input.key_pressed(egui::Key::A)) {
            let points: Vec<Point> = state
                .selected_nodes
                .iter()
                .filter_map(|node| {
                    state.document.shape(node.shape_id).and_then(|shape| {
                        let path = editable_path(&shape.world_path());
                        path.subpaths()
                            .get(node.subpath)
                            .and_then(|subpath| anchor_point(subpath, node.anchor))
                    })
                })
                .collect();
            let horizontal = points.len() < 2 || {
                let min_x = points
                    .iter()
                    .map(|point| point.x)
                    .fold(f64::INFINITY, f64::min);
                let max_x = points
                    .iter()
                    .map(|point| point.x)
                    .fold(f64::NEG_INFINITY, f64::max);
                let min_y = points
                    .iter()
                    .map(|point| point.y)
                    .fold(f64::INFINITY, f64::min);
                let max_y = points
                    .iter()
                    .map(|point| point.y)
                    .fold(f64::NEG_INFINITY, f64::max);
                max_x - min_x >= max_y - min_y
            };
            align_selected_nodes(state, horizontal);
            return;
        }
    }
    if ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)) {
        actions::delete_selection(state);
    }
    let select_all = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    if ui.input_mut(|i| i.consume_shortcut(&select_all)) {
        actions::select_all(state);
    }

    let (step, arrows_down) = ui.input(|i| {
        let step = if i.modifiers.shift {
            NUDGE_FAST_MM
        } else {
            NUDGE_MM
        };
        let dx = f64::from(u8::from(i.key_pressed(egui::Key::ArrowRight)))
            - f64::from(u8::from(i.key_pressed(egui::Key::ArrowLeft)));
        let dy = f64::from(u8::from(i.key_pressed(egui::Key::ArrowUp)))
            - f64::from(u8::from(i.key_pressed(egui::Key::ArrowDown)));
        let down = [
            egui::Key::ArrowLeft,
            egui::Key::ArrowRight,
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
        ]
        .into_iter()
        .any(|k| i.key_down(k));
        (Vec2::new(dx * step, dy * step), down)
    });
    if step != Vec2::ZERO && !state.selection.is_empty() {
        actions::transform_selection(state, Transform::translate(step.x, step.y), true);
        state.nudging = true;
    } else if state.nudging && !arrows_down {
        // Releasing the keys ends the nudge, so the next one is a new step.
        state.history.seal();
        state.nudging = false;
    }
}

/// Decides what a primary drag starting at `press` (mm) does.
fn begin_drag(state: &mut AppState, press: Point, shift: bool) -> Interaction {
    let zoom = state.viewport.zoom();
    if let Some(bounds) = selection_bounds(&state.document, &state.selection) {
        let handle = hit_handle(bounds, press, HANDLE_HIT_PX / zoom, ROTATE_OFFSET_PX / zoom);
        match handle {
            Some(Handle::Rotate) => {
                return Interaction::Rotate {
                    start: press,
                    center: bounds.center(),
                };
            }
            Some(handle) => {
                return Interaction::Scale {
                    handle,
                    start: press,
                    bounds,
                };
            }
            None if bounds.contains_point(press) => {
                return Interaction::Move { start: press };
            }
            None => {}
        }
    }
    match pick_shape(&state.document, press, PICK_TOLERANCE_PX / zoom) {
        Some(id) => {
            if !state.selection.contains(&id) {
                if !shift {
                    state.selection.clear();
                }
                let members = selection_members(state, id);
                add_unique(&mut state.selection, members);
            }
            Interaction::Move { start: press }
        }
        None => Interaction::Marquee { start: press },
    }
}

fn begin_guide_drag(state: &AppState, press: Point) -> Option<Interaction> {
    let tolerance = 7.0 / state.viewport.zoom().max(1e-9);
    state
        .guides
        .iter()
        .enumerate()
        .filter(|(_, guide)| !guide.locked)
        .filter_map(|(index, guide)| {
            let distance = if guide.vertical {
                (press.x - guide.position_mm).abs()
            } else {
                (press.y - guide.position_mm).abs()
            };
            (distance <= tolerance).then_some((index, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| Interaction::MoveGuide {
            index,
            start: press,
        })
}

fn begin_ruler_guide_drag(state: &mut AppState, world: Point, screen: Pos2) -> Option<Interaction> {
    let bed = state.profile.work_area();
    let top_left = to_pos(state.viewport.to_screen(Point::new(bed.min.x, bed.max.y)));
    let bottom_right = to_pos(state.viewport.to_screen(Point::new(bed.max.x, bed.min.y)));
    let in_horizontal_ruler =
        (top_left.x..=bottom_right.x).contains(&screen.x) && (screen.y - top_left.y).abs() <= 11.0;
    let in_vertical_ruler =
        (top_left.y..=bottom_right.y).contains(&screen.y) && (screen.x - top_left.x).abs() <= 11.0;
    let vertical = if in_vertical_ruler {
        true
    } else if in_horizontal_ruler {
        false
    } else {
        return None;
    };
    let position_mm = if vertical { world.x } else { world.y };
    let index = state.guides.len();
    state.guides.push(crate::state::CanvasGuide {
        vertical,
        position_mm,
        locked: false,
    });
    state.page_revision += 1;
    Some(Interaction::MoveGuide {
        index,
        start: world,
    })
}

fn begin_node_drag(state: &mut AppState, press: Point, shift: bool) -> Interaction {
    if let Some(id) = pick_shape(
        &state.document,
        press,
        PICK_TOLERANCE_PX / state.viewport.zoom(),
    ) && state.document.is_grouped_shape(id)
    {
        state.selection = selection_members(state, id);
        state.set_status(
            StatusLevel::Warning,
            "Ungroup objects before editing their nodes",
        );
        return Interaction::Idle;
    }
    if state
        .selection
        .iter()
        .any(|id| state.document.is_grouped_shape(*id))
    {
        state.set_status(
            StatusLevel::Warning,
            "Ungroup objects before editing their nodes",
        );
        return Interaction::Idle;
    }
    if let Some(node) = state.selected_node
        && let Some((handle, point, opposite, smooth)) =
            nearest_node_control_handle(state, node, press)
    {
        let anchor = selected_node_point(state, node).unwrap_or(point);
        return Interaction::MoveNodeHandle {
            handle: NodeHandleRef { node, side: handle },
            pointer_offset: Vec2::new(point.x - press.x, point.y - press.y),
            opposite_length: opposite.map(|point| point.distance(anchor)),
            smooth,
        };
    }
    let Some(node) = nearest_editable_node(state, press) else {
        if let Some(id) = pick_shape(
            &state.document,
            press,
            PICK_TOLERANCE_PX / state.viewport.zoom(),
        ) {
            if shift {
                let members = selection_members(state, id);
                add_unique(&mut state.selection, members);
            } else if !state.selection.contains(&id) {
                state.selection = selection_members(state, id);
            }
        }
        state.selected_node = None;
        if !shift {
            state.selected_nodes.clear();
        }
        state.selected_segment = nearest_editable_segment(state, press);
        state.selected_segment_point = state.selected_segment.map(|_| press);
        return Interaction::NodeMarquee {
            start: press,
            additive: shift,
        };
    };
    if !shift {
        state.selection = vec![node.shape_id];
    } else if !state.selection.contains(&node.shape_id) {
        state.selection.push(node.shape_id);
    }
    if shift {
        if state
            .selected_nodes
            .first()
            .is_some_and(|selected| selected.shape_id != node.shape_id)
        {
            state.selected_nodes.clear();
        }
        if !state.selected_nodes.contains(&node) {
            state.selected_nodes.push(node);
        }
        state.selected_node = Some(node);
    } else if !state.selected_nodes.contains(&node) || state.selected_nodes.len() <= 1 {
        state.selected_nodes.clear();
        state.selected_nodes.push(node);
        state.selected_node = Some(node);
    }
    state.selected_segment = None;
    state.selected_segment_point = None;
    if state.selected_node.is_none() {
        state.selected_node = Some(node);
    }
    Interaction::MoveNode { node, start: press }
}

fn select_node_at(state: &mut AppState, at: Point, shift: bool) {
    if let Some(id) = pick_shape(
        &state.document,
        at,
        PICK_TOLERANCE_PX / state.viewport.zoom(),
    ) && state.document.is_grouped_shape(id)
    {
        state.selection = selection_members(state, id);
        state.set_status(
            StatusLevel::Warning,
            "Ungroup objects before editing their nodes",
        );
        return;
    }
    if state
        .selection
        .iter()
        .any(|id| state.document.is_grouped_shape(*id))
    {
        state.set_status(
            StatusLevel::Warning,
            "Ungroup objects before editing their nodes",
        );
        return;
    }
    if let Some(node) = nearest_editable_node(state, at) {
        if !shift {
            state.selection = vec![node.shape_id];
            state.selected_nodes.clear();
        } else if !state.selection.contains(&node.shape_id) {
            state.selection.push(node.shape_id);
        }
        if shift {
            if state
                .selected_nodes
                .first()
                .is_some_and(|selected| selected.shape_id != node.shape_id)
            {
                state.selected_nodes.clear();
            }
            if !state.selected_nodes.contains(&node) {
                state.selected_nodes.push(node);
            }
            state.selected_node = Some(node);
        } else {
            state.selected_nodes = vec![node];
            state.selected_node = Some(node);
        }
        state.selected_segment = None;
        state.selected_segment_point = None;
    } else {
        state.selected_node = None;
        state.selected_nodes.clear();
        if let Some(segment) = nearest_editable_segment(state, at) {
            if !shift || !state.selection.contains(&segment.shape_id) {
                state.selection = vec![segment.shape_id];
            }
            state.selected_segment = Some(segment);
            state.selected_segment_point = Some(at);
        } else if let Some(id) = pick_shape(
            &state.document,
            at,
            PICK_TOLERANCE_PX / state.viewport.zoom(),
        ) {
            state.selection = vec![id];
            state.selected_segment = None;
            state.selected_segment_point = None;
        } else {
            state.selection.clear();
            state.selected_segment = None;
            state.selected_segment_point = None;
        }
    }
}

fn nearest_editable_segment(state: &AppState, at: Point) -> Option<SegmentRef> {
    let tolerance = PICK_TOLERANCE_PX / state.viewport.zoom();
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let mut closest: Option<(SegmentRef, f64)> = None;
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.is_empty() || selected.contains(&shape.id))
    {
        let path = editable_path(&shape.world_path());
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for (segment_index, segment) in subpath.segments().iter().enumerate() {
                let distance = (0..=32)
                    .map(|step| segment.point_at(f64::from(step) / 32.0).distance(at))
                    .fold(f64::INFINITY, f64::min);
                if distance <= tolerance && closest.map_or(true, |(_, best)| distance < best) {
                    closest = Some((
                        SegmentRef {
                            shape_id: shape.id,
                            subpath: subpath_index,
                            segment: segment_index,
                        },
                        distance,
                    ));
                }
            }
        }
    }
    closest.map(|(segment, _)| segment)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeEditAction {
    Smooth,
    ToLine,
    Corner,
    Delete,
    InsertAtPointer,
    InsertMidpoint,
    Break,
    Trim,
    Extend,
    AlignHorizontal,
    AlignVertical,
}

/// Context menu shared by the Edit Nodes tool and the Edit menu.
pub fn show_node_editor_menu(ui: &mut egui::Ui, state: &mut AppState) {
    ui.label("Edit Nodes");
    ui.separator();
    let node_selected = state.selected_node.is_some();
    let segment_selected = state.selected_segment.is_some();
    let insert_target = segment_selected
        || state
            .cursor_mm
            .is_some_and(|point| nearest_editable_segment(state, point).is_some());
    for (label, action, enabled) in [
        (
            "Smooth node or line (S)",
            NodeEditAction::Smooth,
            node_selected || segment_selected,
        ),
        (
            "Convert curve to line (L)",
            NodeEditAction::ToLine,
            segment_selected,
        ),
        (
            "Convert node to corner (C)",
            NodeEditAction::Corner,
            node_selected,
        ),
        (
            "Delete node or line (D)",
            NodeEditAction::Delete,
            node_selected || segment_selected,
        ),
        (
            "Insert node point (I)",
            NodeEditAction::InsertAtPointer,
            insert_target,
        ),
        (
            "Insert node at midpoint (M)",
            NodeEditAction::InsertMidpoint,
            segment_selected,
        ),
        (
            "Break shape at point (B)",
            NodeEditAction::Break,
            node_selected,
        ),
        ("Trim line (T)", NodeEditAction::Trim, segment_selected),
        ("Extend line (E)", NodeEditAction::Extend, segment_selected),
    ] {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            apply_node_edit_action(state, action);
            ui.close();
        }
    }
    ui.add_enabled_ui(state.selected_nodes.len() > 1, |ui| {
        ui.menu_button("Align selected (A)", |ui| {
            if ui.button("Align horizontally").clicked() {
                apply_node_edit_action(state, NodeEditAction::AlignHorizontal);
                ui.close();
            }
            if ui.button("Align vertically").clicked() {
                apply_node_edit_action(state, NodeEditAction::AlignVertical);
                ui.close();
            }
        })
    });
}

fn apply_node_edit_action(state: &mut AppState, action: NodeEditAction) {
    let segment_ref = if matches!(action, NodeEditAction::InsertAtPointer) {
        state
            .cursor_mm
            .and_then(|point| nearest_editable_segment(state, point))
            .or(state.selected_segment)
    } else {
        state.selected_segment
    };
    match action {
        NodeEditAction::InsertAtPointer | NodeEditAction::InsertMidpoint => {
            let Some(segment_ref) = segment_ref else {
                return;
            };
            let Some(shape) = state.document.shape(segment_ref.shape_id) else {
                return;
            };
            let path = editable_path(&shape.world_path());
            let Some(segment) = path
                .subpaths()
                .get(segment_ref.subpath)
                .and_then(|subpath| subpath.segments().get(segment_ref.segment))
                .copied()
            else {
                return;
            };
            let t = if action == NodeEditAction::InsertMidpoint {
                0.5
            } else {
                state
                    .cursor_mm
                    .or(state.selected_segment_point)
                    .map_or(0.5, |point| nearest_parameter(segment, point))
            };
            if let Some(path) = insert_path_node(&path, segment_ref.subpath, segment_ref.segment, t)
            {
                let inserted_anchor = if path.subpaths()[segment_ref.subpath].is_closed()
                    && segment_ref.segment + 1
                        == path.subpaths()[segment_ref.subpath].segments().len()
                {
                    0
                } else {
                    segment_ref.segment + 1
                };
                actions::set_shape_geometry(
                    state,
                    segment_ref.shape_id,
                    ShapeKind::Path(path),
                    Transform::identity(),
                );
                state.selected_node = Some(NodeRef {
                    shape_id: segment_ref.shape_id,
                    subpath: segment_ref.subpath,
                    anchor: inserted_anchor,
                });
                state.selected_nodes = state.selected_node.into_iter().collect();
                state.selected_segment = None;
                state.selected_segment_point = None;
            }
        }
        NodeEditAction::ToLine | NodeEditAction::Trim | NodeEditAction::Extend => {
            let Some(segment_ref) = segment_ref else {
                return;
            };
            edit_selected_segment(state, segment_ref, action);
        }
        NodeEditAction::Delete => {
            if let Some(node) = state.selected_node {
                delete_path_node(state, node);
            } else if let Some(segment) = segment_ref {
                delete_path_segment(state, segment);
            }
        }
        NodeEditAction::Smooth | NodeEditAction::Corner | NodeEditAction::Break => {
            if let Some(node) = state.selected_node {
                edit_selected_node(state, node, action);
            } else if action == NodeEditAction::Smooth
                && let Some(segment) = segment_ref
            {
                edit_selected_segment(state, segment, NodeEditAction::Smooth);
            }
        }
        NodeEditAction::AlignHorizontal | NodeEditAction::AlignVertical => {
            align_selected_nodes(state, action == NodeEditAction::AlignHorizontal);
        }
    }
}

fn nearest_parameter(segment: Segment, point: Point) -> f64 {
    let coarse = (0..=100)
        .map(|step| f64::from(step) / 100.0)
        .min_by(|a, b| {
            segment
                .point_at(*a)
                .distance(point)
                .total_cmp(&segment.point_at(*b).distance(point))
        })
        .unwrap_or(0.5);
    let mut low = (coarse - 0.01).max(0.0);
    let mut high = (coarse + 0.01).min(1.0);
    for _ in 0..20 {
        let left = low + (high - low) / 3.0;
        let right = high - (high - low) / 3.0;
        if segment.point_at(left).distance(point) <= segment.point_at(right).distance(point) {
            high = right;
        } else {
            low = left;
        }
    }
    (low + high) / 2.0
}

fn split_segment(segment: Segment, t: f64) -> (Segment, Segment) {
    match segment {
        Segment::Line { from, to } => {
            let mid = from.lerp(to, t);
            (
                Segment::Line { from, to: mid },
                Segment::Line { from: mid, to },
            )
        }
        Segment::QuadBezier { from, ctrl, to } => {
            let a = from.lerp(ctrl, t);
            let b = ctrl.lerp(to, t);
            let mid = a.lerp(b, t);
            (
                Segment::QuadBezier {
                    from,
                    ctrl: a,
                    to: mid,
                },
                Segment::QuadBezier {
                    from: mid,
                    ctrl: b,
                    to,
                },
            )
        }
        Segment::CubicBezier {
            from,
            ctrl1,
            ctrl2,
            to,
        } => {
            let a = from.lerp(ctrl1, t);
            let b = ctrl1.lerp(ctrl2, t);
            let c = ctrl2.lerp(to, t);
            let d = a.lerp(b, t);
            let e = b.lerp(c, t);
            let mid = d.lerp(e, t);
            (
                Segment::CubicBezier {
                    from,
                    ctrl1: a,
                    ctrl2: d,
                    to: mid,
                },
                Segment::CubicBezier {
                    from: mid,
                    ctrl1: e,
                    ctrl2: c,
                    to,
                },
            )
        }
        Segment::Arc {
            center,
            radii,
            x_rotation,
            start_angle,
            sweep_angle,
        } => (
            Segment::Arc {
                center,
                radii,
                x_rotation,
                start_angle,
                sweep_angle: sweep_angle * t,
            },
            Segment::Arc {
                center,
                radii,
                x_rotation,
                start_angle: start_angle + sweep_angle * t,
                sweep_angle: sweep_angle * (1.0 - t),
            },
        ),
    }
}

fn insert_path_node(
    path: &Path,
    subpath_index: usize,
    segment_index: usize,
    t: f64,
) -> Option<Path> {
    let mut subpaths = path.subpaths().to_vec();
    let subpath = subpaths.get_mut(subpath_index)?;
    let mut segments = subpath.segments().to_vec();
    let (first, second) = split_segment(*segments.get(segment_index)?, t.clamp(1e-6, 1.0 - 1e-6));
    segments[segment_index] = first;
    segments.insert(segment_index + 1, second);
    if subpath.is_closed() && segment_index + 1 == segments.len() - 1 {
        segments.rotate_left(segment_index + 1);
    }
    *subpath = SubPath::new(segments, subpath.is_closed()).ok()?;
    Some(Path::new(subpaths))
}

fn as_cubic(segment: Segment) -> Segment {
    match segment {
        Segment::Line { from, to } => Segment::CubicBezier {
            from,
            ctrl1: from.lerp(to, 1.0 / 3.0),
            ctrl2: from.lerp(to, 2.0 / 3.0),
            to,
        },
        Segment::QuadBezier { from, ctrl, to } => Segment::CubicBezier {
            from,
            ctrl1: from.lerp(ctrl, 2.0 / 3.0),
            ctrl2: to.lerp(ctrl, 2.0 / 3.0),
            to,
        },
        other => other,
    }
}

fn edit_selected_segment(state: &mut AppState, reference: SegmentRef, action: NodeEditAction) {
    let Some(shape) = state.document.shape(reference.shape_id) else {
        return;
    };
    let mut path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(reference.subpath) else {
        return;
    };
    let Some(segment) = subpath.segments().get(reference.segment).copied() else {
        return;
    };
    let replacement = match action {
        NodeEditAction::Smooth => Some(as_cubic(segment)),
        NodeEditAction::ToLine => Some(Segment::Line {
            from: segment.start(),
            to: segment.end(),
        }),
        NodeEditAction::Trim | NodeEditAction::Extend => {
            if matches!(segment, Segment::Arc { .. }) {
                return;
            }
            let Some(pointer) = state.cursor_mm.or(state.selected_segment_point) else {
                return;
            };
            let trim_start = pointer.distance(segment.start()) < pointer.distance(segment.end());
            let intersections = line_intersections(state, reference, segment);
            let parameter = if action == NodeEditAction::Trim {
                if trim_start {
                    intersections
                        .into_iter()
                        .filter(|t| *t > 0.0 && *t < 1.0)
                        .min_by(f64::total_cmp)
                } else {
                    intersections
                        .into_iter()
                        .filter(|t| *t > 0.0 && *t < 1.0)
                        .max_by(f64::total_cmp)
                }
            } else if trim_start {
                intersections
                    .into_iter()
                    .filter(|t| *t < 0.0)
                    .max_by(f64::total_cmp)
            } else {
                intersections
                    .into_iter()
                    .filter(|t| *t > 1.0)
                    .min_by(f64::total_cmp)
            };
            let Some(t) = parameter else {
                state.set_status(
                    crate::state::StatusLevel::Info,
                    "No line intersection found",
                );
                return;
            };
            let new_anchor = if trim_start {
                reference.segment
            } else {
                reference.segment + 1
            };
            let point = segment.point_at(t);
            move_path_anchor(
                &path,
                reference.subpath,
                new_anchor,
                Vec2::new(
                    point.x
                        - if trim_start {
                            segment.start().x
                        } else {
                            segment.end().x
                        },
                    point.y
                        - if trim_start {
                            segment.start().y
                        } else {
                            segment.end().y
                        },
                ),
            )
            .map(|updated| {
                path = updated;
                segment
            })
        }
        _ => None,
    };
    if action == NodeEditAction::ToLine || action == NodeEditAction::Smooth {
        let mut subpaths = path.subpaths().to_vec();
        if let Some(subpath) = subpaths.get_mut(reference.subpath) {
            let mut segments = subpath.segments().to_vec();
            if reference.segment < segments.len() {
                segments[reference.segment] = replacement.unwrap();
                if let Ok(updated) = SubPath::new(segments, subpath.is_closed()) {
                    *subpath = updated;
                }
            }
        }
        path = Path::new(subpaths);
    } else if replacement.is_none() {
        return;
    }
    actions::set_shape_geometry(
        state,
        reference.shape_id,
        ShapeKind::Path(path),
        Transform::identity(),
    );
}

fn line_intersections(state: &AppState, target_ref: SegmentRef, target: Segment) -> Vec<f64> {
    let mut intersections = Vec::new();
    let target_is_line = matches!(target, Segment::Line { .. });
    let target_samples = if target_is_line { 1 } else { 48 };
    for shape in state.document.shapes() {
        let path = editable_path(&shape.world_path());
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for (segment_index, segment) in subpath.segments().iter().enumerate() {
                if shape.id == target_ref.shape_id
                    && subpath_index == target_ref.subpath
                    && segment_index == target_ref.segment
                {
                    continue;
                }
                let samples = match segment {
                    Segment::Line { .. } => 1,
                    _ => 48,
                };
                for target_sample in 0..target_samples {
                    let ta = f64::from(target_sample) / f64::from(target_samples);
                    let tb = f64::from(target_sample + 1) / f64::from(target_samples);
                    let target_a = target.point_at(ta);
                    let target_b = target.point_at(tb);
                    let r = Vec2::new(target_b.x - target_a.x, target_b.y - target_a.y);
                    for sample in 0..samples {
                        let ua = f64::from(sample) / f64::from(samples);
                        let ub = f64::from(sample + 1) / f64::from(samples);
                        let a = segment.point_at(ua);
                        let b = segment.point_at(ub);
                        let s = Vec2::new(b.x - a.x, b.y - a.y);
                        let denom = cross(r, s);
                        if denom.abs() < 1e-12 {
                            continue;
                        }
                        let q = Vec2::new(a.x - target_a.x, a.y - target_a.y);
                        let t = cross(q, s) / denom;
                        let u = cross(q, r) / denom;
                        if (-1e-9..=1.0 + 1e-9).contains(&u)
                            && (target_is_line || (-1e-9..=1.0 + 1e-9).contains(&t))
                        {
                            let parameter = ta + (tb - ta) * t;
                            if !intersections
                                .iter()
                                .any(|found: &f64| (*found - parameter).abs() < 1e-5)
                            {
                                intersections.push(parameter);
                            }
                        }
                    }
                }
            }
        }
    }
    intersections.sort_by(f64::total_cmp);
    intersections
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a.x * b.y - a.y * b.x
}

fn edit_selected_node(state: &mut AppState, node: NodeRef, action: NodeEditAction) {
    let Some(shape) = state.document.shape(node.shape_id) else {
        return;
    };
    let mut path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(node.subpath) else {
        return;
    };
    let closed = subpath.is_closed();
    let segments = subpath.segments().to_vec();
    let count = segments.len();
    if count == 0 {
        return;
    }
    let anchor_count = count + if closed { 0 } else { 1 };
    if node.anchor >= anchor_count {
        return;
    }
    let current = (node.anchor < count).then_some(node.anchor);
    let previous = if node.anchor > 0 {
        Some(node.anchor - 1)
    } else if closed {
        Some(count - 1)
    } else {
        None
    };
    let mut changed = false;
    match action {
        NodeEditAction::Smooth | NodeEditAction::Corner => {
            let anchor = current
                .map(|index| segments[index].start())
                .or_else(|| previous.map(|index| segments[index].end()))
                .unwrap();
            let mut updated = segments;
            if let Some(index) = previous {
                let Segment::CubicBezier {
                    from,
                    ctrl1,
                    ctrl2: _,
                    to,
                } = as_cubic(updated[index])
                else {
                    return;
                };
                if action == NodeEditAction::Corner {
                    updated[index] = Segment::CubicBezier {
                        from,
                        ctrl1,
                        ctrl2: anchor,
                        to,
                    };
                } else if let Some(next) = current {
                    let Segment::CubicBezier {
                        from: next_from,
                        ctrl1: _,
                        ctrl2,
                        to: next_to,
                    } = as_cubic(updated[next])
                    else {
                        return;
                    };
                    let tangent = Vec2::new(next_to.x - from.x, next_to.y - from.y);
                    let length = tangent.x.hypot(tangent.y);
                    if length <= 1e-12 {
                        return;
                    }
                    let direction = Vec2::new(tangent.x / length, tangent.y / length);
                    let incoming = from.distance(anchor) / 3.0;
                    let outgoing = anchor.distance(next_to) / 3.0;
                    updated[index] = Segment::CubicBezier {
                        from,
                        ctrl1,
                        ctrl2: Point::new(
                            anchor.x - direction.x * incoming,
                            anchor.y - direction.y * incoming,
                        ),
                        to,
                    };
                    updated[next] = Segment::CubicBezier {
                        from: next_from,
                        ctrl1: Point::new(
                            anchor.x + direction.x * outgoing,
                            anchor.y + direction.y * outgoing,
                        ),
                        ctrl2,
                        to: next_to,
                    };
                } else {
                    updated[index] = as_cubic(updated[index]);
                }
            } else if action == NodeEditAction::Smooth
                && let Some(index) = current
            {
                updated[index] = as_cubic(updated[index]);
            }
            if let Some(index) = current
                && action == NodeEditAction::Corner
            {
                if let Segment::CubicBezier {
                    from,
                    ctrl1: _,
                    ctrl2,
                    to,
                } = as_cubic(updated[index])
                {
                    updated[index] = Segment::CubicBezier {
                        from,
                        ctrl1: anchor,
                        ctrl2,
                        to,
                    };
                }
            }
            if let Ok(subpath) = SubPath::new(updated, closed) {
                let mut subpaths = path.subpaths().to_vec();
                subpaths[node.subpath] = subpath;
                path = Path::new(subpaths);
                changed = true;
            }
        }
        NodeEditAction::Break => {
            if closed {
                if let Ok(open) = SubPath::new(segments, false) {
                    let mut subpaths = path.subpaths().to_vec();
                    subpaths[node.subpath] = open;
                    path = Path::new(subpaths);
                    changed = true;
                }
            } else if node.anchor > 0 && node.anchor < count {
                let left = SubPath::new(segments[..node.anchor].to_vec(), false).ok();
                let right = SubPath::new(segments[node.anchor..].to_vec(), false).ok();
                if let (Some(left), Some(right)) = (left, right) {
                    let mut subpaths = path.subpaths().to_vec();
                    subpaths.splice(node.subpath..=node.subpath, [left, right]);
                    path = Path::new(subpaths);
                    changed = true;
                }
            }
        }
        _ => return,
    }
    if changed {
        actions::set_shape_geometry(
            state,
            node.shape_id,
            ShapeKind::Path(path),
            Transform::identity(),
        );
        state.selected_node = None;
        state.selected_nodes.clear();
    }
}

fn delete_path_node(state: &mut AppState, node: NodeRef) {
    let Some(shape) = state.document.shape(node.shape_id) else {
        return;
    };
    let path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(node.subpath) else {
        return;
    };
    let mut segments = subpath.segments().to_vec();
    let count = segments.len();
    let anchor_count = count + if subpath.is_closed() { 0 } else { 1 };
    if node.anchor >= anchor_count || count == 0 {
        return;
    }
    if count == 1 && !subpath.is_closed() {
        delete_path_segment(
            state,
            SegmentRef {
                shape_id: node.shape_id,
                subpath: node.subpath,
                segment: 0,
            },
        );
        return;
    }
    if count < 2 {
        return;
    }
    if subpath.is_closed() {
        let previous = (node.anchor + count - 1) % count;
        let current = node.anchor % count;
        let from = segments[previous].start();
        let to = segments[current].end();
        let prev = as_cubic(segments[previous]);
        let next = as_cubic(segments[current]);
        let (ctrl1, ctrl2) = match (prev, next) {
            (Segment::CubicBezier { ctrl1, .. }, Segment::CubicBezier { ctrl2, .. }) => {
                (ctrl1, ctrl2)
            }
            _ => (from.lerp(to, 1.0 / 3.0), from.lerp(to, 2.0 / 3.0)),
        };
        let merged = Segment::CubicBezier {
            from,
            ctrl1,
            ctrl2,
            to,
        };
        if node.anchor == 0 {
            segments[count - 1] = merged;
            segments.remove(0);
        } else {
            segments[current] = merged;
            segments.remove(previous);
        }
        if let Ok(updated) = SubPath::new(segments, true) {
            let mut subpaths = path.subpaths().to_vec();
            subpaths[node.subpath] = updated;
            actions::set_shape_geometry(
                state,
                node.shape_id,
                ShapeKind::Path(Path::new(subpaths)),
                Transform::identity(),
            );
        }
    } else if node.anchor == 0 || node.anchor == count {
        segments.remove(if node.anchor == 0 { 0 } else { count - 1 });
        if let Ok(updated) = SubPath::new(segments, false) {
            let mut subpaths = path.subpaths().to_vec();
            subpaths[node.subpath] = updated;
            actions::set_shape_geometry(
                state,
                node.shape_id,
                ShapeKind::Path(Path::new(subpaths)),
                Transform::identity(),
            );
        }
    } else {
        let previous = segments[node.anchor - 1];
        let next = segments[node.anchor];
        let from = previous.start();
        let to = next.end();
        let (ctrl1, ctrl2) = match (as_cubic(previous), as_cubic(next)) {
            (Segment::CubicBezier { ctrl1, .. }, Segment::CubicBezier { ctrl2, .. }) => {
                (ctrl1, ctrl2)
            }
            _ => (from.lerp(to, 1.0 / 3.0), from.lerp(to, 2.0 / 3.0)),
        };
        segments[node.anchor - 1] = Segment::CubicBezier {
            from,
            ctrl1,
            ctrl2,
            to,
        };
        segments.remove(node.anchor);
        if let Ok(updated) = SubPath::new(segments, false) {
            let mut subpaths = path.subpaths().to_vec();
            subpaths[node.subpath] = updated;
            actions::set_shape_geometry(
                state,
                node.shape_id,
                ShapeKind::Path(Path::new(subpaths)),
                Transform::identity(),
            );
        }
    }
    state.selected_node = None;
    state.selected_nodes.clear();
}

fn delete_path_segment(state: &mut AppState, reference: SegmentRef) {
    let Some(shape) = state.document.shape(reference.shape_id) else {
        return;
    };
    let path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(reference.subpath) else {
        return;
    };
    let segments = subpath.segments();
    if reference.segment >= segments.len() {
        return;
    }
    let mut subpaths = path.subpaths().to_vec();
    if subpath.is_closed() {
        let mut remaining = segments[reference.segment + 1..].to_vec();
        remaining.extend_from_slice(&segments[..reference.segment]);
        if remaining.is_empty() {
            subpaths.remove(reference.subpath);
        } else {
            let Ok(open) = SubPath::new(remaining, false) else {
                return;
            };
            subpaths[reference.subpath] = open;
        }
    } else {
        let left = SubPath::new(segments[..reference.segment].to_vec(), false).ok();
        let right = SubPath::new(segments[reference.segment + 1..].to_vec(), false).ok();
        let mut replacements = Vec::new();
        replacements.extend(left);
        replacements.extend(right);
        subpaths.splice(reference.subpath..=reference.subpath, replacements);
    }
    if subpaths.is_empty() {
        actions::delete_shape(state, reference.shape_id);
    } else {
        actions::set_shape_geometry(
            state,
            reference.shape_id,
            ShapeKind::Path(Path::new(subpaths)),
            Transform::identity(),
        );
    }
    state.selected_node = None;
    state.selected_nodes.clear();
    state.selected_segment = None;
    state.selected_segment_point = None;
}

fn align_selected_nodes(state: &mut AppState, horizontal: bool) {
    let mut nodes = state.selected_nodes.clone();
    if let Some(active) = state.selected_node
        && !nodes.contains(&active)
    {
        nodes.push(active);
    }
    if nodes.len() < 2 {
        return;
    }
    let Some(primary) = state.selected_node.or(nodes.first().copied()) else {
        return;
    };
    let Some(shape) = state.document.shape(primary.shape_id) else {
        return;
    };
    let path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(primary.subpath) else {
        return;
    };
    let Some(anchor) = anchor_point(subpath, primary.anchor) else {
        return;
    };
    let shape_ids: HashSet<ShapeId> = nodes.iter().map(|node| node.shape_id).collect();
    for shape_id in shape_ids {
        let Some(shape) = state.document.shape(shape_id) else {
            continue;
        };
        let mut updated = editable_path(&shape.world_path());
        for node in nodes.iter().filter(|node| node.shape_id == shape_id) {
            let Some(current_subpath) = updated.subpaths().get(node.subpath) else {
                continue;
            };
            let Some(current) = anchor_point(current_subpath, node.anchor) else {
                continue;
            };
            let target = if horizontal {
                Point::new(current.x, anchor.y)
            } else {
                Point::new(anchor.x, current.y)
            };
            if let Some(path) = move_path_anchor(
                &updated,
                node.subpath,
                node.anchor,
                Vec2::new(target.x - current.x, target.y - current.y),
            ) {
                updated = path;
            }
        }
        actions::set_shape_geometry(
            state,
            shape_id,
            ShapeKind::Path(updated),
            Transform::identity(),
        );
    }
}

fn anchor_point(subpath: &SubPath, anchor: usize) -> Option<Point> {
    let count = subpath.segments().len();
    if anchor < count {
        Some(subpath.segments()[anchor].start())
    } else if !subpath.is_closed() && anchor == count {
        Some(subpath.end())
    } else {
        None
    }
}

fn nearest_editable_node(state: &AppState, at: Point) -> Option<NodeRef> {
    let tolerance = HANDLE_HIT_PX / state.viewport.zoom();
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let mut closest: Option<(NodeRef, f64)> = None;
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.is_empty() || selected.contains(&shape.id))
    {
        let path = editable_path(&shape.world_path());
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for (anchor, point) in editable_anchors(subpath) {
                let distance = point.distance(at);
                if distance <= tolerance
                    && closest.map_or(true, |(_, closest_distance)| distance < closest_distance)
                {
                    closest = Some((
                        NodeRef {
                            shape_id: shape.id,
                            subpath: subpath_index,
                            anchor,
                        },
                        distance,
                    ));
                }
            }
        }
    }
    closest.map(|(node, _)| node)
}

fn nearest_roundable_node(state: &AppState, at: Point) -> Option<NodeRef> {
    let tolerance = HANDLE_HIT_PX / state.viewport.zoom();
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let mut closest: Option<(NodeRef, f64)> = None;
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id))
    {
        let path = shape.world_path();
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for anchor in roundable_anchors(subpath) {
                let Some(point) = anchor_point(subpath, anchor) else {
                    continue;
                };
                let distance = point.distance(at);
                if distance <= tolerance && closest.map_or(true, |(_, d)| distance < d) {
                    closest = Some((
                        NodeRef {
                            shape_id: shape.id,
                            subpath: subpath_index,
                            anchor,
                        },
                        distance,
                    ));
                }
            }
        }
    }
    closest.map(|(node, _)| node)
}

fn roundable_anchors(subpath: &SubPath) -> Vec<usize> {
    let count = subpath.segments().len();
    let anchors: Box<dyn Iterator<Item = usize>> = if subpath.is_closed() {
        Box::new(0..count)
    } else {
        Box::new(1..count)
    };
    anchors
        .filter(|&anchor| {
            let previous = if anchor == 0 {
                count.checked_sub(1)
            } else {
                Some(anchor - 1)
            };
            let next = (anchor < count).then_some(anchor);
            let Some((previous, next)) = previous.zip(next) else {
                return false;
            };
            if matches!(subpath.segments()[anchor], Segment::Arc { .. }) {
                return matches!(subpath.segments()[previous], Segment::Line { .. })
                    && matches!(subpath.segments()[next], Segment::Line { .. });
            }
            let (
                Segment::Line { from: p0, to: p1 },
                Segment::Line {
                    from: p1_next,
                    to: p2,
                },
            ) = (subpath.segments()[previous], subpath.segments()[next])
            else {
                return false;
            };
            if p1.distance(p1_next) > 1e-6 {
                return false;
            }
            let Some(incoming) = (p1 - p0).normalize() else {
                return false;
            };
            let Some(outgoing) = (p2 - p1_next).normalize() else {
                return false;
            };
            incoming.cross(outgoing).abs() > 1e-4 && incoming.dot(outgoing) > -0.9999
        })
        .collect()
}

fn selected_node_point(state: &AppState, node: NodeRef) -> Option<Point> {
    let shape = state.document.shape(node.shape_id)?;
    let path = editable_path(&shape.world_path());
    let subpath = path.subpaths().get(node.subpath)?;
    anchor_point(subpath, node.anchor)
}

fn node_control_points(
    path: &Path,
    node: NodeRef,
) -> Option<(Point, Option<Point>, Option<Point>)> {
    let subpath = path.subpaths().get(node.subpath)?;
    let segments = subpath.segments();
    let count = segments.len();
    if count == 0 {
        return None;
    }
    let anchor = anchor_point(subpath, node.anchor)?;
    let current = (node.anchor < count).then_some(node.anchor);
    let previous = if node.anchor > 0 {
        Some(node.anchor - 1)
    } else if subpath.is_closed() {
        Some(count - 1)
    } else {
        None
    };
    let incoming = previous.and_then(|index| match segments[index] {
        Segment::CubicBezier { ctrl2, .. } => Some(ctrl2),
        _ => None,
    });
    let outgoing = current.and_then(|index| match segments[index] {
        Segment::CubicBezier { ctrl1, .. } => Some(ctrl1),
        _ => None,
    });
    Some((anchor, incoming, outgoing))
}

fn node_is_smooth(anchor: Point, incoming: Option<Point>, outgoing: Option<Point>) -> bool {
    let (Some(incoming), Some(outgoing)) = (incoming, outgoing) else {
        return false;
    };
    let a = Vec2::new(anchor.x - incoming.x, anchor.y - incoming.y);
    let b = Vec2::new(outgoing.x - anchor.x, outgoing.y - anchor.y);
    let lengths = a.x.hypot(a.y) * b.x.hypot(b.y);
    lengths > 1e-12 && cross(a, b).abs() <= lengths * 1e-4 && a.x * b.x + a.y * b.y > 0.0
}

fn move_path_control(
    path: &Path,
    node: NodeRef,
    side: NodeHandleSide,
    target: Point,
    opposite_length: Option<f64>,
    linked: bool,
) -> Option<Path> {
    let mut subpaths = path.subpaths().to_vec();
    let subpath = subpaths.get_mut(node.subpath)?;
    let (anchor, _, _) = node_control_points(path, node)?;
    let mut segments = subpath.segments().to_vec();
    let count = segments.len();
    let current = (node.anchor < count).then_some(node.anchor);
    let previous = if node.anchor > 0 {
        Some(node.anchor - 1)
    } else if subpath.is_closed() {
        Some(count - 1)
    } else {
        None
    };
    match side {
        NodeHandleSide::Incoming => {
            let index = previous?;
            let Segment::CubicBezier { ctrl2, .. } = &mut segments[index] else {
                return None;
            };
            *ctrl2 = target;
        }
        NodeHandleSide::Outgoing => {
            let index = current?;
            let Segment::CubicBezier { ctrl1, .. } = &mut segments[index] else {
                return None;
            };
            *ctrl1 = target;
        }
    }
    if linked && let Some(length) = opposite_length {
        let vector = Vec2::new(target.x - anchor.x, target.y - anchor.y);
        let magnitude = vector.x.hypot(vector.y);
        let opposite = if magnitude > 1e-12 {
            Point::new(
                anchor.x - vector.x / magnitude * length,
                anchor.y - vector.y / magnitude * length,
            )
        } else {
            anchor
        };
        match side {
            NodeHandleSide::Incoming => {
                if let Some(index) = current
                    && let Segment::CubicBezier { ctrl1, .. } = &mut segments[index]
                {
                    *ctrl1 = opposite;
                }
            }
            NodeHandleSide::Outgoing => {
                if let Some(index) = previous
                    && let Segment::CubicBezier { ctrl2, .. } = &mut segments[index]
                {
                    *ctrl2 = opposite;
                }
            }
        }
    }
    *subpath = SubPath::new(segments, subpath.is_closed()).ok()?;
    Some(Path::new(subpaths))
}

fn nearest_node_control_handle(
    state: &AppState,
    node: NodeRef,
    at: Point,
) -> Option<(NodeHandleSide, Point, Option<Point>, bool)> {
    let shape = state.document.shape(node.shape_id)?;
    let path = editable_path(&shape.world_path());
    let (anchor, incoming, outgoing) = node_control_points(&path, node)?;
    let candidates = [
        (NodeHandleSide::Incoming, incoming, outgoing),
        (NodeHandleSide::Outgoing, outgoing, incoming),
    ];
    let tolerance = HANDLE_HIT_PX / state.viewport.zoom();
    candidates
        .into_iter()
        .filter_map(|(side, point, opposite)| {
            let point = point?;
            let distance = point.distance(at);
            (distance <= tolerance && distance > 1e-9).then_some((
                side,
                point,
                opposite,
                node_is_smooth(anchor, incoming, outgoing),
                distance,
            ))
        })
        .min_by(|a, b| a.4.total_cmp(&b.4))
        .map(|(side, point, opposite, smooth, _)| (side, point, opposite, smooth))
}

fn editable_anchors(subpath: &SubPath) -> Vec<(usize, Point)> {
    let segments = subpath.segments();
    let mut anchors = Vec::new();
    let count = if subpath.is_closed() {
        segments.len()
    } else {
        segments.len() + 1
    };
    for anchor in 0..count {
        let current = if anchor < segments.len() {
            Some(anchor)
        } else {
            None
        };
        let previous = if anchor > 0 {
            Some(anchor - 1)
        } else if subpath.is_closed() {
            Some(segments.len() - 1)
        } else {
            None
        };
        let editable = current.map_or(true, |i| !matches!(segments[i], Segment::Arc { .. }))
            && previous.map_or(true, |i| !matches!(segments[i], Segment::Arc { .. }));
        if editable {
            let point = current
                .map(|i| segments[i].start())
                .or_else(|| previous.map(|i| segments[i].end()));
            if let Some(point) = point {
                anchors.push((anchor, point));
            }
        }
    }
    anchors
}

/// Converts elliptical arcs to quarter-turn-or-smaller cubic Béziers so their
/// endpoints can be edited like other path nodes.
fn editable_path(path: &Path) -> Path {
    let subpaths = path
        .subpaths()
        .iter()
        .map(|subpath| {
            let segments = subpath
                .segments()
                .iter()
                .flat_map(|segment| match *segment {
                    Segment::Arc {
                        center,
                        radii,
                        x_rotation,
                        start_angle,
                        sweep_angle,
                    } => arc_as_cubics(center, radii, x_rotation, start_angle, sweep_angle),
                    other => vec![other],
                })
                .collect();
            SubPath::new(segments, subpath.is_closed()).unwrap_or_else(|_| subpath.clone())
        })
        .collect();
    Path::new(subpaths)
}

fn arc_as_cubics(
    center: Point,
    radii: Vec2,
    x_rotation: f64,
    start_angle: f64,
    sweep_angle: f64,
) -> Vec<Segment> {
    let quarter_turn = std::f64::consts::FRAC_PI_2;
    let piece_count = (sweep_angle.abs() / quarter_turn).ceil().max(1.0) as usize;
    let step = sweep_angle / piece_count as f64;
    let (cos_rotation, sin_rotation) = (x_rotation.cos(), x_rotation.sin());
    let point_at = |angle: f64| {
        let (cos_angle, sin_angle) = (angle.cos(), angle.sin());
        Point::new(
            center.x + cos_rotation * radii.x * cos_angle - sin_rotation * radii.y * sin_angle,
            center.y + sin_rotation * radii.x * cos_angle + cos_rotation * radii.y * sin_angle,
        )
    };
    let derivative_at = |angle: f64| {
        let (cos_angle, sin_angle) = (angle.cos(), angle.sin());
        Vec2::new(
            -cos_rotation * radii.x * sin_angle - sin_rotation * radii.y * cos_angle,
            -sin_rotation * radii.x * sin_angle + cos_rotation * radii.y * cos_angle,
        )
    };
    (0..piece_count)
        .map(|index| {
            let angle0 = start_angle + step * index as f64;
            let angle1 = angle0 + step;
            let from = point_at(angle0);
            let to = point_at(angle1);
            let scale = 4.0 / 3.0 * (step / 4.0).tan();
            let tangent0 = derivative_at(angle0);
            let tangent1 = derivative_at(angle1);
            Segment::CubicBezier {
                from,
                ctrl1: Point::new(from.x + tangent0.x * scale, from.y + tangent0.y * scale),
                ctrl2: Point::new(to.x - tangent1.x * scale, to.y - tangent1.y * scale),
                to,
            }
        })
        .collect()
}

fn finish_drag(state: &mut AppState, end: Point, shift: bool) {
    let interaction = std::mem::take(&mut state.interaction);
    match interaction {
        Interaction::MoveGuide { index, start } => {
            if let Some(guide) = state.guides.get_mut(index).filter(|guide| !guide.locked) {
                guide.position_mm += if guide.vertical {
                    end.x - start.x
                } else {
                    end.y - start.y
                };
                state.page_revision += 1;
            }
        }
        Interaction::DrawShape {
            tool,
            start,
            from_center,
        } => {
            if tool == CanvasTool::Line {
                let _ = (start, end, shift);
            } else {
                let bounds = shape_bounds(start, end, shift, from_center);
                if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
                    return;
                }
                let (kind, transform) = match tool {
                    CanvasTool::Rectangle => (
                        RectShape::new(
                            bounds.width(),
                            bounds.height(),
                            state
                                .shape_corner_radius_mm
                                .min(bounds.width().min(bounds.height()) / 2.0),
                        )
                        .map(ShapeKind::Rect),
                        Transform::translate(bounds.min.x, bounds.min.y),
                    ),
                    CanvasTool::Ellipse => (
                        EllipseShape::new(bounds.width() / 2.0, bounds.height() / 2.0)
                            .map(ShapeKind::Ellipse),
                        Transform::translate(bounds.center().x, bounds.center().y),
                    ),
                    CanvasTool::Triangle
                    | CanvasTool::Pentagon
                    | CanvasTool::Polygon
                    | CanvasTool::Octagon => {
                        let sides = match tool {
                            CanvasTool::Triangle => 3,
                            CanvasTool::Pentagon => 5,
                            CanvasTool::Octagon => 8,
                            _ => state.polygon_sides,
                        };
                        (
                            regular_polygon(bounds, sides, false).map(ShapeKind::Polygon),
                            Transform::identity(),
                        )
                    }
                    CanvasTool::Star => {
                        let path = primary_star_path(
                            bounds,
                            state.star_points,
                            state.star_ratio,
                            state.star_ratio2,
                            state.star_bulge,
                            false,
                        );
                        (Ok(ShapeKind::Path(path)), Transform::identity())
                    }
                    CanvasTool::DualStar => {
                        let path = primary_star_path(
                            bounds,
                            state.star_points,
                            state.star_ratio,
                            state.star_ratio2,
                            state.star_bulge,
                            true,
                        );
                        (Ok(ShapeKind::Path(path)), Transform::identity())
                    }
                    CanvasTool::Select
                    | CanvasTool::EditNodes
                    | CanvasTool::Line
                    | CanvasTool::Text
                    | CanvasTool::RoundCorners
                    | CanvasTool::Measure
                    | CanvasTool::Trim
                    | CanvasTool::TwoPointTransform
                    | CanvasTool::WarpDeform => return,
                };
                match kind {
                    Ok(kind) => {
                        let before = state.document.shapes().len();
                        actions::create_shape(state, kind, transform);
                        if state.document.shapes().len() > before
                            && let Some(id) = state.selection.first().copied()
                        {
                            let local_bounds = match tool {
                                CanvasTool::Rectangle => Rect::new(
                                    Point::ORIGIN,
                                    Point::new(bounds.width(), bounds.height()),
                                ),
                                CanvasTool::Ellipse => Rect::new(
                                    Point::new(-bounds.width() / 2.0, -bounds.height() / 2.0),
                                    Point::new(bounds.width() / 2.0, bounds.height() / 2.0),
                                ),
                                _ => bounds,
                            };
                            state.primary_shapes.insert(
                                id,
                                crate::state::PrimaryShapeParams {
                                    tool,
                                    local_bounds,
                                    sides: if tool == CanvasTool::Polygon {
                                        state.polygon_sides
                                    } else {
                                        match tool {
                                            CanvasTool::Triangle => 3,
                                            CanvasTool::Pentagon => 5,
                                            CanvasTool::Octagon => 8,
                                            _ => state.polygon_sides,
                                        }
                                    },
                                    points: state.star_points,
                                    ratio: state.star_ratio,
                                    ratio2: state.star_ratio2,
                                    bulge: state.star_bulge,
                                    corner_radius_mm: state.shape_corner_radius_mm,
                                },
                            );
                        }
                    }
                    Err(err) => state.set_status(
                        crate::state::StatusLevel::Error,
                        format!("Could not create shape: {err}"),
                    ),
                }
            }
        }
        Interaction::MoveNode { node, start } => {
            let delta = move_delta(start, end);
            if !delta.is_identity() {
                let nodes = if state.selected_nodes.contains(&node) {
                    state.selected_nodes.clone()
                } else {
                    vec![node]
                };
                let shape_ids: HashSet<ShapeId> = nodes.iter().map(|node| node.shape_id).collect();
                for shape_id in shape_ids {
                    if let Some(shape) = state.document.shape(shape_id) {
                        let mut path = editable_path(&shape.world_path());
                        for selected in nodes
                            .iter()
                            .filter(|selected| selected.shape_id == shape_id)
                        {
                            if let Some(updated) = move_path_anchor(
                                &path,
                                selected.subpath,
                                selected.anchor,
                                Vec2::new(delta.e, delta.f),
                            ) {
                                path = updated;
                            }
                        }
                        actions::set_shape_geometry(
                            state,
                            shape_id,
                            ShapeKind::Path(path),
                            Transform::identity(),
                        );
                    }
                }
            }
            state.selected_node = Some(node);
        }
        Interaction::MoveNodeHandle {
            handle,
            pointer_offset,
            opposite_length,
            smooth,
        } => {
            let target = Point::new(end.x + pointer_offset.x, end.y + pointer_offset.y);
            if let Some(shape) = state.document.shape(handle.node.shape_id) {
                let path = editable_path(&shape.world_path());
                if let Some(path) = move_path_control(
                    &path,
                    handle.node,
                    handle.side,
                    target,
                    opposite_length,
                    smooth,
                ) {
                    actions::set_shape_geometry(
                        state,
                        handle.node.shape_id,
                        ShapeKind::Path(path),
                        Transform::identity(),
                    );
                }
            }
            state.selected_node = Some(handle.node);
        }
        Interaction::Marquee { start } => {
            let mode = marquee_mode(start, end);
            let found = shapes_in_rect(&state.document, Rect::new(start, end), mode);
            let found = expand_group_selection(state, found);
            if shift {
                add_unique(&mut state.selection, found);
            } else {
                state.selection = found;
            }
        }
        Interaction::NodeMarquee { start, additive } => {
            let bounds = Rect::new(start, end);
            let mut found = Vec::new();
            for shape_id in &state.selection {
                let Some(shape) = state.document.shape(*shape_id) else {
                    continue;
                };
                let path = editable_path(&shape.world_path());
                for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
                    for (anchor, point) in editable_anchors(subpath) {
                        if bounds.contains_point(point) {
                            found.push(NodeRef {
                                shape_id: *shape_id,
                                subpath: subpath_index,
                                anchor,
                            });
                        }
                    }
                }
            }
            if additive {
                for node in found {
                    if !state.selected_nodes.contains(&node) {
                        state.selected_nodes.push(node);
                    }
                }
            } else {
                state.selected_nodes = found;
            }
            state.selected_node = state.selected_nodes.last().copied();
            state.selected_segment = None;
            state.selected_segment_point = None;
        }
        _ => {
            if let Some(delta) = drag_delta(&interaction, end, shift) {
                actions::transform_selection(state, delta, false);
            }
        }
    }
}

fn finish_line(state: &mut AppState, closed: bool) {
    let nodes = std::mem::take(&mut state.line_nodes);
    let min_nodes = if closed { 3 } else { 2 };
    if nodes.len() < min_nodes {
        return;
    }
    if let Some(path) = build_line_path(&nodes, closed) {
        if closed || !auto_join_line_to_open_paths(state, &path, &nodes) {
            actions::create_shape(state, ShapeKind::Path(path), Transform::identity());
        }
    } else {
        state.set_status(
            crate::state::StatusLevel::Error,
            "Could not create line: invalid path geometry",
        );
    }
}

fn push_line_node(
    state: &mut AppState,
    point: Point,
    smooth: bool,
    tangent: Option<Vec2>,
    join_allowed: bool,
) {
    state.line_nodes.push(LineNode {
        point,
        smooth,
        tangent,
        join_allowed,
    });
}

fn auto_join_line_to_open_paths(
    state: &mut AppState,
    line_path: &Path,
    nodes: &[LineNode],
) -> bool {
    let Some(line_subpath) = line_path.subpaths().first() else {
        return false;
    };
    let mut endpoints = Vec::new();
    if nodes.first().is_some_and(|node| node.join_allowed) {
        endpoints.extend(open_path_endpoints_at(state, line_subpath.start()));
    }
    if nodes.last().is_some_and(|node| node.join_allowed) {
        endpoints.extend(open_path_endpoints_at(state, line_subpath.end()));
    }
    let mut seen = HashSet::new();
    endpoints.retain(|endpoint| seen.insert(*endpoint));
    if endpoints.is_empty() {
        return false;
    }

    // Keep the path attached at the newly drawn path's start when both ends
    // connect. SetShapeGeometry preserves that shape's layer and identity.
    let keeper = endpoints[0].shape_id;
    let Some(keeper_layer) = state.document.shape(keeper).map(|shape| shape.layer_id) else {
        return false;
    };
    let mut segments = line_subpath.segments().to_vec();
    let mut joined_subpaths = HashSet::new();
    let mut consumed_shapes = HashSet::new();
    for endpoint in endpoints {
        let Some(shape) = state.document.shape(endpoint.shape_id) else {
            continue;
        };
        let source_path = shape.world_path();
        let Some(source) = source_path.subpaths().get(endpoint.subpath) else {
            continue;
        };
        if source.is_closed() || joined_subpaths.contains(&(endpoint.shape_id, endpoint.subpath)) {
            continue;
        }
        let connection = if endpoint.at_start {
            source.start()
        } else {
            source.end()
        };
        let current_start = segments.first().map(Segment::start);
        let current_end = segments.last().map(Segment::end);
        let tolerance = 1e-5;
        if current_start.is_some_and(|start| start.distance(connection) <= tolerance) {
            let mut source_segments = source.segments().to_vec();
            if endpoint.at_start {
                source_segments = reverse_segments(&source_segments);
            }
            source_segments.extend(segments);
            segments = source_segments;
            joined_subpaths.insert((endpoint.shape_id, endpoint.subpath));
            consumed_shapes.insert(endpoint.shape_id);
        } else if current_end.is_some_and(|end| end.distance(connection) <= tolerance) {
            let mut source_segments = source.segments().to_vec();
            if !endpoint.at_start {
                source_segments = reverse_segments(&source_segments);
            }
            segments.extend(source_segments);
            joined_subpaths.insert((endpoint.shape_id, endpoint.subpath));
            consumed_shapes.insert(endpoint.shape_id);
        }
    }
    if consumed_shapes.is_empty() {
        return false;
    }

    let closed = segments
        .first()
        .zip(segments.last())
        .is_some_and(|(first, last)| first.start().distance(last.end()) <= 1e-5);
    let Ok(joined) = SubPath::new(segments, closed) else {
        return false;
    };
    let mut subpaths = vec![joined];
    for shape_id in &consumed_shapes {
        let Some(shape) = state.document.shape(*shape_id) else {
            continue;
        };
        for (index, subpath) in shape.world_path().subpaths().iter().enumerate() {
            if !joined_subpaths.contains(&(*shape_id, index)) {
                subpaths.push(subpath.clone());
            }
        }
    }
    let mut source_ids: Vec<ShapeId> = consumed_shapes.into_iter().collect();
    source_ids.sort_unstable();
    let delete_ids: Vec<ShapeId> = source_ids
        .iter()
        .copied()
        .filter(|id| *id != keeper)
        .collect();
    let mut commands = vec![pf_core::Command::SetShapeGeometry {
        id: keeper,
        kind: ShapeKind::Path(Path::new(subpaths)),
        transform: Transform::identity(),
    }];
    if !delete_ids.is_empty() {
        commands.push(pf_core::Command::DeleteShapes(delete_ids.clone()));
    }
    let revision = state.history.revision();
    actions::apply(
        state,
        pf_core::Command::Batch {
            label: "Join paths",
            commands,
        },
    );
    if state.history.revision() != revision {
        state.selection = vec![keeper];
        state.selected_layer = Some(keeper_layer);
        state.set_status(StatusLevel::Info, "Paths joined");
        true
    } else {
        false
    }
}

fn open_path_endpoints_at(state: &AppState, point: Point) -> Vec<JoinEndpoint> {
    let mut endpoints = Vec::new();
    for shape in state.document.shapes() {
        if state.document.is_grouped_shape(shape.id) {
            continue;
        }
        // Joining replaces source geometry with a plain path. Keep objects
        // with separate primitive or editable-text metadata intact.
        if state.primary_shapes.contains_key(&shape.id)
            || state.text_objects.contains_key(&shape.id)
        {
            continue;
        }
        let path = shape.world_path();
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            if subpath.is_closed() {
                continue;
            }
            if subpath.start().distance(point) <= 1e-5 {
                endpoints.push(JoinEndpoint {
                    shape_id: shape.id,
                    subpath: subpath_index,
                    at_start: true,
                });
            }
            if subpath.end().distance(point) <= 1e-5 {
                endpoints.push(JoinEndpoint {
                    shape_id: shape.id,
                    subpath: subpath_index,
                    at_start: false,
                });
            }
        }
    }
    endpoints
}

fn reverse_segments(segments: &[Segment]) -> Vec<Segment> {
    segments
        .iter()
        .rev()
        .map(|segment| match *segment {
            Segment::Line { from, to } => Segment::Line { from: to, to: from },
            Segment::QuadBezier { from, ctrl, to } => Segment::QuadBezier {
                from: to,
                ctrl,
                to: from,
            },
            Segment::CubicBezier {
                from,
                ctrl1,
                ctrl2,
                to,
            } => Segment::CubicBezier {
                from: to,
                ctrl1: ctrl2,
                ctrl2: ctrl1,
                to: from,
            },
            Segment::Arc {
                center,
                radii,
                x_rotation,
                start_angle,
                sweep_angle,
            } => Segment::Arc {
                center,
                radii,
                x_rotation,
                start_angle: start_angle + sweep_angle,
                sweep_angle: -sweep_angle,
            },
        })
        .collect()
}

fn build_line_path(nodes: &[LineNode], closed: bool) -> Option<Path> {
    let min_nodes = if closed { 3 } else { 2 };
    if nodes.len() < min_nodes {
        return None;
    }
    let tangents: Vec<Option<Vec2>> = (0..nodes.len())
        .map(|index| line_node_tangent(nodes, index, closed))
        .collect();
    let segment_count = if closed { nodes.len() } else { nodes.len() - 1 };
    let segments = (0..segment_count)
        .map(|index| {
            let next = (index + 1) % nodes.len();
            let from = nodes[index].point;
            let to = nodes[next].point;
            match (tangents[index], tangents[next]) {
                (None, None) => Segment::Line { from, to },
                (outgoing, incoming) => {
                    let outgoing = outgoing.unwrap_or(Vec2::ZERO);
                    let incoming = incoming.unwrap_or(Vec2::ZERO);
                    Segment::CubicBezier {
                        from,
                        ctrl1: Point::new(from.x + outgoing.x, from.y + outgoing.y),
                        ctrl2: Point::new(to.x - incoming.x, to.y - incoming.y),
                        to,
                    }
                }
            }
        })
        .collect();
    let subpath = SubPath::new(segments, closed).ok()?;
    Some(Path::new(vec![subpath]))
}

fn line_node_tangent(nodes: &[LineNode], index: usize, closed: bool) -> Option<Vec2> {
    let node = *nodes.get(index)?;
    if let Some(tangent) = node.tangent {
        return Some(tangent);
    }
    if !node.smooth {
        return None;
    }
    let previous = if index > 0 {
        nodes.get(index - 1).map(|node| node.point)
    } else if closed {
        nodes.last().map(|node| node.point)
    } else {
        None
    };
    let next = if index + 1 < nodes.len() {
        nodes.get(index + 1).map(|node| node.point)
    } else if closed {
        nodes.first().map(|node| node.point)
    } else {
        None
    };
    let (direction, length) = match (previous, next) {
        (Some(previous), Some(next)) => {
            let incoming = node.point.distance(previous);
            let outgoing = node.point.distance(next);
            (
                Vec2::new(next.x - previous.x, next.y - previous.y),
                incoming.min(outgoing) / 3.0,
            )
        }
        (Some(previous), None) => {
            let length = node.point.distance(previous) / 3.0;
            (
                Vec2::new(node.point.x - previous.x, node.point.y - previous.y),
                length,
            )
        }
        (None, Some(next)) => {
            let length = node.point.distance(next) / 3.0;
            (
                Vec2::new(next.x - node.point.x, next.y - node.point.y),
                length,
            )
        }
        (None, None) => return None,
    };
    let magnitude = direction.length();
    if magnitude <= f64::EPSILON || length <= f64::EPSILON {
        return None;
    }
    Some(Vec2::new(
        direction.x / magnitude * length,
        direction.y / magnitude * length,
    ))
}

fn should_close_line(state: &AppState, pointer: Point) -> bool {
    if state.line_nodes.len() < 3 {
        return false;
    }
    let start = state.line_nodes[0].point;
    state
        .viewport
        .to_screen(start)
        .distance(state.viewport.to_screen(pointer))
        <= LINE_CLOSE_SNAP_PX
}

fn active_line_measurement(
    state: &AppState,
    pointer: Option<Point>,
    constrain: bool,
    alt: bool,
    command: bool,
) -> Option<LineMeasurement> {
    if state.canvas_tool != CanvasTool::Line {
        return None;
    }
    let previous = state.line_nodes.last()?.point;
    let endpoint = match state.interaction {
        Interaction::DrawLineHandle { start, .. } => start,
        _ => {
            let pointer = pointer?;
            if should_close_line(state, pointer) {
                state.line_nodes.first()?.point
            } else {
                let constrained = constrain_line(previous, pointer, constrain);
                find_line_snap_target(state, constrained, alt, command)
                    .map_or(constrained, |target| target.point)
            }
        }
    };
    let dx = endpoint.x - previous.x;
    let dy = endpoint.y - previous.y;
    let length = dx.hypot(dy);
    (length > f64::EPSILON).then_some(LineMeasurement {
        dx,
        dy,
        length,
        angle_degrees: dy.atan2(dx).to_degrees(),
    })
}

fn find_line_snap_target(
    state: &AppState,
    pointer: Point,
    alt: bool,
    command: bool,
) -> Option<SnapTarget> {
    let objects_enabled = state.object_snapping_enabled ^ command;
    let grid_enabled = state.grid_snapping_enabled ^ command;
    if !objects_enabled && !grid_enabled {
        return None;
    }
    let zoom = state.viewport.zoom().max(1e-9);
    let range_px = state.snap_distance_px.max(1.0) * if alt { 3.0 } else { 1.0 };
    let range_mm = range_px / zoom;
    let mut best: Option<(SnapTarget, f64)> = None;
    let mut edges = Vec::new();

    if objects_enabled {
        for shape in state.display.shapes() {
            if matches!(state.interaction, Interaction::Move { .. })
                && state.selection.contains(&shape.id)
            {
                continue;
            }
            for subpath in shape.path.subpaths() {
                let segments = subpath.segments();
                for segment in segments {
                    consider_snap_target(
                        state,
                        pointer,
                        SnapTarget {
                            point: segment.start(),
                            kind: SnapKind::Node,
                        },
                        range_px,
                        &mut best,
                    );
                    consider_snap_target(
                        state,
                        pointer,
                        SnapTarget {
                            point: segment.point_at(0.5),
                            kind: SnapKind::Midpoint,
                        },
                        range_px,
                        &mut best,
                    );
                }
                if !subpath.is_closed()
                    && let Some(last) = segments.last()
                {
                    consider_snap_target(
                        state,
                        pointer,
                        SnapTarget {
                            point: last.end(),
                            kind: SnapKind::Node,
                        },
                        range_px,
                        &mut best,
                    );
                }
            }
            consider_snap_target(
                state,
                pointer,
                SnapTarget {
                    point: shape.bounds.center(),
                    kind: SnapKind::Center,
                },
                range_px,
                &mut best,
            );
            for polyline in &shape.polylines {
                edges.extend(polyline.points.windows(2).filter_map(|pair| {
                    (pair[0].distance(pair[1]) > f64::EPSILON).then_some((pair[0], pair[1]))
                }));
                if polyline.closed
                    && let (Some(first), Some(last)) =
                        (polyline.points.first(), polyline.points.last())
                    && first.distance(*last) > f64::EPSILON
                {
                    edges.push((*last, *first));
                }
            }
        }

        for &(start, end) in &edges {
            consider_snap_target(
                state,
                pointer,
                SnapTarget {
                    point: closest_point_on_segment(pointer, start, end),
                    kind: SnapKind::Line,
                },
                range_px,
                &mut best,
            );
        }

        let local_edges: Vec<(Point, Point)> = edges
            .into_iter()
            .filter(|(start, end)| {
                let min_x = start.x.min(end.x);
                let max_x = start.x.max(end.x);
                let min_y = start.y.min(end.y);
                let max_y = start.y.max(end.y);
                pointer.x + range_mm >= min_x
                    && pointer.x - range_mm <= max_x
                    && pointer.y + range_mm >= min_y
                    && pointer.y - range_mm <= max_y
            })
            .collect();
        for first in 0..local_edges.len() {
            for second in first + 1..local_edges.len() {
                if let Some(point) = segment_intersection(
                    local_edges[first].0,
                    local_edges[first].1,
                    local_edges[second].0,
                    local_edges[second].1,
                ) {
                    consider_snap_target(
                        state,
                        pointer,
                        SnapTarget {
                            point,
                            kind: SnapKind::Intersection,
                        },
                        range_px,
                        &mut best,
                    );
                }
            }
        }
    }

    if grid_enabled {
        let spacing = state.grid_snap_spacing_mm.max(0.1);
        consider_snap_target(
            state,
            pointer,
            SnapTarget {
                point: Point::new(
                    (pointer.x / spacing).round() * spacing,
                    (pointer.y / spacing).round() * spacing,
                ),
                kind: SnapKind::Grid,
            },
            range_px,
            &mut best,
        );
    }
    best.map(|(target, _)| target)
}

fn consider_snap_target(
    state: &AppState,
    pointer: Point,
    candidate: SnapTarget,
    range_px: f64,
    best: &mut Option<(SnapTarget, f64)>,
) {
    let distance = state
        .viewport
        .to_screen(pointer)
        .distance(state.viewport.to_screen(candidate.point));
    if distance > range_px {
        return;
    }
    let priority = |kind| match kind {
        SnapKind::Node => 0,
        SnapKind::Midpoint => 1,
        SnapKind::Center => 2,
        SnapKind::Intersection => 3,
        SnapKind::Line => 4,
        SnapKind::Grid => 5,
    };
    if best.is_none_or(|(existing, existing_distance)| {
        distance < existing_distance - 0.25
            || ((distance - existing_distance).abs() <= 0.25
                && priority(candidate.kind) < priority(existing.kind))
    }) {
        *best = Some((candidate, distance));
    }
}

fn snap_selection_drag(
    state: &AppState,
    start: Point,
    pointer: Point,
    alt: bool,
    command: bool,
) -> Point {
    let Some(bounds) = selection_bounds(&state.document, &state.selection) else {
        return pointer;
    };
    let delta = pointer - start;
    let anchors = [
        bounds.min,
        Point::new(bounds.center().x, bounds.min.y),
        Point::new(bounds.max.x, bounds.min.y),
        Point::new(bounds.min.x, bounds.center().y),
        bounds.center(),
        Point::new(bounds.max.x, bounds.center().y),
        Point::new(bounds.min.x, bounds.max.y),
        Point::new(bounds.center().x, bounds.max.y),
        bounds.max,
    ];
    let enabled = state.object_snapping_enabled ^ command || state.grid_snapping_enabled ^ command;
    if !enabled && state.guides.is_empty() {
        return pointer;
    }
    let range = state.snap_distance_px.max(1.0) * if alt { 3.0 } else { 1.0 };
    let mut best: Option<(Vec2, f64)> = None;
    for anchor in anchors {
        let moved = anchor + delta;
        if let Some(target) = find_line_snap_target(state, moved, alt, command) {
            let correction = target.point - moved;
            let distance_px = (correction.x.hypot(correction.y)) * state.viewport.zoom();
            if best.is_none_or(|(_, d)| distance_px < d) {
                best = Some((correction, distance_px));
            }
        }
        for guide in &state.guides {
            let difference = if guide.vertical {
                guide.position_mm - moved.x
            } else {
                guide.position_mm - moved.y
            };
            let distance_px = difference.abs() * state.viewport.zoom();
            if distance_px <= range && best.is_none_or(|(_, d)| distance_px < d) {
                best = Some((
                    if guide.vertical {
                        Vec2::new(difference, 0.0)
                    } else {
                        Vec2::new(0.0, difference)
                    },
                    distance_px,
                ));
            }
        }
    }
    best.map_or(pointer, |(correction, _)| {
        Point::new(pointer.x + correction.x, pointer.y + correction.y)
    })
}

fn closest_point_on_segment(point: Point, start: Point, end: Point) -> Point {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared <= f64::EPSILON {
        return start;
    }
    let t =
        (((point.x - start.x) * dx + (point.y - start.y) * dy) / length_squared).clamp(0.0, 1.0);
    Point::new(start.x + dx * t, start.y + dy * t)
}

fn segment_intersection(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let r = Vec2::new(b.x - a.x, b.y - a.y);
    let s = Vec2::new(d.x - c.x, d.y - c.y);
    let denominator = r.x * s.y - r.y * s.x;
    if denominator.abs() <= 1e-12 {
        return None;
    }
    let c_minus_a = Vec2::new(c.x - a.x, c.y - a.y);
    let t = (c_minus_a.x * s.y - c_minus_a.y * s.x) / denominator;
    let u = (c_minus_a.x * r.y - c_minus_a.y * r.x) / denominator;
    if !(-1e-9..=1.0 + 1e-9).contains(&t) || !(-1e-9..=1.0 + 1e-9).contains(&u) {
        return None;
    }
    Some(Point::new(a.x + t * r.x, a.y + t * r.y))
}

fn draw_snap_marker(painter: &Painter, state: &AppState, target: SnapTarget) {
    let center = to_pos(state.viewport.to_screen(target.point));
    let color = Color32::from_rgb(0, 170, 90);
    let stroke = Stroke::new(1.7, color);
    match target.kind {
        SnapKind::Node => {
            painter.circle_filled(center, 5.0, Color32::WHITE);
            painter.circle_stroke(center, 5.0, stroke);
        }
        SnapKind::Midpoint => {
            painter.rect_filled(
                egui::Rect::from_center_size(center, egui::vec2(8.0, 8.0)),
                0.0,
                Color32::WHITE,
            );
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(8.0, 8.0)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        SnapKind::Center => {
            painter.line_segment(
                [
                    center + egui::vec2(-6.0, 0.0),
                    center + egui::vec2(6.0, 0.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + egui::vec2(0.0, -6.0),
                    center + egui::vec2(0.0, 6.0),
                ],
                stroke,
            );
        }
        SnapKind::Intersection => {
            let diamond = vec![
                center + egui::vec2(0.0, -6.0),
                center + egui::vec2(6.0, 0.0),
                center + egui::vec2(0.0, 6.0),
                center + egui::vec2(-6.0, 0.0),
            ];
            painter.add(egui::Shape::closed_line(diamond, stroke));
        }
        SnapKind::Line => {
            painter.circle_filled(center, 3.0, color);
            painter.circle_stroke(center, 5.5, stroke);
        }
        SnapKind::Grid => {
            let diamond = vec![
                center + egui::vec2(0.0, -4.0),
                center + egui::vec2(4.0, 0.0),
                center + egui::vec2(0.0, 4.0),
                center + egui::vec2(-4.0, 0.0),
            ];
            painter.add(egui::Shape::convex_polygon(diamond, color, stroke));
        }
    }
}

fn alignment_coordinates(state: &AppState, pointer: Point) -> (Option<f64>, Option<f64>) {
    let tolerance = 6.0 / state.viewport.zoom().max(1e-9);
    let mut best_x: Option<(f64, f64)> = None;
    let mut best_y: Option<(f64, f64)> = None;
    let mut consider_x = |coordinate: f64| {
        let dx = (coordinate - pointer.x).abs();
        if dx <= tolerance && best_x.is_none_or(|(_, best)| dx < best) {
            best_x = Some((coordinate, dx));
        }
    };
    let mut consider_y = |coordinate: f64| {
        let dy = (coordinate - pointer.y).abs();
        if dy <= tolerance && best_y.is_none_or(|(_, best)| dy < best) {
            best_y = Some((coordinate, dy));
        }
    };
    for shape in state.display.shapes() {
        if matches!(state.interaction, Interaction::Move { .. })
            && state.selection.contains(&shape.id)
        {
            continue;
        }
        let bounds = shape.bounds;
        for x in [bounds.min.x, bounds.center().x, bounds.max.x] {
            consider_x(x);
        }
        for y in [bounds.min.y, bounds.center().y, bounds.max.y] {
            consider_y(y);
        }
        for subpath in shape.path.subpaths() {
            for segment in subpath.segments() {
                let start = segment.start();
                let midpoint = segment.point_at(0.5);
                consider_x(start.x);
                consider_y(start.y);
                consider_x(midpoint.x);
                consider_y(midpoint.y);
            }
            if !subpath.is_closed()
                && let Some(last) = subpath.segments().last()
            {
                let end = last.end();
                consider_x(end.x);
                consider_y(end.y);
            }
        }
    }
    (
        best_x.map(|(coordinate, _)| coordinate),
        best_y.map(|(coordinate, _)| coordinate),
    )
}

fn draw_alignment_guides(painter: &Painter, state: &AppState, pointer: Point) {
    let (x, y) = alignment_coordinates(state, pointer);
    if x.is_none() && y.is_none() {
        return;
    }
    let vp = &state.viewport;
    let bed = state.profile.work_area();
    let bed_rect =
        egui::Rect::from_two_pos(to_pos(vp.to_screen(bed.min)), to_pos(vp.to_screen(bed.max)));
    let area = bed_rect.intersect(painter.clip_rect());
    let color = Color32::from_rgba_unmultiplied(0, 145, 85, 190);
    let stroke = Stroke::new(1.0, color);
    if let Some(x) = x {
        let screen_x = to_pos(vp.to_screen(Point::new(x, 0.0))).x;
        if (area.left()..=area.right()).contains(&screen_x) {
            let mut y = area.top();
            while y < area.bottom() {
                let end = (y + 6.0).min(area.bottom());
                painter.line_segment([Pos2::new(screen_x, y), Pos2::new(screen_x, end)], stroke);
                y += 11.0;
            }
        }
    }
    if let Some(y) = y {
        let screen_y = to_pos(vp.to_screen(Point::new(0.0, y))).y;
        if (area.top()..=area.bottom()).contains(&screen_y) {
            let mut x = area.left();
            while x < area.right() {
                let end = (x + 6.0).min(area.right());
                painter.line_segment([Pos2::new(x, screen_y), Pos2::new(end, screen_y)], stroke);
                x += 11.0;
            }
        }
    }
}

fn click_select(state: &mut AppState, at: Point, shift: bool) {
    state.selected_node = None;
    state.selected_nodes.clear();
    state.selected_segment = None;
    state.selected_segment_point = None;
    let zoom = state.viewport.zoom();
    match pick_shape(&state.document, at, PICK_TOLERANCE_PX / zoom) {
        Some(id) if shift => {
            let members = selection_members(state, id);
            if members
                .iter()
                .all(|member| state.selection.contains(member))
            {
                state
                    .selection
                    .retain(|selected| !members.contains(selected));
            } else {
                add_unique(&mut state.selection, members);
            }
        }
        Some(id) => state.selection = selection_members(state, id),
        None if !shift => state.selection.clear(),
        None => {}
    }
}

fn selection_members(state: &AppState, shape_id: ShapeId) -> Vec<ShapeId> {
    state
        .document
        .root_group_for_shape(shape_id)
        .map(|group| state.document.shapes_in_group(group))
        .unwrap_or_else(|| vec![shape_id])
}

fn expand_group_selection(state: &AppState, ids: Vec<ShapeId>) -> Vec<ShapeId> {
    let mut expanded = Vec::new();
    for id in ids {
        add_unique(&mut expanded, selection_members(state, id));
    }
    expanded
}

/// The transform a drag would apply if released at `pointer` (mm).
fn drag_delta(interaction: &Interaction, pointer: Point, shift: bool) -> Option<Transform> {
    let delta = match *interaction {
        Interaction::Idle
        | Interaction::Marquee { .. }
        | Interaction::NodeMarquee { .. }
        | Interaction::DrawShape { .. }
        | Interaction::DrawLineHandle { .. }
        | Interaction::MoveNode { .. }
        | Interaction::MoveNodeHandle { .. }
        | Interaction::WarpHandle { .. } => {
            return None;
        }
        Interaction::Move { start } => move_delta(start, pointer),
        Interaction::MoveGuide { .. } => return None,
        Interaction::Scale {
            handle,
            start,
            bounds,
        } => scale_delta(bounds, handle, start, pointer, shift),
        Interaction::Rotate { start, center } => {
            let snap = shift.then(|| ROTATE_SNAP_DEG.to_radians());
            rotate_delta(center, start, pointer, snap)
        }
        Interaction::TwoPointTransform { pivot, start } => {
            let initial = start - pivot;
            let current = pointer - pivot;
            if initial.length() <= 1e-9 || current.length() <= 1e-9 {
                return None;
            }
            if shift {
                let factor = (current.length() / initial.length()).clamp(0.001, 1000.0);
                Transform::scale_about(pivot, factor, factor)
            } else {
                Transform::rotate_about(pivot, initial.cross(current).atan2(initial.dot(current)))
            }
        }
    };
    Some(delta)
}

/// Dragging right selects shapes fully inside; dragging left selects
/// shapes touched (the usual CAD convention).
fn marquee_mode(start: Point, end: Point) -> MarqueeMode {
    if end.x >= start.x {
        MarqueeMode::Window
    } else {
        MarqueeMode::Crossing
    }
}

fn add_unique(selection: &mut Vec<ShapeId>, ids: Vec<ShapeId>) {
    let present: HashSet<ShapeId> = selection.iter().copied().collect();
    selection.extend(ids.into_iter().filter(|id| !present.contains(id)));
}

fn cursor_for(
    state: &AppState,
    hover_px: Option<Point>,
    alt: bool,
    command: bool,
) -> Option<CursorIcon> {
    if state.canvas_tool == CanvasTool::Measure {
        return Some(CursorIcon::Crosshair);
    }
    if state.canvas_tool == CanvasTool::Trim {
        return Some(CursorIcon::Crosshair);
    }
    if state.canvas_tool == CanvasTool::TwoPointTransform {
        return Some(CursorIcon::Crosshair);
    }
    if state.canvas_tool == CanvasTool::WarpDeform {
        return Some(
            if matches!(state.interaction, Interaction::WarpHandle { .. }) {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Crosshair
            },
        );
    }
    if matches!(state.interaction, Interaction::DrawLineHandle { .. }) {
        return Some(CursorIcon::Grabbing);
    }
    if state.canvas_tool == CanvasTool::Line {
        let snap = hover_px
            .map(|screen| state.viewport.to_world(screen))
            .and_then(|point| find_line_snap_target(state, point, alt, command));
        if snap.is_some() {
            return Some(CursorIcon::PointingHand);
        }
        return Some(if state.line_auto_smooth {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Crosshair
        });
    }
    match state.interaction {
        Interaction::DrawShape { .. } => return Some(CursorIcon::Crosshair),
        Interaction::DrawLineHandle { .. } => return Some(CursorIcon::Grabbing),
        Interaction::MoveNode { .. } => return Some(CursorIcon::Grabbing),
        Interaction::MoveNodeHandle { .. } => return Some(CursorIcon::Grabbing),
        Interaction::Move { .. } | Interaction::MoveGuide { .. } => {
            return Some(CursorIcon::Grabbing);
        }
        Interaction::Rotate { .. } | Interaction::TwoPointTransform { .. } => {
            return Some(CursorIcon::Grabbing);
        }
        Interaction::WarpHandle { .. } => return Some(CursorIcon::Grabbing),
        Interaction::Scale { handle, .. } => return Some(resize_cursor(handle)),
        Interaction::Marquee { .. } | Interaction::NodeMarquee { .. } => return None,
        Interaction::Idle => {}
    }
    if state.canvas_tool == CanvasTool::Line {
        return Some(if state.line_auto_smooth {
            CursorIcon::PointingHand
        } else {
            CursorIcon::Crosshair
        });
    }
    let vp = &state.viewport;
    let at = vp.to_world(hover_px?);
    if let Some(node) = state.selected_node
        && nearest_node_control_handle(state, node, at).is_some()
    {
        return Some(CursorIcon::Grabbing);
    }
    let bounds = display_bounds(state)?;
    let zoom = vp.zoom();
    match hit_handle(bounds, at, HANDLE_HIT_PX / zoom, ROTATE_OFFSET_PX / zoom) {
        Some(handle) => Some(resize_cursor(handle)),
        None if bounds.contains_point(at) => Some(CursorIcon::Move),
        None => None,
    }
}

fn shape_bounds(start: Point, end: Point, constrain: bool, from_center: bool) -> Rect {
    let end = if constrain {
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let side = dx.abs().max(dy.abs());
        Point::new(start.x + side.copysign(dx), start.y + side.copysign(dy))
    } else {
        end
    };
    if from_center {
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        Rect::new(
            Point::new(start.x - dx.abs(), start.y - dy.abs()),
            Point::new(start.x + dx.abs(), start.y + dy.abs()),
        )
    } else {
        Rect::new(start, end)
    }
}

fn constrain_line(start: Point, end: Point, constrain: bool) -> Point {
    if !constrain {
        return end;
    }
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = dx.hypot(dy);
    if length == 0.0 {
        return end;
    }
    let step = std::f64::consts::FRAC_PI_4;
    let angle = (dy.atan2(dx) / step).round() * step;
    Point::new(
        start.x + length * angle.cos(),
        start.y + length * angle.sin(),
    )
}

fn draw_shape_preview(
    painter: &Painter,
    state: &AppState,
    pointer: Option<Point>,
    constrain: bool,
    alt: bool,
    command: bool,
) {
    if state.canvas_tool == CanvasTool::Line {
        if alt && let Some(pointer) = pointer {
            draw_alignment_guides(painter, state, pointer);
        }
        let mut preview_nodes = state.line_nodes.clone();
        let mut close_preview = false;
        let mut snap_target = None;
        if let Some(pointer) = pointer {
            if let Interaction::DrawLineHandle { start, .. } = state.interaction {
                snap_target = find_line_snap_target(state, start, alt, command);
                let handle_end = if constrain {
                    constrain_line(start, pointer, true)
                } else {
                    pointer
                };
                painter.line_segment(
                    [
                        to_pos(state.viewport.to_screen(start)),
                        to_pos(state.viewport.to_screen(handle_end)),
                    ],
                    Stroke::new(1.0, CROSSING_COLOR),
                );
                painter.circle_filled(
                    to_pos(state.viewport.to_screen(start)),
                    3.0,
                    SELECTION_COLOR,
                );
                painter.circle_filled(
                    to_pos(state.viewport.to_screen(handle_end)),
                    2.5,
                    CROSSING_COLOR,
                );
                preview_nodes.push(LineNode {
                    point: start,
                    smooth: true,
                    tangent: Some(Vec2::new(handle_end.x - start.x, handle_end.y - start.y)),
                    join_allowed: false,
                });
            } else if let Some(last) = preview_nodes.last().copied() {
                close_preview = should_close_line(state, pointer);
                if !close_preview {
                    let constrained = constrain_line(last.point, pointer, constrain);
                    snap_target = find_line_snap_target(state, constrained, alt, command);
                    let end = snap_target.map_or(constrained, |target| target.point);
                    if last.point.distance(end) > 0.0 {
                        preview_nodes.push(LineNode {
                            point: end,
                            smooth: state.line_auto_smooth,
                            tangent: None,
                            join_allowed: false,
                        });
                    }
                }
            } else {
                snap_target = find_line_snap_target(state, pointer, alt, command);
            }
        }
        if let Some(path) = build_line_path(&preview_nodes, close_preview)
            && let Ok(polylines) = pf_core::flatten_path(&path, 0.25)
        {
            for polyline in polylines {
                let points = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect::<Vec<_>>();
                if polyline.closed {
                    painter.add(egui::Shape::closed_line(
                        points,
                        Stroke::new(1.5, SELECTION_COLOR),
                    ));
                } else {
                    painter.add(egui::Shape::line(points, Stroke::new(1.5, SELECTION_COLOR)));
                }
            }
        }
        if close_preview && let Some(first) = state.line_nodes.first() {
            painter.circle_stroke(
                to_pos(state.viewport.to_screen(first.point)),
                LINE_CLOSE_SNAP_PX as f32,
                Stroke::new(1.5, CROSSING_COLOR),
            );
        }
        if let Some(target) = snap_target {
            draw_snap_marker(painter, state, target);
        }
        return;
    }
    let (
        Interaction::DrawShape {
            tool,
            start,
            from_center,
        },
        Some(end),
    ) = (state.interaction, pointer)
    else {
        return;
    };
    let stroke = Stroke::new(1.5, SELECTION_COLOR);
    let bounds = shape_bounds(start, end, constrain, from_center);
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return;
    }
    let viewport = &state.viewport;
    let frame = egui::Rect::from_two_pos(
        to_pos(viewport.to_screen(Point::new(bounds.min.x, bounds.max.y))),
        to_pos(viewport.to_screen(Point::new(bounds.max.x, bounds.min.y))),
    );
    match tool {
        CanvasTool::Rectangle => {
            painter.rect_stroke(frame, 0.0, stroke, egui::StrokeKind::Middle);
        }
        CanvasTool::Ellipse => {
            let points = radial_points(frame.center(), frame.size() / 2.0, 64, None);
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        CanvasTool::Triangle | CanvasTool::Pentagon | CanvasTool::Polygon | CanvasTool::Octagon => {
            let sides = match tool {
                CanvasTool::Triangle => 3,
                CanvasTool::Pentagon => 5,
                CanvasTool::Octagon => 8,
                _ => state.polygon_sides as usize,
            };
            let points = radial_points(frame.center(), frame.size() / 2.0, sides, None);
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        CanvasTool::Star | CanvasTool::DualStar => {
            let path = primary_star_path(
                bounds,
                state.star_points,
                state.star_ratio,
                state.star_ratio2,
                state.star_bulge,
                tool == CanvasTool::DualStar,
            );
            let mut points = Vec::new();
            for subpath in path.subpaths() {
                for segment in subpath.segments() {
                    let samples = if state.star_bulge > 0.0001 { 8 } else { 1 };
                    for step in 0..samples {
                        let world_point = segment.point_at(step as f64 / samples as f64);
                        points.push(to_pos(viewport.to_screen(world_point)));
                    }
                }
            }
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        CanvasTool::Select
        | CanvasTool::Line
        | CanvasTool::Text
        | CanvasTool::EditNodes
        | CanvasTool::RoundCorners
        | CanvasTool::Measure
        | CanvasTool::Trim
        | CanvasTool::TwoPointTransform
        | CanvasTool::WarpDeform => {}
    }
}

fn draw_node_preview(painter: &Painter, state: &AppState, pointer: Option<Point>) {
    let Some(pointer) = pointer else {
        return;
    };
    let path = match state.interaction {
        Interaction::MoveNode { node, start } => {
            let Some(shape) = state.document.shape(node.shape_id) else {
                return;
            };
            let delta = Vec2::new(pointer.x - start.x, pointer.y - start.y);
            let nodes = if state.selected_nodes.contains(&node) {
                state.selected_nodes.clone()
            } else {
                vec![node]
            };
            let mut path = editable_path(&shape.world_path());
            for selected in nodes {
                if selected.shape_id == node.shape_id
                    && let Some(updated) =
                        move_path_anchor(&path, selected.subpath, selected.anchor, delta)
                {
                    path = updated;
                }
            }
            path
        }
        Interaction::MoveNodeHandle {
            handle,
            pointer_offset,
            opposite_length,
            smooth,
        } => {
            let Some(shape) = state.document.shape(handle.node.shape_id) else {
                return;
            };
            let path = editable_path(&shape.world_path());
            let target = Point::new(pointer.x + pointer_offset.x, pointer.y + pointer_offset.y);
            let Some(path) = move_path_control(
                &path,
                handle.node,
                handle.side,
                target,
                opposite_length,
                smooth,
            ) else {
                return;
            };
            path
        }
        _ => return,
    };
    let Ok(polylines) = pf_core::flatten_path(&path, 0.25) else {
        return;
    };
    let vp = &state.viewport;
    for polyline in polylines {
        let points: Vec<Pos2> = polyline
            .points
            .iter()
            .map(|&point| to_pos(vp.to_screen(point)))
            .collect();
        if polyline.closed {
            painter.add(egui::Shape::closed_line(
                points,
                Stroke::new(1.5, SELECTION_COLOR),
            ));
        } else {
            painter.add(egui::Shape::line(points, Stroke::new(1.5, SELECTION_COLOR)));
        }
    }
}

fn trim_segment_interval(
    state: &mut AppState,
    reference: SegmentRef,
    start_t: f64,
    end_t: f64,
    preserve: Option<Segment>,
    auto_join: bool,
) {
    let Some(shape) = state.document.shape(reference.shape_id).cloned() else {
        return;
    };
    if state.document.is_grouped_shape(reference.shape_id) {
        return;
    }
    let mut path = editable_path(&shape.world_path());
    let Some(subpath) = path.subpaths().get(reference.subpath) else {
        return;
    };
    let segments = subpath.segments();
    let Some(segment) = segments.get(reference.segment).copied() else {
        return;
    };
    if !(start_t >= 0.0 && end_t <= 1.0 && start_t < end_t) {
        return;
    }
    let cut_points = [segment.point_at(start_t), segment.point_at(end_t)];
    let (intersection_splits, mut join_ids) = if auto_join {
        prepare_trim_intersection_joins(state, &shape, reference.shape_id, cut_points)
    } else {
        (Vec::new(), Vec::new())
    };
    let (before, rest) = split_segment(segment, start_t);
    let (_, after) = split_segment(rest, (end_t - start_t) / (1.0 - start_t).max(1e-12));
    let keep_before = start_t > 1e-8;
    let keep_after = end_t < 1.0 - 1e-8;
    let closed = subpath.is_closed();
    let mut subpaths = path.subpaths().to_vec();
    let mut replacements = Vec::new();
    if closed {
        let mut remainder = Vec::new();
        if keep_after {
            remainder.push(after);
        }
        remainder.extend_from_slice(&segments[reference.segment + 1..]);
        remainder.extend_from_slice(&segments[..reference.segment]);
        if keep_before {
            remainder.push(before);
        }
        if !remainder.is_empty() {
            if let Ok(open) = SubPath::new(remainder, false) {
                replacements.push(open);
            }
        }
    } else {
        let mut left = segments[..reference.segment].to_vec();
        if keep_before {
            left.push(before);
        }
        let mut right = Vec::new();
        if keep_after {
            right.push(after);
        }
        right.extend_from_slice(&segments[reference.segment + 1..]);
        if let Ok(open) = SubPath::new(left, false) {
            replacements.push(open);
        }
        if let Ok(open) = SubPath::new(right, false) {
            replacements.push(open);
        }
    }
    subpaths.splice(reference.subpath..=reference.subpath, replacements);
    path = Path::new(subpaths);
    let mut commands = if path.is_empty() {
        vec![pf_core::Command::DeleteShapes(vec![reference.shape_id])]
    } else {
        vec![pf_core::Command::SetShapeGeometry {
            id: reference.shape_id,
            kind: ShapeKind::Path(path),
            transform: Transform::identity(),
        }]
    };
    commands.extend(intersection_splits);
    let preserve_layer = state
        .selected_layer
        .filter(|id| state.document.layer(*id).is_some())
        .unwrap_or(shape.layer_id);
    if let Some(segment) = preserve
        && let Ok(open) = SubPath::new(vec![segment], false)
    {
        commands.insert(
            0,
            pf_core::Command::CreateShape {
                kind: ShapeKind::Path(Path::new(vec![open])),
                transform: Transform::identity(),
                layer: Some(preserve_layer),
            },
        );
    }
    let revision = state.history.revision();
    let old_ids: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    actions::apply(
        state,
        pf_core::Command::Batch {
            label: "Trim shape",
            commands,
        },
    );
    if state.history.revision() == revision {
        return;
    }
    state.primary_shapes.remove(&reference.shape_id);
    state.text_objects.remove(&reference.shape_id);
    for id in &join_ids {
        state.primary_shapes.remove(id);
        state.text_objects.remove(id);
    }
    state.selection = if state.document.shape(reference.shape_id).is_some() {
        vec![reference.shape_id]
    } else {
        state
            .document
            .shapes()
            .iter()
            .filter(|shape| !old_ids.contains(&shape.id))
            .map(|shape| shape.id)
            .collect()
    };
    state.selected_segment = None;
    state.selected_segment_point = None;
    if auto_join && !join_ids.is_empty() {
        if state.document.shape(reference.shape_id).is_some() {
            join_ids.push(reference.shape_id);
        }
        state.selection = join_ids
            .into_iter()
            .filter(|id| state.document.shape(*id).is_some())
            .collect();
        actions::auto_join_selection(state, 0.05);
    }
}

fn prepare_trim_intersection_joins(
    state: &AppState,
    trimmed_shape: &Shape,
    trimmed_id: ShapeId,
    cut_points: [Point; 2],
) -> (Vec<pf_core::Command>, Vec<ShapeId>) {
    const JOIN_TOLERANCE_MM: f64 = 0.05;
    let mut commands = Vec::new();
    let mut join_ids = Vec::new();
    for shape in state.document.shapes().iter().filter(|shape| {
        shape.id != trimmed_id
            && shape.layer_id == trimmed_shape.layer_id
            && !matches!(shape.kind, ShapeKind::Image(_))
            && !state.document.is_grouped_shape(shape.id)
    }) {
        let mut path = editable_path(&shape.world_path());
        let mut touched = false;
        for point in cut_points {
            if path_touches_point(&path, point, JOIN_TOLERANCE_MM) {
                touched = true;
                continue;
            }
            if let Some(split) = split_path_at_point(&path, point, JOIN_TOLERANCE_MM) {
                path = split;
                touched = true;
            }
        }
        if touched {
            commands.push(pf_core::Command::SetShapeGeometry {
                id: shape.id,
                kind: ShapeKind::Path(path),
                transform: Transform::identity(),
            });
            join_ids.push(shape.id);
        }
    }
    (commands, join_ids)
}

fn path_touches_point(path: &Path, point: Point, tolerance: f64) -> bool {
    path.subpaths().iter().any(|subpath| {
        subpath.start().distance(point) <= tolerance || subpath.end().distance(point) <= tolerance
    })
}

fn split_path_at_point(path: &Path, point: Point, tolerance: f64) -> Option<Path> {
    let mut best: Option<(usize, usize, f64, f64)> = None;
    for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
        for (segment_index, segment) in subpath.segments().iter().enumerate() {
            let t = nearest_parameter(*segment, point);
            let distance = segment.point_at(t).distance(point);
            if distance <= tolerance
                && t > 1e-5
                && t < 1.0 - 1e-5
                && best
                    .as_ref()
                    .is_none_or(|(_, _, _, current)| distance < *current)
            {
                best = Some((subpath_index, segment_index, t, distance));
            }
        }
    }
    let (subpath_index, segment_index, t, _) = best?;
    let target = path.subpaths().get(subpath_index)?;
    let (left_piece, right_piece) = split_segment(*target.segments().get(segment_index)?, t);
    let mut subpaths = path.subpaths().to_vec();
    let mut replacement = Vec::new();
    if target.is_closed() {
        let mut cycle = vec![right_piece];
        cycle.extend_from_slice(&target.segments()[segment_index + 1..]);
        cycle.extend_from_slice(&target.segments()[..segment_index]);
        cycle.push(left_piece);
        replacement.push(SubPath::new(cycle, false).ok()?);
    } else {
        let mut first = target.segments()[..segment_index].to_vec();
        first.push(left_piece);
        let mut second = vec![right_piece];
        second.extend_from_slice(&target.segments()[segment_index + 1..]);
        replacement.push(SubPath::new(first, false).ok()?);
        replacement.push(SubPath::new(second, false).ok()?);
    }
    subpaths.splice(subpath_index..=subpath_index, replacement);
    Some(Path::new(subpaths))
}

fn delete_trimmed_shape(state: &mut AppState, id: ShapeId, preserve: bool) {
    if !preserve {
        state.selection = vec![id];
        actions::delete_selection(state);
        return;
    }
    let Some(shape) = state.document.shape(id).cloned() else {
        return;
    };
    let layer = state
        .selected_layer
        .filter(|layer| state.document.layer(*layer).is_some())
        .unwrap_or(shape.layer_id);
    let revision = state.history.revision();
    let old_ids: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    actions::apply(
        state,
        pf_core::Command::Batch {
            label: "Trim shape",
            commands: vec![
                pf_core::Command::CreateShape {
                    kind: shape.kind,
                    transform: shape.transform,
                    layer: Some(layer),
                },
                pf_core::Command::DeleteShapes(vec![id]),
            ],
        },
    );
    if state.history.revision() != revision {
        state.primary_shapes.remove(&id);
        state.text_objects.remove(&id);
        state.selection = state
            .document
            .shapes()
            .iter()
            .filter(|shape| !old_ids.contains(&shape.id))
            .map(|shape| shape.id)
            .collect();
    }
}

fn nearest_trim_preview(state: &AppState, at: Point) -> Option<TrimPreview> {
    let hit_tolerance = PICK_TOLERANCE_PX / state.viewport.zoom();
    let mut best: Option<(f64, TrimPreview)> = None;
    for shape in state.document.shapes().iter().filter(|shape| {
        !matches!(shape.kind, ShapeKind::Image(_)) && !state.document.is_grouped_shape(shape.id)
    }) {
        let path = editable_path(&shape.world_path());
        let has_intersection =
            path.subpaths()
                .iter()
                .enumerate()
                .any(|(subpath_index, subpath)| {
                    subpath
                        .segments()
                        .iter()
                        .enumerate()
                        .any(|(segment_index, segment)| {
                            line_intersections(
                                state,
                                SegmentRef {
                                    shape_id: shape.id,
                                    subpath: subpath_index,
                                    segment: segment_index,
                                },
                                *segment,
                            )
                            .iter()
                            .any(|t| *t > 1e-5 && *t < 1.0 - 1e-5)
                        })
                });
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            for (segment_index, segment) in subpath.segments().iter().copied().enumerate() {
                let distance = (0..=32)
                    .map(|step| segment.point_at(f64::from(step) / 32.0).distance(at))
                    .fold(f64::INFINITY, f64::min);
                if distance > hit_tolerance
                    || best
                        .as_ref()
                        .is_some_and(|(current, _)| distance >= *current)
                {
                    continue;
                }
                let reference = SegmentRef {
                    shape_id: shape.id,
                    subpath: subpath_index,
                    segment: segment_index,
                };
                let mut intersections: Vec<_> = line_intersections(state, reference, segment)
                    .into_iter()
                    .filter(|t| *t > 1e-5 && *t < 1.0 - 1e-5)
                    .collect();
                intersections.sort_by(f64::total_cmp);
                let preview = if intersections.is_empty() {
                    if has_intersection {
                        TrimPreview::DeleteSegment {
                            reference,
                            removed: segment,
                        }
                    } else {
                        TrimPreview::DeleteShape(shape.id)
                    }
                } else {
                    let hover_t = (0..=64)
                        .map(|step| f64::from(step) / 64.0)
                        .min_by(|a, b| {
                            segment
                                .point_at(*a)
                                .distance(at)
                                .total_cmp(&segment.point_at(*b).distance(at))
                        })
                        .unwrap_or(0.5);
                    let start_t = intersections
                        .iter()
                        .copied()
                        .filter(|t| *t < hover_t)
                        .max_by(f64::total_cmp)
                        .unwrap_or(0.0);
                    let end_t = intersections
                        .iter()
                        .copied()
                        .filter(|t| *t > hover_t)
                        .min_by(f64::total_cmp)
                        .unwrap_or(1.0);
                    let (_, rest) = split_segment(segment, start_t);
                    let (removed, _) =
                        split_segment(rest, (end_t - start_t) / (1.0 - start_t).max(1e-12));
                    TrimPreview::Segment {
                        reference,
                        start_t,
                        end_t,
                        removed,
                    }
                };
                best = Some((distance, preview));
            }
        }
    }
    best.map(|(_, preview)| preview)
}

fn draw_trim_preview(painter: &Painter, state: &AppState) {
    let color = Color32::from_rgb(235, 45, 45);
    let segments: Vec<Segment> = match state.trim_preview {
        Some(TrimPreview::Segment { removed, .. })
        | Some(TrimPreview::DeleteSegment { removed, .. }) => vec![removed],
        Some(TrimPreview::DeleteShape(id)) => state
            .document
            .shape(id)
            .map(|shape| {
                shape
                    .world_path()
                    .subpaths()
                    .iter()
                    .flat_map(|subpath| subpath.segments().iter().copied())
                    .collect()
            })
            .unwrap_or_default(),
        None => return,
    };
    for segment in segments {
        let points: Vec<_> = (0..=32)
            .map(|step| {
                to_pos(
                    state
                        .viewport
                        .to_screen(segment.point_at(f64::from(step) / 32.0)),
                )
            })
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(3.0, color)));
    }
}

fn draw_optimize_preview(painter: &Painter, state: &AppState) {
    if !state.optimize_shapes_dialog_open {
        return;
    }
    let color = Color32::from_rgb(40, 210, 170);
    for id in &state.selection {
        let Some(path) =
            actions::optimized_shape_path(state, *id, state.optimize_shapes_tolerance_mm)
        else {
            continue;
        };
        if let Ok(polylines) = pf_core::flatten_path(&path, 0.05) {
            for polyline in polylines {
                let points = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect::<Vec<_>>();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(2.0, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(2.0, color)));
                    }
                }
            }
        }
    }
}

fn draw_offset_preview(painter: &Painter, state: &AppState) {
    if !state.modifier_offset_dialog_open {
        return;
    }
    let color = Color32::from_rgb(40, 210, 170);
    for path in &state.offset_preview_paths {
        if let Ok(polylines) = pf_core::flatten_path(path, 0.05) {
            for polyline in polylines {
                let points: Vec<_> = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(2.0, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(2.0, color)));
                    }
                }
            }
        }
    }
}

fn draw_boolean_preview(painter: &Painter, state: &AppState) {
    if !state.boolean_dialog_open {
        return;
    }
    let color = Color32::from_rgb(255, 190, 50);
    for path in &state.boolean_preview_paths {
        if let Ok(polylines) = pf_core::flatten_path(path, 0.05) {
            for polyline in polylines {
                let points: Vec<_> = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(2.4, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(2.4, color)));
                    }
                }
            }
        }
    }
}

fn draw_array_preview(painter: &Painter, state: &AppState) {
    if state.array_dialog_kind.is_none() {
        return;
    }
    let color = Color32::from_rgb(80, 180, 255);
    for path in &state.array_preview_paths {
        if let Ok(polylines) = pf_core::flatten_path(path, 0.08) {
            for polyline in polylines {
                let points: Vec<_> = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(1.8, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(1.8, color)));
                    }
                }
            }
        }
    }
}

fn draw_copy_path_preview(painter: &Painter, state: &AppState) {
    if !state.copy_path_dialog_open {
        return;
    }
    let color = Color32::from_rgb(70, 215, 235);
    for path in &state.copy_path_preview_paths {
        if let Ok(polylines) = pf_core::flatten_path(path, 0.08) {
            for polyline in polylines {
                let points: Vec<_> = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(1.8, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(1.8, color)));
                    }
                }
            }
        }
    }
}

fn draw_resize_slots_preview(painter: &Painter, state: &AppState) {
    if !state.resize_slots_dialog_open {
        return;
    }
    let color = Color32::from_rgb(255, 185, 60);
    for path in &state.resize_slots_preview_paths {
        if let Ok(polylines) = pf_core::flatten_path(path, 0.08) {
            for polyline in polylines {
                let points: Vec<_> = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(2.0, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(2.0, color)));
                    }
                }
            }
        }
    }
}

fn draw_two_point_pivot(painter: &Painter, state: &AppState) {
    if state.canvas_tool != CanvasTool::TwoPointTransform {
        return;
    }
    let Some(pivot) = state.two_point_pivot else {
        return;
    };
    let center = to_pos(state.viewport.to_screen(pivot));
    let stroke = Stroke::new(1.6, Color32::from_rgb(255, 180, 40));
    painter.circle_stroke(center, 6.0, stroke);
    painter.circle_filled(center, 2.2, stroke.color);
    painter.line_segment(
        [
            center + egui::vec2(-9.0, 0.0),
            center + egui::vec2(9.0, 0.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + egui::vec2(0.0, -9.0),
            center + egui::vec2(0.0, 9.0),
        ],
        stroke,
    );
}

fn draw_warp_deform_preview(painter: &Painter, state: &AppState) {
    if state.canvas_tool != CanvasTool::WarpDeform {
        return;
    }
    let color = Color32::from_rgb(40, 210, 170);
    for id in &state.selection {
        if let Some(path) = actions::warped_selection_path(state, *id)
            && let Ok(polylines) = pf_core::flatten_path(&path, 0.15)
        {
            for polyline in polylines {
                let points = polyline
                    .points
                    .into_iter()
                    .map(|point| to_pos(state.viewport.to_screen(point)))
                    .collect::<Vec<_>>();
                if points.len() > 1 {
                    if polyline.closed {
                        painter.add(egui::Shape::closed_line(points, Stroke::new(1.8, color)));
                    } else {
                        painter.add(egui::Shape::line(points, Stroke::new(1.8, color)));
                    }
                }
            }
        }
    }
    match state.warp_mode {
        crate::state::WarpMode::Perspective if state.warp_handles.len() == 4 => {
            let corners: Vec<_> = state
                .warp_handles
                .iter()
                .map(|point| to_pos(state.viewport.to_screen(*point)))
                .collect();
            painter.add(egui::Shape::closed_line(
                corners,
                Stroke::new(1.2, Color32::from_gray(150)),
            ));
        }
        crate::state::WarpMode::Mesh if state.warp_handles.len() == 16 => {
            for row in 0..4 {
                let line: Vec<_> = (0..4)
                    .map(|column| {
                        to_pos(
                            state
                                .viewport
                                .to_screen(state.warp_handles[row * 4 + column]),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    line,
                    Stroke::new(1.0, Color32::from_gray(150)),
                ));
            }
            for column in 0..4 {
                let line: Vec<_> = (0..4)
                    .map(|row| {
                        to_pos(
                            state
                                .viewport
                                .to_screen(state.warp_handles[row * 4 + column]),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    line,
                    Stroke::new(1.0, Color32::from_gray(150)),
                ));
            }
        }
        _ => {}
    }
    for handle in &state.warp_handles {
        let center = to_pos(state.viewport.to_screen(*handle));
        painter.circle_filled(center, 5.0, Color32::from_rgb(255, 180, 40));
        painter.circle_stroke(center, 5.0, Stroke::new(1.0, Color32::BLACK));
    }
}

fn draw_rubber_band_preview(painter: &Painter, state: &AppState) {
    let Some(path) = state.rubber_band_preview_path.as_ref() else {
        return;
    };
    let Ok(polylines) = pf_core::flatten_path(path, 0.1) else {
        return;
    };
    let color = Color32::from_rgb(255, 180, 40);
    for polyline in polylines {
        let points = polyline
            .points
            .into_iter()
            .map(|point| to_pos(state.viewport.to_screen(point)))
            .collect::<Vec<_>>();
        if points.len() > 1 {
            painter.add(egui::Shape::closed_line(points, Stroke::new(2.0, color)));
        }
    }
}

fn draw_node_handles(painter: &Painter, state: &AppState, pointer: Option<Point>) {
    let editing_nodes = state.canvas_tool == CanvasTool::EditNodes;
    let rounding_corners = state.canvas_tool == CanvasTool::RoundCorners;
    if !editing_nodes && !rounding_corners {
        return;
    }
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    if editing_nodes
        && let Some(reference) = state.selected_segment
        && let Some(shape) = state.document.shape(reference.shape_id)
        && let Some(segment) = editable_path(&shape.world_path())
            .subpaths()
            .get(reference.subpath)
            .and_then(|subpath| subpath.segments().get(reference.segment))
    {
        let mut last = segment.point_at(0.0);
        for step in 1..=24 {
            let next = segment.point_at(f64::from(step) / 24.0);
            painter.line_segment(
                [
                    to_pos(state.viewport.to_screen(last)),
                    to_pos(state.viewport.to_screen(next)),
                ],
                Stroke::new(3.0, SELECTION_COLOR),
            );
            last = next;
        }
    }
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id))
    {
        let world_path = shape.world_path();
        let path = if rounding_corners {
            world_path
        } else {
            editable_path(&world_path)
        };
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            let anchors = if rounding_corners {
                roundable_anchors(subpath)
                    .into_iter()
                    .filter_map(|anchor| anchor_point(subpath, anchor).map(|point| (anchor, point)))
                    .collect()
            } else {
                editable_anchors(subpath)
            };
            for (anchor, point) in anchors {
                let node = NodeRef {
                    shape_id: shape.id,
                    subpath: subpath_index,
                    anchor,
                };
                let center = to_pos(state.viewport.to_screen(point));
                let is_selected = if rounding_corners {
                    state.rounding_nodes.contains(&node)
                } else {
                    state.selected_node == Some(node) || state.selected_nodes.contains(&node)
                };
                let fill = if is_selected {
                    SELECTION_COLOR
                } else {
                    Color32::WHITE
                };
                let radius = if rounding_corners { 5.0 } else { 4.0 };
                painter.circle(center, radius, fill, Stroke::new(1.0, SELECTION_COLOR));
            }
        }
    }
    if let Some(node) = state.selected_node
        && let Some(shape) = state.document.shape(node.shape_id)
    {
        let mut path = editable_path(&shape.world_path());
        if let (
            Interaction::MoveNodeHandle {
                handle,
                pointer_offset,
                opposite_length,
                smooth,
            },
            Some(pointer),
        ) = (state.interaction, pointer)
            && handle.node == node
            && let Some(updated) = move_path_control(
                &path,
                node,
                handle.side,
                Point::new(pointer.x + pointer_offset.x, pointer.y + pointer_offset.y),
                opposite_length,
                smooth,
            )
        {
            path = updated;
        }
        if let Some((anchor, incoming, outgoing)) = node_control_points(&path, node) {
            let anchor_screen = to_pos(state.viewport.to_screen(anchor));
            for (side, control) in [
                (NodeHandleSide::Incoming, incoming),
                (NodeHandleSide::Outgoing, outgoing),
            ] {
                let Some(control) = control.filter(|point| point.distance(anchor) > 1e-6) else {
                    continue;
                };
                let screen = to_pos(state.viewport.to_screen(control));
                painter.line_segment(
                    [anchor_screen, screen],
                    Stroke::new(1.0, SELECTION_COLOR.gamma_multiply(0.8)),
                );
                let rect = egui::Rect::from_center_size(screen, egui::vec2(7.0, 7.0));
                let fill = match state.interaction {
                    Interaction::MoveNodeHandle { handle, .. }
                        if handle.node == node && handle.side == side =>
                    {
                        SELECTION_COLOR
                    }
                    _ => Color32::WHITE,
                };
                painter.rect_filled(rect, 0.0, fill);
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, SELECTION_COLOR),
                    egui::StrokeKind::Middle,
                );
            }
        }
    }
}

fn move_path_anchor(path: &Path, subpath_index: usize, anchor: usize, delta: Vec2) -> Option<Path> {
    let mut subpaths = path.subpaths().to_vec();
    let subpath = subpaths.get_mut(subpath_index)?;
    let count = subpath.segments().len();
    let anchor_count = count + if subpath.is_closed() { 0 } else { 1 };
    if count == 0 || anchor >= anchor_count {
        return None;
    }
    let segments = subpath.segments().to_vec();
    let current = (anchor < count).then_some(anchor);
    let previous = if anchor > 0 {
        Some(anchor - 1)
    } else if subpath.is_closed() {
        Some(count - 1)
    } else {
        None
    };
    if current.is_some_and(|i| matches!(segments[i], Segment::Arc { .. }))
        || previous.is_some_and(|i| matches!(segments[i], Segment::Arc { .. }))
    {
        return None;
    }
    let offset = |point: Point| Point::new(point.x + delta.x, point.y + delta.y);
    let mut updated = segments;
    if current.is_some() && current == previous {
        set_segment_both(&mut updated[current?], offset);
    } else {
        if let Some(index) = current {
            set_segment_start(&mut updated[index], offset);
        }
        if let Some(index) = previous {
            set_segment_end(&mut updated[index], offset);
        }
    }
    let closed = subpath.is_closed();
    *subpath = SubPath::new(updated, closed).ok()?;
    Some(Path::new(subpaths))
}

fn set_segment_both(segment: &mut Segment, offset: impl Fn(Point) -> Point) {
    match segment {
        Segment::Line { from, to } => {
            *from = offset(*from);
            *to = offset(*to);
        }
        Segment::QuadBezier { from, ctrl, to } => {
            *from = offset(*from);
            *ctrl = offset(*ctrl);
            *to = offset(*to);
        }
        Segment::CubicBezier {
            from,
            ctrl1,
            ctrl2,
            to,
        } => {
            *from = offset(*from);
            *ctrl1 = offset(*ctrl1);
            *ctrl2 = offset(*ctrl2);
            *to = offset(*to);
        }
        Segment::Arc { .. } => {}
    }
}

fn set_segment_start(segment: &mut Segment, offset: impl Fn(Point) -> Point) {
    match segment {
        Segment::Line { from, .. } => *from = offset(*from),
        Segment::QuadBezier { from, ctrl, .. } => {
            *from = offset(*from);
            *ctrl = offset(*ctrl);
        }
        Segment::CubicBezier { from, ctrl1, .. } => {
            *from = offset(*from);
            *ctrl1 = offset(*ctrl1);
        }
        Segment::Arc { .. } => {}
    }
}

fn set_segment_end(segment: &mut Segment, offset: impl Fn(Point) -> Point) {
    match segment {
        Segment::Line { to, .. } => *to = offset(*to),
        Segment::QuadBezier { ctrl, to, .. } => {
            *ctrl = offset(*ctrl);
            *to = offset(*to);
        }
        Segment::CubicBezier { ctrl2, to, .. } => {
            *ctrl2 = offset(*ctrl2);
            *to = offset(*to);
        }
        Segment::Arc { .. } => {}
    }
}

pub(crate) fn regular_polygon(
    bounds: Rect,
    points: u32,
    star: bool,
) -> Result<PolygonShape, pf_core::ShapeError> {
    let vertex_count = if star {
        points as usize * 2
    } else {
        points as usize
    };
    let points = (0..vertex_count)
        .map(|index| {
            let angle = -std::f64::consts::FRAC_PI_2
                + std::f64::consts::TAU * index as f64 / vertex_count as f64;
            let radius = if star && index % 2 == 1 { 0.5 } else { 1.0 };
            Point::new(
                bounds.center().x + bounds.width() / 2.0 * radius * angle.cos(),
                bounds.center().y + bounds.height() / 2.0 * radius * angle.sin(),
            )
        })
        .collect();
    PolygonShape::new(points, true)
}

pub(crate) fn primary_star_path(
    bounds: Rect,
    points: u32,
    ratio1: f64,
    ratio2: f64,
    bulge: f64,
    dual: bool,
) -> Path {
    let spikes = (points.max(3) as usize) * if dual { 2 } else { 1 };
    let vertices = spikes * 2;
    let points: Vec<Point> = (0..vertices)
        .map(|index| {
            let angle = -std::f64::consts::FRAC_PI_2
                + std::f64::consts::TAU * index as f64 / vertices as f64;
            let inner = index % 2 == 1;
            let ratio = if !inner {
                1.0
            } else if dual && (index / 2) % 2 == 1 {
                ratio2
            } else {
                ratio1
            };
            Point::new(
                bounds.center().x + bounds.width() * 0.5 * ratio * angle.cos(),
                bounds.center().y + bounds.height() * 0.5 * ratio * angle.sin(),
            )
        })
        .collect();
    if bulge <= 0.0001 {
        return Path::new(vec![
            SubPath::new(
                (0..points.len())
                    .map(|index| Segment::Line {
                        from: points[index],
                        to: points[(index + 1) % points.len()],
                    })
                    .collect(),
                true,
            )
            .unwrap_or_else(|_| unreachable!("regular star vertices form a closed path")),
        ]);
    }
    let center = bounds.center();
    let segments = (0..points.len())
        .map(|index| {
            let from = points[index];
            let to = points[(index + 1) % points.len()];
            let midpoint = from.lerp(to, 0.5);
            let radial = Vec2::new(midpoint.x - center.x, midpoint.y - center.y);
            let length = radial.length().max(1e-9);
            let distance = from.distance(to);
            let control = Point::new(
                midpoint.x + radial.x / length * distance * bulge * 0.22,
                midpoint.y + radial.y / length * distance * bulge * 0.22,
            );
            Segment::QuadBezier {
                from,
                ctrl: control,
                to,
            }
        })
        .collect();
    Path::new(vec![SubPath::new(segments, true).unwrap_or_else(|_| {
        unreachable!("star segments are continuous and closed")
    })])
}

fn radial_points(
    center: Pos2,
    radius: egui::Vec2,
    vertices: usize,
    inner_radius: Option<f32>,
) -> Vec<Pos2> {
    (0..vertices)
        .map(|index| {
            let angle = -std::f32::consts::FRAC_PI_2
                + std::f32::consts::TAU * index as f32 / vertices as f32;
            let scale = if index % 2 == 1 {
                inner_radius.unwrap_or(1.0)
            } else {
                1.0
            };
            center
                + egui::vec2(
                    radius.x * scale * angle.cos(),
                    radius.y * scale * angle.sin(),
                )
        })
        .collect()
}

fn resize_cursor(handle: Handle) -> CursorIcon {
    match handle {
        Handle::N | Handle::S => CursorIcon::ResizeVertical,
        Handle::E | Handle::W => CursorIcon::ResizeHorizontal,
        Handle::NE | Handle::SW => CursorIcon::ResizeNeSw,
        Handle::NW | Handle::SE => CursorIcon::ResizeNwSe,
        Handle::Rotate => CursorIcon::Grab,
    }
}

/// Selection bounds from the display cache, cheap enough for every frame.
fn display_bounds(state: &AppState) -> Option<Rect> {
    if state.selection.is_empty() {
        return None;
    }
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    state
        .display
        .shapes()
        .iter()
        .filter(|s| selected.contains(&s.id))
        .map(|s| s.bounds)
        .reduce(|a, b| a.union(&b))
}

fn draw_bed(painter: &Painter, state: &AppState, screen: Rect) {
    let vp = &state.viewport;
    let bed = state.profile.work_area();
    let bed_px =
        egui::Rect::from_two_pos(to_pos(vp.to_screen(bed.min)), to_pos(vp.to_screen(bed.max)));
    painter.rect_filled(bed_px, 0.0, BED_COLOR);

    // Grid only inside the bed, and only where it is visible.
    let visible = vp.visible_world_rect(screen);
    if visible.intersects(&bed) {
        let area = Rect::new(
            Point::new(bed.min.x.max(visible.min.x), bed.min.y.max(visible.min.y)),
            Point::new(bed.max.x.min(visible.max.x), bed.max.y.min(visible.max.y)),
        );
        let step = grid_step(vp.zoom(), MIN_GRID_PX);
        for (x, major) in grid_lines(area.min.x, area.max.x, step) {
            let a = vp.to_screen(Point::new(x, bed.min.y));
            let b = vp.to_screen(Point::new(x, bed.max.y));
            painter.line_segment([to_pos(a), to_pos(b)], grid_stroke(major));
        }
        for (y, major) in grid_lines(area.min.y, area.max.y, step) {
            let a = vp.to_screen(Point::new(bed.min.x, y));
            let b = vp.to_screen(Point::new(bed.max.x, y));
            painter.line_segment([to_pos(a), to_pos(b)], grid_stroke(major));
        }
    }

    // With the preview on, a job that leaves the bed shows a red border.
    let out_of_bounds = state.show_preview
        && matches!(
            state.preview.result(),
            Some(Err(GcodeError::OutOfBounds { .. }))
        );
    let border = if out_of_bounds {
        Stroke::new(2.0, OUT_OF_BOUNDS_COLOR)
    } else {
        Stroke::new(1.0, BED_BORDER)
    };
    painter.rect_stroke(bed_px, 0.0, border, egui::StrokeKind::Outside);
    draw_rulers(painter, state, bed);

    let origin = to_pos(vp.to_screen(Point::ORIGIN));
    painter.line_segment(
        [origin, origin + egui::vec2(ORIGIN_MARK_PX, 0.0)],
        Stroke::new(2.0, Color32::RED),
    );
    painter.line_segment(
        [origin, origin - egui::vec2(0.0, ORIGIN_MARK_PX)],
        Stroke::new(2.0, Color32::from_rgb(0, 160, 0)),
    );
}

fn draw_rulers(painter: &Painter, state: &AppState, bed: Rect) {
    let tick = 10.0;
    let mut x = (bed.min.x / tick).ceil() * tick;
    while x <= bed.max.x {
        let major = (x / 50.0).round() == x / 50.0;
        let top = to_pos(state.viewport.to_screen(Point::new(x, bed.max.y)));
        let length = if major { 8.0 } else { 4.0 };
        painter.line_segment(
            [top, top + egui::vec2(0.0, length)],
            Stroke::new(0.7, Color32::from_gray(135)),
        );
        if major {
            painter.text(
                top + egui::vec2(2.0, 8.0),
                egui::Align2::LEFT_TOP,
                format!("{x:.0}"),
                egui::FontId::proportional(8.0),
                Color32::from_gray(115),
            );
        }
        x += tick;
    }
    let mut y = (bed.min.y / tick).ceil() * tick;
    while y <= bed.max.y {
        let major = (y / 50.0).round() == y / 50.0;
        let left = to_pos(state.viewport.to_screen(Point::new(bed.min.x, y)));
        let length = if major { 8.0 } else { 4.0 };
        painter.line_segment(
            [left, left + egui::vec2(length, 0.0)],
            Stroke::new(0.7, Color32::from_gray(135)),
        );
        if major {
            painter.text(
                left + egui::vec2(8.0, -1.0),
                egui::Align2::LEFT_CENTER,
                format!("{y:.0}"),
                egui::FontId::proportional(8.0),
                Color32::from_gray(115),
            );
        }
        y += tick;
    }
}

fn draw_persistent_guides(painter: &Painter, state: &AppState, pointer: Option<Point>) {
    let bed = state.profile.work_area();
    let preview_delta = match state.interaction {
        Interaction::MoveGuide { start, index } => pointer.and_then(|point| {
            state.guides.get(index).map(|guide| {
                if guide.vertical {
                    point.x - start.x
                } else {
                    point.y - start.y
                }
            })
        }),
        _ => None,
    };
    for (index, guide) in state.guides.iter().enumerate() {
        let mut position = guide.position_mm;
        if matches!(state.interaction, Interaction::MoveGuide { index: active, .. } if active == index)
        {
            position += preview_delta.unwrap_or(0.0);
        }
        let color = if guide.locked {
            Color32::from_rgb(50, 100, 205)
        } else {
            Color32::from_rgb(0, 150, 145)
        };
        let stroke = Stroke::new(1.25, color);
        let (a, b) = if guide.vertical {
            (
                Point::new(position, bed.min.y),
                Point::new(position, bed.max.y),
            )
        } else {
            (
                Point::new(bed.min.x, position),
                Point::new(bed.max.x, position),
            )
        };
        painter.line_segment(
            [
                to_pos(state.viewport.to_screen(a)),
                to_pos(state.viewport.to_screen(b)),
            ],
            stroke,
        );
    }
}

/// Grid positions (mm) in `[from, to]` with whether each is a major line.
fn grid_lines(from: f64, to: f64, step: f64) -> impl Iterator<Item = (f64, bool)> {
    let first = (from / step).ceil() as i64;
    let last = (to / step).floor() as i64;
    (first..=last).map(move |i| (i as f64 * step, i % MAJOR_EVERY == 0))
}

fn grid_stroke(major: bool) -> Stroke {
    Stroke::new(1.0, if major { GRID_MAJOR } else { GRID_MINOR })
}

/// Selected shapes are dashed and drawn through `preview`, the transform
/// of a drag in progress.
fn draw_shapes(painter: &Painter, state: &AppState, screen: Rect, preview: Option<Transform>) {
    let vp = &state.viewport;
    let visible = vp.visible_world_rect(screen);
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    if state.canvas_tool != CanvasTool::WarpDeform {
        draw_fill_layers(painter, state, preview, &selected);
    }
    for shape in state.display.shapes() {
        if state
            .text_editor
            .as_ref()
            .is_some_and(|editor| editor.shape_id == Some(shape.id))
        {
            continue;
        }
        let is_selected = selected.contains(&shape.id);
        if state.canvas_tool == CanvasTool::WarpDeform
            && is_selected
            && state
                .document
                .shape(shape.id)
                .is_some_and(|shape| !matches!(shape.kind, ShapeKind::Image(_)))
        {
            continue;
        }
        let moving = preview.filter(|_| is_selected);
        let bounds = moving.map_or(shape.bounds, |t| t.transform_rect(&shape.bounds));
        if !bounds.intersects(&visible) {
            continue;
        }
        if let Some(pf_core::ShapeKind::Image(image)) =
            state.document.shape(shape.id).map(|s| &s.kind)
        {
            if let Some(texture) = state.raster_textures.get(&shape.id) {
                let transform = state
                    .document
                    .shape(shape.id)
                    .map(|s| s.transform)
                    .unwrap_or(Transform::identity());
                let transform = moving.map_or(transform, |delta| transform.then(delta));
                let corners = [
                    (Point::new(0.0, image.height_mm()), egui::pos2(0.0, 0.0)),
                    (
                        Point::new(image.width_mm(), image.height_mm()),
                        egui::pos2(1.0, 0.0),
                    ),
                    (Point::new(image.width_mm(), 0.0), egui::pos2(1.0, 1.0)),
                    (Point::new(0.0, 0.0), egui::pos2(0.0, 1.0)),
                ];
                let mut mesh = egui::Mesh::with_texture(texture.id());
                for (world, uv) in corners {
                    let screen_point = to_pos(vp.to_screen(transform.apply_point(world)));
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: screen_point,
                        uv,
                        color: Color32::WHITE,
                    });
                }
                mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                painter.add(egui::Shape::mesh(mesh));
            }
            continue;
        }
        let [r, g, b] = shape.color;
        let color = if state
            .measurement
            .as_ref()
            .is_some_and(|measurement| measurement.shape_id == Some(shape.id))
        {
            Color32::from_rgb(0, 180, 80)
        } else {
            Color32::from_rgb(r, g, b)
        };
        let fill_layer = state
            .document
            .shape(shape.id)
            .and_then(|shape| state.document.layer(shape.layer_id))
            .is_some_and(|layer| layer.mode == LayerMode::Fill);
        let grouped = is_selected && state.document.is_grouped_shape(shape.id);
        for polyline in &shape.polylines {
            if fill_layer && polyline.closed && !is_selected {
                continue;
            }
            let points: Vec<Pos2> = polyline
                .points
                .iter()
                .map(|&p| {
                    let world = moving.map_or(p, |t| t.apply_point(p));
                    to_pos(vp.to_screen(world))
                })
                .collect();
            if is_selected {
                let (dash, gap) = if grouped { (1.0, 2.0) } else { (4.0, 3.0) };
                painter.extend(egui::Shape::dashed_line(
                    &points,
                    Stroke::new(1.5, color),
                    dash,
                    gap,
                ));
            } else {
                painter.add(egui::Shape::line(points, Stroke::new(1.0, color)));
            }
        }
    }
}

/// Fill operations combine closed contours on each Fill layer with the same
/// fill rule that is used to generate that layer's laser hatch paths.
fn draw_fill_layers(
    painter: &Painter,
    state: &AppState,
    preview: Option<Transform>,
    selected: &HashSet<ShapeId>,
) {
    for layer in state
        .document
        .layers()
        .iter()
        .filter(|layer| layer.mode == LayerMode::Fill)
    {
        for shape_ids in state
            .document
            .fill_shape_groups(layer.id, layer.fill_settings.grouping)
        {
            let group_shapes: HashSet<_> = shape_ids.into_iter().collect();
            let mut contours = Vec::new();
            for cached in state.display.shapes() {
                if !group_shapes.contains(&cached.id) {
                    continue;
                }
                let Some(shape) = state.document.shape(cached.id) else {
                    continue;
                };
                if matches!(shape.kind, ShapeKind::Image(_)) {
                    continue;
                }
                let moving = preview.filter(|_| selected.contains(&shape.id));
                for polyline in cached
                    .polylines
                    .iter()
                    .filter(|polyline| polyline.closed && polyline.points.len() >= 4)
                {
                    let ring = LineString::new(
                        polyline
                            .points
                            .iter()
                            .map(|point| {
                                let point = moving
                                    .map_or(*point, |transform| transform.apply_point(*point));
                                Coord {
                                    x: point.x,
                                    y: point.y,
                                }
                            })
                            .collect(),
                    );
                    contours.push(Polygon::new(ring, Vec::new()));
                }
            }
            if !contours.is_empty() {
                let geo_rule = match layer.fill_settings.rule {
                    pf_core::FillRule::EvenOdd => GeoFillRule::EvenOdd,
                    pf_core::FillRule::NonZero => GeoFillRule::NonZero,
                };
                let paths = MultiPolygon(contours);
                let geometry = paths.boolean_op_with_fill_rule(
                    &MultiPolygon(Vec::new()),
                    OpType::Union,
                    geo_rule,
                );
                let color = Color32::from_rgb(layer.color[0], layer.color[1], layer.color[2]);
                draw_fill_geometry(painter, &geometry, &state.viewport, color);
            }
        }
    }
}

fn draw_fill_geometry(
    painter: &Painter,
    geometry: &MultiPolygon<f64>,
    viewport: &Viewport,
    color: Color32,
) {
    let mut mesh = egui::Mesh::default();
    for polygon in &geometry.0 {
        for triangle in polygon.earcut_triangles() {
            let base = mesh.vertices.len() as u32;
            for coord in [triangle.v1(), triangle.v2(), triangle.v3()] {
                let position = viewport.to_screen(Point::new(coord.x, coord.y));
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: to_pos(position),
                    uv: egui::Pos2::ZERO,
                    color,
                });
            }
            mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
            let points: Vec<Pos2> = ring
                .coords()
                .map(|coord| to_pos(viewport.to_screen(Point::new(coord.x, coord.y))))
                .collect();
            if points.len() > 1 {
                painter.add(egui::Shape::closed_line(points, Stroke::new(1.0, color)));
            }
        }
    }
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

fn sync_raster_textures(ctx: &egui::Context, state: &mut AppState) {
    let image_ids: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter_map(|shape| matches!(&shape.kind, pf_core::ShapeKind::Image(_)).then_some(shape.id))
        .collect();
    let existing: HashSet<_> = image_ids.iter().copied().collect();
    state.raster_textures.retain(|id, _| existing.contains(id));
    state
        .raster_texture_keys
        .retain(|id, _| existing.contains(id));
    for id in image_ids {
        let Some(shape) = state.document.shape(id) else {
            continue;
        };
        let pf_core::ShapeKind::Image(image) = &shape.kind else {
            continue;
        };
        let key = crate::image_tools::texture_key(id, image, shape.transform, state);
        if state.raster_texture_keys.get(&id) == Some(&key) {
            continue;
        }
        let rgba = crate::image_tools::render_for_canvas(image, shape.transform, state);
        let size = [rgba.width() as usize, rgba.height() as usize];
        let pixels = rgba.into_raw();
        let color = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
        state.raster_textures.remove(&id);
        let texture = ctx.load_texture(
            format!("raster-{}", id.0),
            color,
            egui::TextureOptions::LINEAR,
        );
        state.raster_textures.insert(id, texture);
        state.raster_texture_keys.insert(id, key);
    }
}

/// A crosshair where the connected machine's laser head is. Machine
/// coordinates equal document coordinates (bottom-left origin).
fn draw_laser_head(painter: &Painter, state: &AppState) {
    let Some([x, y, _]) = state.device.snapshot.machine_position_mm() else {
        return;
    };
    let center = to_pos(state.viewport.to_screen(Point::new(x, y)));
    let stroke = Stroke::new(1.5, LASER_HEAD_COLOR);
    let r = LASER_HEAD_PX;
    painter.circle_stroke(center, r * 0.6, stroke);
    painter.line_segment(
        [center - egui::vec2(r, 0.0), center + egui::vec2(r, 0.0)],
        stroke,
    );
    painter.line_segment(
        [center - egui::vec2(0.0, r), center + egui::vec2(0.0, r)],
        stroke,
    );
}

/// The planned job over the canvas: cuts in their layer color, travel moves
/// dashed. Toolpaths are in machine coordinates, so they are shifted back by
/// the job origin.
fn draw_toolpaths(painter: &Painter, state: &AppState) {
    let Some(Ok(preview)) = state.preview.result() else {
        return;
    };
    let vp = &state.viewport;
    let zero = state.job_options.origin.document_zero();
    let screen = |p: Point| to_pos(vp.to_screen(Point::new(p.x + zero.x, p.y + zero.y)));
    let colors: HashMap<LayerId, [u8; 3]> = state
        .document
        .layers()
        .iter()
        .map(|l| (l.id, l.color))
        .collect();

    for (layer, points) in &preview.cuts {
        let [r, g, b] = colors.get(layer).copied().unwrap_or([0, 0, 0]);
        let points: Vec<_> = points.iter().map(|&p| screen(p)).collect();
        painter.add(egui::Shape::line(
            points,
            Stroke::new(2.0, Color32::from_rgb(r, g, b)),
        ));
    }
    for (_, points) in &preview.bridges {
        let points: Vec<_> = points.iter().map(|&p| screen(p)).collect();
        painter.extend(egui::Shape::dashed_line(
            &points,
            Stroke::new(2.0, Color32::from_rgb(245, 170, 40)),
            4.0,
            3.0,
        ));
    }
    for (layer, bounds) in &preview.raster_bounds {
        let [r, g, b] = colors.get(layer).copied().unwrap_or([0, 0, 0]);
        let corners = [
            Point::new(bounds.min.x, bounds.min.y),
            Point::new(bounds.max.x, bounds.min.y),
            Point::new(bounds.max.x, bounds.max.y),
            Point::new(bounds.min.x, bounds.max.y),
        ]
        .into_iter()
        .map(screen)
        .collect();
        painter.add(egui::Shape::closed_line(
            corners,
            Stroke::new(1.5, Color32::from_rgb(r, g, b)),
        ));
    }
    if state.show_travels {
        for &(from, to) in &preview.travels {
            painter.extend(egui::Shape::dashed_line(
                &[screen(from), screen(to)],
                Stroke::new(1.0, TRAVEL_COLOR),
                4.0,
                4.0,
            ));
        }
    }
}

fn draw_selection_frame(painter: &Painter, state: &AppState, preview: Option<Transform>) {
    let Some(bounds) = display_bounds(state) else {
        return;
    };
    let bounds = preview.map_or(bounds, |t| t.transform_rect(&bounds));
    let vp = &state.viewport;
    let frame = egui::Rect::from_two_pos(
        to_pos(vp.to_screen(bounds.min)),
        to_pos(vp.to_screen(bounds.max)),
    );
    let stroke = Stroke::new(1.0, SELECTION_COLOR);
    painter.rect_stroke(frame, 0.0, stroke, egui::StrokeKind::Middle);
    if state.interaction != Interaction::Idle {
        return;
    }

    let rotate_offset = ROTATE_OFFSET_PX / vp.zoom();
    let top = to_pos(vp.to_screen(handle_position(bounds, Handle::N, rotate_offset)));
    let knob = to_pos(vp.to_screen(handle_position(bounds, Handle::Rotate, rotate_offset)));
    painter.line_segment([top, knob], stroke);
    painter.circle(knob, HANDLE_SIZE_PX / 2.0, Color32::WHITE, stroke);
    for handle in Handle::ALL {
        if handle == Handle::Rotate {
            continue;
        }
        let center = to_pos(vp.to_screen(handle_position(bounds, handle, rotate_offset)));
        let square = egui::Rect::from_center_size(center, egui::Vec2::splat(HANDLE_SIZE_PX));
        painter.rect_filled(square, 0.0, Color32::WHITE);
        painter.rect_stroke(square, 0.0, stroke, egui::StrokeKind::Inside);
    }
}

fn draw_marquee(painter: &Painter, vp: &Viewport, start: Point, end: Point) {
    let color = match marquee_mode(start, end) {
        MarqueeMode::Window => SELECTION_COLOR,
        MarqueeMode::Crossing => CROSSING_COLOR,
    };
    let rect = egui::Rect::from_two_pos(to_pos(vp.to_screen(start)), to_pos(vp.to_screen(end)));
    painter.rect_filled(rect, 0.0, color.gamma_multiply(0.1));
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, color), egui::StrokeKind::Middle);
}

fn draw_frame_time(ui: &egui::Ui, painter: &Painter, rect: egui::Rect) {
    let ms = ui.input(|i| i.stable_dt) * 1000.0;
    painter.text(
        rect.left_top() + egui::vec2(8.0, 8.0),
        egui::Align2::LEFT_TOP,
        format!("{ms:.1} ms/frame"),
        egui::FontId::monospace(12.0),
        Color32::YELLOW,
    );
}

fn to_pos(p: Point) -> Pos2 {
    Pos2::new(p.x as f32, p.y as f32)
}

fn to_point(p: Pos2) -> Point {
    Point::new(f64::from(p.x), f64::from(p.y))
}

fn to_rect(r: egui::Rect) -> Rect {
    Rect::new(to_point(r.min), to_point(r.max))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_core::{Command, Document, RectShape, ShapeKind};

    /// Pixel tolerances become tenths of a millimeter at this zoom.
    const ZOOM: f64 = 10.0;

    /// Two 10×10 squares at (10,10) and (40,10).
    fn state_with_squares() -> (AppState, ShapeId, ShapeId) {
        let mut doc = Document::new();
        let layer = doc.add_layer("Cut", [0, 0, 0]).unwrap();
        let square = || ShapeKind::Rect(RectShape::new(10.0, 10.0, 0.0).unwrap());
        doc.add_shape(square(), Transform::translate(10.0, 10.0), layer)
            .unwrap();
        doc.add_shape(square(), Transform::translate(40.0, 10.0), layer)
            .unwrap();
        let mut state = AppState::new();
        state
            .history
            .apply(&mut state.document, Command::ImportDocument(doc))
            .unwrap();
        state.selection.clear();
        state.viewport = Viewport::new(Point::ORIGIN, ZOOM);
        state
            .display
            .sync(&state.document, state.history.revision());
        let ids = state.document.shapes();
        let (a, b) = (ids[0].id, ids[1].id);
        (state, a, b)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn rectangle_tool_creates_a_shape_and_undo_removes_it() {
        let mut state = AppState::new();
        state.canvas_tool = CanvasTool::Rectangle;
        state.interaction = Interaction::DrawShape {
            tool: CanvasTool::Rectangle,
            start: p(20.0, 30.0),
            from_center: false,
        };
        finish_drag(&mut state, p(10.0, 12.0), false);

        assert_eq!(state.document.shapes().len(), 1);
        assert_eq!(state.document.layers().len(), 1);
        assert_eq!(state.selection, vec![state.document.shapes()[0].id]);
        assert!(
            state.document.shapes()[0]
                .bounds()
                .unwrap()
                .approx_eq(&Rect::new(p(10.0, 12.0), p(20.0, 30.0)), 1e-9)
        );
        assert_eq!(state.history.undo_label(), Some("Draw shape"));

        actions::undo(&mut state);
        assert!(state.document.shapes().is_empty());
        assert!(state.document.layers().is_empty());
    }

    #[test]
    fn ellipse_tool_uses_selected_layer_and_shift_constrains_to_circle() {
        let (mut state, _, _) = state_with_squares();
        let layer = state.document.layers()[0].id;
        state.selected_layer = Some(layer);
        state.canvas_tool = CanvasTool::Ellipse;
        state.interaction = Interaction::DrawShape {
            tool: CanvasTool::Ellipse,
            start: p(5.0, 10.0),
            from_center: false,
        };
        finish_drag(&mut state, p(15.0, 20.0), true);

        let shape = &state.document.shapes()[2];
        assert_eq!(shape.layer_id, layer);
        assert!(matches!(
            shape.kind,
            ShapeKind::Ellipse(ellipse)
                if (ellipse.rx() - 5.0).abs() < 1e-9 && (ellipse.ry() - 5.0).abs() < 1e-9
        ));
        assert!(
            shape
                .bounds()
                .unwrap()
                .approx_eq(&Rect::new(p(5.0, 10.0), p(15.0, 20.0)), 1e-9)
        );
        assert_eq!(state.selection, vec![shape.id]);
    }

    fn translation(state: &AppState, id: ShapeId) -> (f64, f64) {
        let t = state.document.shape(id).unwrap().transform;
        (t.e, t.f)
    }

    #[test]
    fn click_selects_toggles_and_clears() {
        let (mut state, a, b) = state_with_squares();
        click_select(&mut state, p(10.0, 15.0), false);
        assert_eq!(state.selection, vec![a]);
        click_select(&mut state, p(50.0, 15.0), true);
        assert_eq!(state.selection, vec![a, b]);
        click_select(&mut state, p(10.0, 15.0), true);
        assert_eq!(state.selection, vec![b]);
        click_select(&mut state, p(100.0, 100.0), true);
        assert_eq!(state.selection, vec![b]);
        click_select(&mut state, p(100.0, 100.0), false);
        assert!(state.selection.is_empty());
    }

    #[test]
    fn dragging_an_unselected_shape_selects_and_moves_it() {
        let (mut state, a, b) = state_with_squares();
        state.selection = vec![b];
        state.interaction = begin_drag(&mut state, p(10.0, 12.0), false);
        assert_eq!(
            state.interaction,
            Interaction::Move {
                start: p(10.0, 12.0)
            }
        );
        assert_eq!(state.selection, vec![a]);
        finish_drag(&mut state, p(15.0, 20.0), false);
        assert_eq!(state.interaction, Interaction::Idle);
        assert_eq!(translation(&state, a), (15.0, 18.0));
        assert_eq!(translation(&state, b), (40.0, 10.0));
        assert_eq!(state.history.undo_label(), Some("Transform"));
    }

    #[test]
    fn drag_inside_the_selection_moves_everything_selected() {
        let (mut state, a, b) = state_with_squares();
        state.selection = vec![a, b];
        // Empty space between the squares, but inside the selection bounds.
        let interaction = begin_drag(&mut state, p(30.0, 15.0), false);
        assert_eq!(
            interaction,
            Interaction::Move {
                start: p(30.0, 15.0)
            }
        );
        state.interaction = interaction;
        finish_drag(&mut state, p(30.0, 5.0), false);
        assert_eq!(translation(&state, a), (10.0, 0.0));
        assert_eq!(translation(&state, b), (40.0, 0.0));
    }

    #[test]
    fn handles_start_scale_and_rotate() {
        let (mut state, a, _) = state_with_squares();
        state.selection = vec![a];
        let ne = begin_drag(&mut state, p(20.0, 20.0), false);
        assert!(matches!(
            ne,
            Interaction::Scale {
                handle: Handle::NE,
                ..
            }
        ));
        let knob = p(15.0, 20.0 + ROTATE_OFFSET_PX / ZOOM);
        let rotate = begin_drag(&mut state, knob, false);
        assert_eq!(
            rotate,
            Interaction::Rotate {
                start: knob,
                center: p(15.0, 15.0)
            }
        );

        // Doubling via the NE handle keeps the SW corner at (10, 10).
        state.interaction = ne;
        finish_drag(&mut state, p(30.0, 30.0), false);
        let bounds = state.document.shape(a).unwrap().bounds().unwrap();
        assert!(bounds.approx_eq(&Rect::new(p(10.0, 10.0), p(30.0, 30.0)), 1e-9));
    }

    #[test]
    fn marquee_direction_picks_window_or_crossing() {
        let (mut state, a, b) = state_with_squares();
        // Left to right around `a` only, ending inside `b`.
        state.interaction = begin_drag(&mut state, p(5.0, 5.0), false);
        assert_eq!(
            state.interaction,
            Interaction::Marquee { start: p(5.0, 5.0) }
        );
        finish_drag(&mut state, p(45.0, 25.0), false);
        assert_eq!(state.selection, vec![a]);
        // Right to left over the same area also catches `b`.
        state.interaction = Interaction::Marquee {
            start: p(45.0, 25.0),
        };
        finish_drag(&mut state, p(5.0, 5.0), false);
        assert_eq!(state.selection, vec![a, b]);
        // Shift adds without duplicates.
        state.selection = vec![b];
        state.interaction = Interaction::Marquee { start: p(5.0, 5.0) };
        finish_drag(&mut state, p(45.0, 25.0), true);
        assert_eq!(state.selection, vec![b, a]);
    }

    #[test]
    fn shift_snaps_rotation_and_keeps_aspect() {
        let center = p(0.0, 0.0);
        let rotate = Interaction::Rotate {
            start: p(10.0, 0.0),
            center,
        };
        // 50° snaps to 45°.
        let to = p(50f64.to_radians().cos(), 50f64.to_radians().sin());
        let snapped = drag_delta(&rotate, to, true).unwrap();
        assert!(snapped.approx_eq(&Transform::rotate(45f64.to_radians()), 1e-9));
        let free = drag_delta(&rotate, to, false).unwrap();
        assert!(free.approx_eq(&Transform::rotate(50f64.to_radians()), 1e-9));

        let bounds = Rect::new(p(0.0, 0.0), p(20.0, 10.0));
        let scale = Interaction::Scale {
            handle: Handle::NE,
            start: p(20.0, 10.0),
            bounds,
        };
        let kept = drag_delta(&scale, p(40.0, 11.0), true).unwrap();
        let r = kept.transform_rect(&bounds);
        assert!((r.width() / r.height() - 2.0).abs() < 1e-9);
        assert_eq!(drag_delta(&Interaction::Idle, p(1.0, 1.0), true), None);
    }

    #[test]
    fn cursor_reflects_handles_and_drags() {
        let (mut state, a, _) = state_with_squares();
        let screen = |x, y| Some(state.viewport.to_screen(p(x, y)));
        assert_eq!(cursor_for(&state, screen(15.0, 15.0)), None);
        state.selection = vec![a];
        assert_eq!(
            cursor_for(&state, screen(20.0, 15.0)),
            Some(CursorIcon::ResizeHorizontal)
        );
        assert_eq!(
            cursor_for(&state, screen(14.0, 14.0)),
            Some(CursorIcon::Move)
        );
        state.interaction = Interaction::Move { start: p(0.0, 0.0) };
        assert_eq!(cursor_for(&state, None), Some(CursorIcon::Grabbing));
    }

    /// CPU side of the spec's 60 FPS target: a full egui frame of the canvas
    /// plus tessellation, panning every frame. GPU upload is not measured.
    #[test]
    #[ignore = "perf check: cargo test -p pf-app --release -- --ignored --nocapture"]
    fn canvas_frame_with_10k_segments_fits_the_60_fps_budget() {
        use std::time::{Duration, Instant};

        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../pf-io/tests/fixtures/perf_10k.svg"
        );
        let bytes = std::fs::read(path).unwrap();
        let svg = pf_io::import_svg(&bytes, &pf_io::SvgImportOptions::default()).unwrap();
        let mut state = AppState::new();
        let command = Command::ImportDocument(svg.document);
        state.history.apply(&mut state.document, command).unwrap();

        let ctx = egui::Context::default();
        let frame = |state: &mut AppState| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_canvas(ui, state));
            });
            // No renderer here to upload font textures to.
            output.textures_delta.clear();
            ctx.tessellate(output.shapes, output.pixels_per_point)
        };
        let time_frames = |state: &mut AppState, label: &str| {
            // Warm-up builds the display cache and fits the view.
            frame(state);
            let frames = 120;
            let start = Instant::now();
            for _ in 0..frames {
                state.viewport.pan(Vec2::new(1.0, 0.5));
                assert!(!frame(state).is_empty());
            }
            let per_frame = start.elapsed() / frames;
            println!("canvas frame with 10k segments, {label}: {per_frame:?}");
            assert!(per_frame < Duration::from_micros(16_667));
        };

        time_frames(&mut state, "nothing selected");
        actions::select_all(&mut state);
        state.interaction = Interaction::Move {
            start: Point::ORIGIN,
        };
        time_frames(&mut state, "all selected, moving");
        state.show_preview = true;
        time_frames(&mut state, "all selected, moving, preview overlay");
    }

    #[test]
    fn canvas_renders_headless_with_the_preview_overlay() {
        let (mut state, a, _) = state_with_squares();
        state.show_preview = true;
        state.selection = vec![a];
        let revision = state.history.revision();
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_canvas(ui, &mut state));
            });
            // No renderer here to upload font textures to.
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty());
        }
        let preview = state.preview.result().unwrap().as_ref().unwrap();
        assert_eq!(preview.cuts.len(), 2);
        // Drawing never edits the document.
        assert_eq!(state.history.revision(), revision);
    }

    #[test]
    fn the_laser_head_is_drawn_only_when_its_position_is_known() {
        let ctx = egui::Context::default();
        let shapes_drawn = |state: &mut AppState| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| show_canvas(ui, state));
            });
            // No renderer here to upload font textures to.
            output.textures_delta.clear();
            output.shapes.len()
        };
        let mut state = AppState::new();
        let without = shapes_drawn(&mut state);
        let report = pf_device::parse_status("<Idle|MPos:50.000,40.000,0.000|FS:0,0>").unwrap();
        let positions = report.positions(None);
        state
            .device
            .snapshot
            .apply(&pf_device::DeviceEvent::Status { report, positions });
        // A circle and two lines.
        assert_eq!(shapes_drawn(&mut state), without + 3);
    }

    #[test]
    fn grid_lines_cover_the_range_and_mark_majors() {
        let lines: Vec<(f64, bool)> = grid_lines(-3.0, 25.0, 5.0).collect();
        let xs: Vec<f64> = lines.iter().map(|l| l.0).collect();
        assert_eq!(xs, vec![0.0, 5.0, 10.0, 15.0, 20.0, 25.0]);
        assert!(lines[0].1);
        assert!(!lines[1].1);
    }
}
