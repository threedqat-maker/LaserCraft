//! Shape modifiers and their menu controls.

use std::collections::{HashMap, HashSet};

use egui::Ui;
use egui::{Color32, Pos2, Sense, Stroke, StrokeKind, vec2};
use geo::Contains;
use geo::algorithm::bool_ops::{BooleanOps, FillRule, OpType};
use geo::algorithm::buffer::{Buffer, BufferStyle, LineJoin};
use geo::{Coord, LineString, MultiPolygon, Point as GeoPoint, Polygon, Simplify};
use pf_core::{
    Command, Group, GroupId, GroupMember, LayerId, LayerMode, Path, Point, Segment, Shape, ShapeId,
    ShapeKind, SubPath, Transform, Vec2, flatten_path,
};

use crate::actions;
use crate::state::{
    AppState, ArrayDialogKind, ArraySpacingMode, BooleanOperation, CanvasTool, CopyPathSpacingMode,
    NodeRef, OffsetCornerStyle, OffsetDirection, StatusLevel,
};

const FLATTEN_TOLERANCE_MM: f64 = 0.03;

/// Horizontal tools row for quick access to modifiers and transform operations.
/// Their detailed settings remain available from the Modifiers menu.
pub fn show_toolbar(ui: &mut Ui, state: &mut AppState) {
    ui.horizontal_wrapped(|ui| {
    ui.label("Tools");
    ui.separator();
    let items = [
        (
            ToolbarModifier::Offset,
            "Offset: select one or more closed shapes, click this icon to open settings, choose distance and direction, then click Create offset.",
        ),
        (
            ToolbarModifier::Weld,
            "Weld: select two or more closed shapes, then click to merge their outlines into one shape.",
        ),
        (
            ToolbarModifier::Union,
            "Boolean union: select exactly two closed shapes to combine them.",
        ),
        (
            ToolbarModifier::Subtract,
            "Boolean subtract: select two shapes; the first selected shape is reduced by the second.",
        ),
        (
            ToolbarModifier::Intersect,
            "Boolean intersect: select exactly two shapes to keep only their overlapping area.",
        ),
        (
            ToolbarModifier::RectArray,
            "Rectangular array: select objects, set rows, columns, and gaps in Modifiers, then click to create copies.",
        ),
        (
            ToolbarModifier::CircularArray,
            "Circular array: select objects, choose the copy count in Modifiers, then click to arrange copies around their bounds center.",
        ),
        (
            ToolbarModifier::CopyAlongPath,
            "Copy Along Path: select one vector object or group first, then an individual vector path last.",
        ),
        (ToolbarModifier::SameWidth, "Make Same Width: match selection items to the last-selected item's width. Shift-click keeps each aspect ratio."),
        (ToolbarModifier::SameHeight, "Make Same Height: match selection items to the last-selected item's height. Shift-click keeps each aspect ratio."),
        (ToolbarModifier::ResizeSlots, "Resize Slots & Tabs: find sharp slot/tab edges by the existing material thickness, preview, then adjust depth, width, or tab height."),
        (
            ToolbarModifier::Round,
            "Radius / Fillet: click corners to add a positive radius, use a negative radius for a bite, or click an existing arc to sharpen it. Press Enter to apply. Esc cancels.",
        ),
        (
            ToolbarModifier::FlipHorizontal,
            "Flip Horizontal: mirror the selection left-to-right around its center.",
        ),
        (
            ToolbarModifier::FlipVertical,
            "Flip Vertical: mirror the selection top-to-bottom around its center.",
        ),
        (
            ToolbarModifier::MirrorLine,
            "Mirror Across Line: select the objects first, then a straight two-node line last. Creates mirrored copies.",
        ),
        (
            ToolbarModifier::CutShapes,
            "Cut Shapes: select closed vector shapes to split, then select an ungrouped closed cutter last.",
        ),
    ];
    for (tool, label) in items {
        let enabled = match tool {
            ToolbarModifier::Offset => true,
            ToolbarModifier::RectArray
            | ToolbarModifier::CircularArray
            | ToolbarModifier::Round => !state.selection.is_empty(),
            ToolbarModifier::FlipHorizontal | ToolbarModifier::FlipVertical => {
                !state.selection.is_empty()
            }
            ToolbarModifier::MirrorLine => can_mirror_across_line(state),
            ToolbarModifier::CutShapes => can_cut_shapes(state),
            ToolbarModifier::CopyAlongPath => can_copy_along_path(state),
            ToolbarModifier::SameWidth | ToolbarModifier::SameHeight => can_match_size(state),
            ToolbarModifier::ResizeSlots => !state.selection.is_empty(),
            ToolbarModifier::Weld => can_weld(state),
            ToolbarModifier::Union | ToolbarModifier::Subtract | ToolbarModifier::Intersect => {
                can_boolean(state)
            }
        };
        let (rect, response) = ui.allocate_exact_size(vec2(34.0, 30.0), Sense::click());
        if tool == ToolbarModifier::Round && state.canvas_tool == CanvasTool::RoundCorners {
            ui.painter()
                .rect_filled(rect.shrink(1.0), 4.0, ui.visuals().selection.bg_fill);
        }
        let color = if enabled {
            if tool == ToolbarModifier::Round && state.canvas_tool == CanvasTool::RoundCorners {
                Color32::WHITE
            } else {
                ui.visuals().text_color()
            }
        } else {
            ui.visuals().weak_text_color()
        };
        draw_modifier_icon(ui.painter(), rect, tool, color);
        let response = response.on_hover_text(label);
        let clicked = response.clicked();
        if clicked && enabled {
            if !matches!(tool, ToolbarModifier::Round)
                && state.canvas_tool == CanvasTool::RoundCorners
            {
                state.canvas_tool = CanvasTool::Select;
                state.rounding_nodes.clear();
            }
            match tool {
                ToolbarModifier::Offset => state.modifier_offset_dialog_open = true,
                ToolbarModifier::Weld => weld_selected(state),
                ToolbarModifier::Union => open_boolean_assistant(state, BooleanOperation::Union),
                ToolbarModifier::Subtract => open_boolean_assistant(state, BooleanOperation::Subtract),
                ToolbarModifier::Intersect => open_boolean_assistant(state, BooleanOperation::Intersect),
                ToolbarModifier::RectArray => open_array_dialog(state, ArrayDialogKind::Grid),
                ToolbarModifier::CircularArray => open_array_dialog(state, ArrayDialogKind::Circular),
                ToolbarModifier::Round => toggle_corner_rounding(state),
                ToolbarModifier::FlipHorizontal => flip_selection_horizontal(state),
                ToolbarModifier::FlipVertical => flip_selection_vertical(state),
                ToolbarModifier::MirrorLine => mirror_across_selected_line(state),
                ToolbarModifier::CutShapes => cut_shapes(state),
                ToolbarModifier::CopyAlongPath => state.copy_path_dialog_open = true,
                ToolbarModifier::SameWidth => make_same_size(state, true, ui.input(|input| input.modifiers.shift)),
                ToolbarModifier::SameHeight => make_same_size(state, false, ui.input(|input| input.modifiers.shift)),
                ToolbarModifier::ResizeSlots => state.resize_slots_dialog_open = true,
            }
        }
    }
    ui.separator();
    arrangement_toolbar_menus(ui, state);
    let nest_enabled = state.selection.len() >= 2;
    if ui.add_enabled(nest_enabled, egui::Button::new("▦ Nest")).on_hover_text("Pack selected parts inside a selected rectangle").clicked() {
        state.nesting_notice = None;
        state.nesting_dialog_open = true;
    }
    ui.separator();
    ui.label("Radius:");
    ui.add_sized(
        vec2(66.0, 22.0),
        egui::DragValue::new(&mut state.modifier_corner_radius_mm)
            .speed(0.1)
            .range(-100.0..=100.0)
            .fixed_decimals(1)
            .suffix(" mm"),
    )
    .on_hover_text("Corner radius in millimeters. Click the Round Corners icon, select vertices, then press Enter to apply this radius.");
    });
}

pub fn show_offset_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.modifier_offset_dialog_open {
        state.offset_preview_paths.clear();
        return;
    }
    let mut open = state.modifier_offset_dialog_open;
    let mut apply = false;
    let mut cancel = false;
    egui::Window::new("Offset Shapes")
        .open(&mut open)
        .default_size(vec2(420.0, 470.0))
        .resizable(true)
        .show(ctx, |ui| {
            ui.label("Create an offset from the selected vector shapes.");
            ui.horizontal(|ui| {
                ui.label("Distance");
                ui.add(egui::DragValue::new(&mut state.modifier_offset_mm)
                    .speed(0.25).range(0.1..=1000.0).fixed_decimals(1).suffix(" mm"));
            });
            ui.horizontal(|ui| {
                ui.label("Direction");
                ui.radio_value(&mut state.modifier_offset_direction, OffsetDirection::Outward, "Outward");
                ui.radio_value(&mut state.modifier_offset_direction, OffsetDirection::Inward, "Inward");
                ui.radio_value(&mut state.modifier_offset_direction, OffsetDirection::Both, "Both");
            });
            ui.horizontal(|ui| {
                ui.label("Corner style");
                ui.radio_value(&mut state.modifier_offset_corner_style, OffsetCornerStyle::Rounded, "Round");
                ui.radio_value(&mut state.modifier_offset_corner_style, OffsetCornerStyle::Bevel, "Bevel");
                ui.radio_value(&mut state.modifier_offset_corner_style, OffsetCornerStyle::Corner, "Corner");
            });
            ui.separator();
            ui.label("Options");
            ui.checkbox(&mut state.modifier_offset_outer_only, "Outer shapes only")
                .on_hover_text("Ignore selected shapes contained inside other selected shapes.");
            ui.checkbox(&mut state.modifier_offset_select_results, "Select resulting objects");
            ui.checkbox(&mut state.modifier_offset_delete_originals, "Delete original objects");
            ui.checkbox(&mut state.modifier_offset_simplify, "Optimize / simplify results");
            if state.modifier_offset_simplify {
                ui.horizontal(|ui| {
                    ui.label("Simplify tolerance");
                    ui.add(egui::DragValue::new(&mut state.modifier_offset_simplify_tolerance_mm)
                        .speed(0.02).range(0.001..=10.0).fixed_decimals(3).suffix(" mm"));
                });
            }
            ui.separator();
            ui.small("Preview appears on the canvas. The same settings are used when creating the result.");
            ui.horizontal(|ui| {
                apply = ui.add_enabled(!state.selection.is_empty(), egui::Button::new("Create offset")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if cancel {
        open = false;
    }
    state.modifier_offset_dialog_open = open;
    if state.modifier_offset_dialog_open {
        state.offset_preview_paths = match compute_offset_results(state) {
            Ok(results) => results.into_iter().map(|(_, _, path)| path).collect(),
            Err(_) => Vec::new(),
        };
    } else {
        state.offset_preview_paths.clear();
    }
    if apply {
        offset_selected(state);
        state.modifier_offset_dialog_open = false;
        state.offset_preview_paths.clear();
    }
}

fn open_boolean_assistant(state: &mut AppState, operation: BooleanOperation) {
    state.boolean_operation = operation;
    state.boolean_dialog_open = true;
    state.boolean_preview_enabled = true;
}

pub fn show_boolean_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.boolean_dialog_open {
        state.boolean_preview_paths.clear();
        return;
    }
    let mut open = state.boolean_dialog_open;
    let mut apply = false;
    let mut cancel = false;
    let mut reset = false;
    let mut hovered_operation = None;
    let validation = boolean_inputs(state).map(|(units, ..)| units);
    egui::Window::new("Boolean Assistant")
        .open(&mut open)
        .default_size(vec2(410.0, 310.0))
        .resizable(true)
        .show(ctx, |ui| {
            match &validation {
                Ok(units) => {
                    ui.label(format!("{} operands selected", units.len()));
                    ui.label(format!("First selected: {} shape(s)", units[0].len()));
                    ui.label(format!("Second selected: {} shape(s)", units[1].len()));
                    ui.small("For Subtract, the second selected operand is removed from the first.");
                }
                Err(message) => {
                    ui.colored_label(Color32::LIGHT_RED, *message);
                }
            }
            ui.separator();
            ui.label("Choose an operation to preview:");
            for (operation, label, description) in [
                (BooleanOperation::Union, "Union", "Merge both operands into one shape."),
                (BooleanOperation::Subtract, "Subtract", "Remove the second selected operand from the first."),
                (BooleanOperation::Intersect, "Intersect", "Keep only the area shared by both operands."),
            ] {
                let response = ui.selectable_value(&mut state.boolean_operation, operation, label)
                    .on_hover_text(description);
                if response.hovered() && validation.is_ok() {
                    hovered_operation = Some(operation);
                }
                if response.clicked() {
                    state.boolean_preview_enabled = true;
                }
            }
            ui.separator();
            ui.small("The colored outline previews the result. The document changes only when you confirm.");
            ui.horizontal(|ui| {
                apply = ui.add_enabled(validation.is_ok() && state.boolean_preview_enabled,
                    egui::Button::new("Apply")).clicked();
                reset = ui.button("Reset preview").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if cancel {
        open = false;
    }
    state.boolean_dialog_open = open;
    if !open {
        state.boolean_preview_enabled = false;
        state.boolean_preview_paths.clear();
        return;
    }
    if reset {
        state.boolean_preview_enabled = false;
        state.boolean_preview_paths.clear();
    } else {
        let preview_operation = hovered_operation.unwrap_or(state.boolean_operation);
        if state.boolean_preview_enabled || hovered_operation.is_some() {
            state.boolean_preview_paths = boolean_result(state, preview_operation)
                .map(|result| vec![path_from_geometry(&result)])
                .unwrap_or_default();
        } else {
            state.boolean_preview_paths.clear();
        }
    }
    if apply {
        boolean_selected(state, state.boolean_operation);
        state.boolean_dialog_open = false;
        state.boolean_preview_enabled = false;
        state.boolean_preview_paths.clear();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarModifier {
    Offset,
    Weld,
    Union,
    Subtract,
    Intersect,
    RectArray,
    CircularArray,
    Round,
    FlipHorizontal,
    FlipVertical,
    MirrorLine,
    CutShapes,
    CopyAlongPath,
    SameWidth,
    SameHeight,
    ResizeSlots,
}

#[derive(Clone, Copy)]
enum AlignTarget {
    Left,
    HorizontalCenter,
    Right,
    Bottom,
    VerticalCenter,
    Top,
    Center,
}

#[derive(Clone, Copy)]
enum DockDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy)]
enum WorkspacePosition {
    Center,
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

fn arrangement_toolbar_menus(ui: &mut Ui, state: &mut AppState) {
    ui.menu_button("⇔", |ui| alignment_menu(ui, state))
        .response
        .on_hover_text("Align selected objects");
    ui.menu_button("↕", |ui| distribution_menu(ui, state))
        .response
        .on_hover_text("Distribute or move selected objects together");
    ui.menu_button("⇥", |ui| docking_menu(ui, state))
        .response
        .on_hover_text("Dock selected objects to workspace edges or nearby objects");
    ui.menu_button("⌖", |ui| workspace_position_menu(ui, state))
        .response
        .on_hover_text("Move selection to a workspace position");
}

pub fn show_arrange_menu(ui: &mut Ui, state: &mut AppState) {
    ui.menu_button("Align", |ui| alignment_menu(ui, state));
    ui.menu_button("Distribute & Move Together", |ui| {
        distribution_menu(ui, state)
    });
    ui.menu_button("Dock", |ui| docking_menu(ui, state));
    ui.menu_button("Move Selected Objects", |ui| {
        workspace_position_menu(ui, state)
    });
    let has_selection = !state.selection.is_empty();
    ui.menu_button("Draw Order", |ui| {
        for (label, movement) in [
            ("Push Forward", actions::DrawOrderMove::Forward),
            ("Push Backward", actions::DrawOrderMove::Backward),
            ("Push to Front", actions::DrawOrderMove::Front),
            ("Push to Back", actions::DrawOrderMove::Back),
        ] {
            if ui
                .add_enabled(has_selection, egui::Button::new(label))
                .clicked()
            {
                actions::move_selection_in_draw_order(state, movement);
                ui.close();
            }
        }
    });
    ui.separator();
    let has_unlocked_selection = state
        .selection
        .iter()
        .any(|id| state.document.shape(*id).is_some_and(|shape| !shape.locked));
    let has_locked_selection = state
        .selection
        .iter()
        .any(|id| state.document.shape(*id).is_some_and(|shape| shape.locked));
    if ui
        .add_enabled(
            has_unlocked_selection,
            egui::Button::new("Lock Selected Shapes"),
        )
        .clicked()
    {
        actions::set_selection_locked(state, true);
        ui.close();
    }
    if ui
        .add_enabled(
            has_locked_selection,
            egui::Button::new("Unlock Selected Shapes"),
        )
        .clicked()
    {
        actions::set_selection_locked(state, false);
        ui.close();
    }
    ui.separator();
    if ui
        .add_enabled(state.selection.len() >= 2, egui::Button::new("Nesting…"))
        .clicked()
    {
        state.nesting_notice = None;
        state.nesting_dialog_open = true;
        ui.close();
    }
}

fn arrangement_menu_button(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    mut action: impl FnMut(&mut AppState),
    state: &mut AppState,
) {
    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
        action(state);
        ui.close();
    }
}

fn alignment_menu(ui: &mut Ui, state: &mut AppState) {
    let enabled = can_match_size(state);
    arrangement_menu_button(
        ui,
        "Align Left",
        enabled,
        |s| align_selection(s, AlignTarget::Left),
        state,
    );
    arrangement_menu_button(
        ui,
        "Align Horizontal Centers",
        enabled,
        |s| align_selection(s, AlignTarget::HorizontalCenter),
        state,
    );
    arrangement_menu_button(
        ui,
        "Align Right",
        enabled,
        |s| align_selection(s, AlignTarget::Right),
        state,
    );
    ui.separator();
    arrangement_menu_button(
        ui,
        "Align Bottom",
        enabled,
        |s| align_selection(s, AlignTarget::Bottom),
        state,
    );
    arrangement_menu_button(
        ui,
        "Align Vertical Centers",
        enabled,
        |s| align_selection(s, AlignTarget::VerticalCenter),
        state,
    );
    arrangement_menu_button(
        ui,
        "Align Top",
        enabled,
        |s| align_selection(s, AlignTarget::Top),
        state,
    );
    ui.separator();
    arrangement_menu_button(
        ui,
        "Align Centers",
        enabled,
        |s| align_selection(s, AlignTarget::Center),
        state,
    );
}

fn distribution_menu(ui: &mut Ui, state: &mut AppState) {
    let enabled = size_selection_units(state).len() >= 3;
    arrangement_menu_button(
        ui,
        "Distribute H-Spaced",
        enabled,
        |s| distribute_selection(s, true, false),
        state,
    );
    arrangement_menu_button(
        ui,
        "Distribute H-Centered",
        enabled,
        |s| distribute_selection(s, true, true),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move H Together",
        enabled,
        |s| move_together(s, true),
        state,
    );
    ui.separator();
    arrangement_menu_button(
        ui,
        "Distribute V-Spaced",
        enabled,
        |s| distribute_selection(s, false, false),
        state,
    );
    arrangement_menu_button(
        ui,
        "Distribute V-Centered",
        enabled,
        |s| distribute_selection(s, false, true),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move V Together",
        enabled,
        |s| move_together(s, false),
        state,
    );
}

fn docking_menu(ui: &mut Ui, state: &mut AppState) {
    let enabled = !state.selection.is_empty();
    arrangement_menu_button(
        ui,
        "Dock Left",
        enabled,
        |s| dock_selection(s, DockDirection::Left),
        state,
    );
    arrangement_menu_button(
        ui,
        "Dock Right",
        enabled,
        |s| dock_selection(s, DockDirection::Right),
        state,
    );
    arrangement_menu_button(
        ui,
        "Dock Up",
        enabled,
        |s| dock_selection(s, DockDirection::Up),
        state,
    );
    arrangement_menu_button(
        ui,
        "Dock Down",
        enabled,
        |s| dock_selection(s, DockDirection::Down),
        state,
    );
    ui.separator();
    ui.checkbox(&mut state.dock_move_as_group, "Move as group");
    ui.checkbox(&mut state.dock_lock_inner_objects, "Lock inner objects");
    ui.horizontal(|ui| {
        ui.label("Padding");
        ui.add(
            egui::DragValue::new(&mut state.dock_padding_mm)
                .range(0.0..=1000.0)
                .speed(0.1)
                .suffix(" mm"),
        );
    });
}

fn workspace_position_menu(ui: &mut Ui, state: &mut AppState) {
    let enabled = !state.selection.is_empty();
    let laser_position_available = enabled
        && state.device.connection.is_some()
        && state.device.snapshot.machine_position_mm().is_some();
    arrangement_menu_button(
        ui,
        "Move to Current Laser Position",
        laser_position_available,
        move_selection_to_laser_position,
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Page Center",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::Center),
        state,
    );
    ui.separator();
    arrangement_menu_button(
        ui,
        "Move to Upper Left",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::TopLeft),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Top",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::Top),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Upper Right",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::TopRight),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Left",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::Left),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Right",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::Right),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Lower Left",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::BottomLeft),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Bottom",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::Bottom),
        state,
    );
    arrangement_menu_button(
        ui,
        "Move to Lower Right",
        enabled,
        |s| move_selection_to_workspace(s, WorkspacePosition::BottomRight),
        state,
    );
}

fn move_selection_to_laser_position(state: &mut AppState) {
    let Some([x, y, _]) = state.device.snapshot.machine_position_mm() else {
        return;
    };
    let units = layout_units(state);
    let Some(bounds) = units
        .iter()
        .map(|(_, bounds)| *bounds)
        .reduce(|a, b| a.union(&b))
    else {
        return;
    };
    let center = bounds.center();
    apply_unit_offsets(
        state,
        &units,
        &vec![(x - center.x, y - center.y); units.len()],
    );
}

fn layout_units(state: &AppState) -> Vec<(Vec<Shape>, pf_core::Rect)> {
    size_selection_units(state)
        .into_iter()
        .map(|(_, _, shapes, bounds)| (shapes, bounds))
        .collect()
}

fn apply_unit_offsets(
    state: &mut AppState,
    units: &[(Vec<Shape>, pf_core::Rect)],
    offsets: &[(f64, f64)],
) {
    let transforms = units
        .iter()
        .zip(offsets)
        .flat_map(|((shapes, _), (dx, dy))| {
            shapes.iter().map(move |shape| {
                (
                    shape.id,
                    shape.transform.then(Transform::translate(*dx, *dy)),
                )
            })
        })
        .collect::<Vec<_>>();
    if !transforms.is_empty()
        && offsets
            .iter()
            .any(|(x, y)| x.abs() > 1e-9 || y.abs() > 1e-9)
    {
        actions::apply(state, Command::SetTransforms(transforms));
    }
}

fn align_selection(state: &mut AppState, target: AlignTarget) {
    let units = layout_units(state);
    if units.len() < 2 {
        return;
    }
    let Some(target_id) = state.selection.last().copied() else {
        return;
    };
    let target_group = state.document.root_group_for_shape(target_id);
    let target_idx = units
        .iter()
        .position(|(shapes, _)| {
            shapes.iter().any(|shape| {
                if let Some(group) = target_group {
                    state.document.root_group_for_shape(shape.id) == Some(group)
                } else {
                    shape.id == target_id
                }
            })
        })
        .unwrap_or(units.len() - 1);
    let target_bounds = units[target_idx].1;
    let mut offsets = vec![(0.0, 0.0); units.len()];
    for (index, (_, bounds)) in units.iter().enumerate() {
        if index == target_idx {
            continue;
        }
        offsets[index] = match target {
            AlignTarget::Left => (target_bounds.min.x - bounds.min.x, 0.0),
            AlignTarget::HorizontalCenter => (target_bounds.center().x - bounds.center().x, 0.0),
            AlignTarget::Right => (target_bounds.max.x - bounds.max.x, 0.0),
            AlignTarget::Bottom => (0.0, target_bounds.min.y - bounds.min.y),
            AlignTarget::VerticalCenter => (0.0, target_bounds.center().y - bounds.center().y),
            AlignTarget::Top => (0.0, target_bounds.max.y - bounds.max.y),
            AlignTarget::Center => (
                target_bounds.center().x - bounds.center().x,
                target_bounds.center().y - bounds.center().y,
            ),
        };
    }
    apply_unit_offsets(state, &units, &offsets);
}

fn distribute_selection(state: &mut AppState, horizontal: bool, centers: bool) {
    let units = layout_units(state);
    if units.len() < 3 {
        return;
    }
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by(|a, b| {
        let ca = units[*a].1.center();
        let cb = units[*b].1.center();
        if horizontal {
            ca.x.total_cmp(&cb.x)
        } else {
            ca.y.total_cmp(&cb.y)
        }
    });
    let n = order.len();
    let first = units[order[0]].1;
    let last = units[order[n - 1]].1;
    let mut offsets = vec![(0.0, 0.0); n];
    if centers {
        let start = if horizontal {
            first.center().x
        } else {
            first.center().y
        };
        let end = if horizontal {
            last.center().x
        } else {
            last.center().y
        };
        let step = (end - start) / (n - 1) as f64;
        for (position, index) in order.iter().enumerate().skip(1).take(n - 2) {
            let bounds = units[*index].1;
            let current = if horizontal {
                bounds.center().x
            } else {
                bounds.center().y
            };
            let delta = start + step * position as f64 - current;
            offsets[*index] = if horizontal {
                (delta, 0.0)
            } else {
                (0.0, delta)
            };
        }
    } else {
        let extent = |bounds: pf_core::Rect| {
            if horizontal {
                bounds.width()
            } else {
                bounds.height()
            }
        };
        let span = if horizontal {
            last.max.x - first.min.x
        } else {
            last.max.y - first.min.y
        };
        let total_size: f64 = order.iter().map(|index| extent(units[*index].1)).sum();
        let gap = (span - total_size) / (n - 1) as f64;
        let mut cursor = if horizontal { first.min.x } else { first.min.y };
        for index in &order {
            let bounds = units[*index].1;
            let current = if horizontal {
                bounds.min.x
            } else {
                bounds.min.y
            };
            let delta = cursor - current;
            offsets[*index] = if horizontal {
                (delta, 0.0)
            } else {
                (0.0, delta)
            };
            cursor += extent(bounds) + gap;
        }
    }
    apply_unit_offsets(state, &units, &offsets);
}

fn move_together(state: &mut AppState, horizontal: bool) {
    let units = layout_units(state);
    if units.len() < 3 {
        return;
    }
    let Some(target_id) = state.selection.last().copied() else {
        return;
    };
    let target_group = state.document.root_group_for_shape(target_id);
    let anchor = units
        .iter()
        .position(|(shapes, _)| {
            shapes.iter().any(|shape| {
                if let Some(group) = target_group {
                    state.document.root_group_for_shape(shape.id) == Some(group)
                } else {
                    shape.id == target_id
                }
            })
        })
        .unwrap_or(units.len() - 1);
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by(|a, b| {
        let ca = units[*a].1.center();
        let cb = units[*b].1.center();
        if horizontal {
            ca.x.total_cmp(&cb.x)
        } else {
            ca.y.total_cmp(&cb.y)
        }
    });
    let anchor_pos = order.iter().position(|i| *i == anchor).unwrap();
    let mut offsets = vec![(0.0, 0.0); units.len()];
    let mut cursor = if horizontal {
        units[anchor].1.min.x
    } else {
        units[anchor].1.min.y
    };
    for pos in (0..anchor_pos).rev() {
        let index = order[pos];
        let bounds = units[index].1;
        let delta = if horizontal {
            cursor - bounds.max.x
        } else {
            cursor - bounds.max.y
        };
        offsets[index] = if horizontal {
            (delta, 0.0)
        } else {
            (0.0, delta)
        };
        cursor = if horizontal {
            bounds.min.x + delta
        } else {
            bounds.min.y + delta
        };
    }
    cursor = if horizontal {
        units[anchor].1.max.x
    } else {
        units[anchor].1.max.y
    };
    for pos in anchor_pos + 1..order.len() {
        let index = order[pos];
        let bounds = units[index].1;
        let delta = if horizontal {
            cursor - bounds.min.x
        } else {
            cursor - bounds.min.y
        };
        offsets[index] = if horizontal {
            (delta, 0.0)
        } else {
            (0.0, delta)
        };
        cursor = if horizontal {
            bounds.max.x + delta
        } else {
            bounds.max.y + delta
        };
    }
    apply_unit_offsets(state, &units, &offsets);
}

fn move_selection_to_workspace(state: &mut AppState, position: WorkspacePosition) {
    let units = layout_units(state);
    if units.is_empty() {
        return;
    }
    let Some(bounds) = units
        .iter()
        .map(|(_, bounds)| *bounds)
        .reduce(|a, b| a.union(&b))
    else {
        return;
    };
    let work = state.profile.work_area();
    let dx = match position {
        WorkspacePosition::TopLeft | WorkspacePosition::Left | WorkspacePosition::BottomLeft => {
            work.min.x - bounds.min.x
        }
        WorkspacePosition::TopRight | WorkspacePosition::Right | WorkspacePosition::BottomRight => {
            work.max.x - bounds.max.x
        }
        WorkspacePosition::Center | WorkspacePosition::Top | WorkspacePosition::Bottom => {
            work.center().x - bounds.center().x
        }
    };
    let dy = match position {
        WorkspacePosition::BottomLeft
        | WorkspacePosition::Bottom
        | WorkspacePosition::BottomRight => work.min.y - bounds.min.y,
        WorkspacePosition::TopLeft | WorkspacePosition::Top | WorkspacePosition::TopRight => {
            work.max.y - bounds.max.y
        }
        WorkspacePosition::Center | WorkspacePosition::Left | WorkspacePosition::Right => {
            work.center().y - bounds.center().y
        }
    };
    apply_unit_offsets(state, &units, &vec![(dx, dy); units.len()]);
}

fn dock_selection(state: &mut AppState, direction: DockDirection) {
    let units = layout_units(state);
    if units.is_empty() {
        return;
    }
    let padding = state.dock_padding_mm.max(0.0);
    let mut clusters: Vec<(Vec<Shape>, pf_core::Rect)> = if state.dock_move_as_group {
        let shapes = units
            .iter()
            .flat_map(|(shapes, _)| shapes.clone())
            .collect::<Vec<_>>();
        let bounds = units
            .iter()
            .map(|(_, bounds)| *bounds)
            .reduce(|a, b| a.union(&b))
            .unwrap();
        vec![(shapes, bounds)]
    } else if state.dock_lock_inner_objects {
        nested_selection_clusters(units)
    } else {
        units
    };
    let selected_ids: HashSet<_> = state.selection.iter().copied().collect();
    let mut obstacles = state
        .document
        .shapes()
        .iter()
        .filter(|shape| !selected_ids.contains(&shape.id))
        .filter_map(Shape::bounds)
        .collect::<Vec<_>>();
    let work = state.profile.work_area();
    let mut offsets = HashMap::<ShapeId, (f64, f64)>::new();
    clusters.sort_by(|a, b| match direction {
        DockDirection::Left => a.1.min.x.total_cmp(&b.1.min.x),
        DockDirection::Right => b.1.max.x.total_cmp(&a.1.max.x),
        DockDirection::Down => a.1.min.y.total_cmp(&b.1.min.y),
        DockDirection::Up => b.1.max.y.total_cmp(&a.1.max.y),
    });
    for (shapes, bounds) in clusters {
        let mut delta = match direction {
            DockDirection::Left => (work.min.x + padding - bounds.min.x, 0.0),
            DockDirection::Right => (work.max.x - padding - bounds.max.x, 0.0),
            DockDirection::Down => (0.0, work.min.y + padding - bounds.min.y),
            DockDirection::Up => (0.0, work.max.y - padding - bounds.max.y),
        };
        for obstacle in &obstacles {
            if rect_contains(*obstacle, bounds) {
                continue;
            }
            match direction {
                DockDirection::Left
                    if bounds.min.y < obstacle.max.y + padding
                        && bounds.max.y > obstacle.min.y - padding
                        && obstacle.max.x <= bounds.min.x =>
                {
                    let dx = obstacle.max.x + padding - bounds.min.x;
                    if dx > delta.0 {
                        delta.0 = dx;
                    }
                }
                DockDirection::Right
                    if bounds.min.y < obstacle.max.y + padding
                        && bounds.max.y > obstacle.min.y - padding
                        && obstacle.min.x >= bounds.max.x =>
                {
                    let dx = obstacle.min.x - padding - bounds.max.x;
                    if dx < delta.0 {
                        delta.0 = dx;
                    }
                }
                DockDirection::Down
                    if bounds.min.x < obstacle.max.x + padding
                        && bounds.max.x > obstacle.min.x - padding
                        && obstacle.max.y <= bounds.min.y =>
                {
                    let dy = obstacle.max.y + padding - bounds.min.y;
                    if dy > delta.1 {
                        delta.1 = dy;
                    }
                }
                DockDirection::Up
                    if bounds.min.x < obstacle.max.x + padding
                        && bounds.max.x > obstacle.min.x - padding
                        && obstacle.min.y >= bounds.max.y =>
                {
                    let dy = obstacle.min.y - padding - bounds.max.y;
                    if dy < delta.1 {
                        delta.1 = dy;
                    }
                }
                _ => {}
            }
        }
        match direction {
            DockDirection::Left => delta.0 = delta.0.min(0.0),
            DockDirection::Right => delta.0 = delta.0.max(0.0),
            DockDirection::Down => delta.1 = delta.1.min(0.0),
            DockDirection::Up => delta.1 = delta.1.max(0.0),
        }
        for shape in shapes {
            offsets.insert(shape.id, delta);
        }
        let moved_bounds = pf_core::Rect::new(
            Point::new(bounds.min.x + delta.0, bounds.min.y + delta.1),
            Point::new(bounds.max.x + delta.0, bounds.max.y + delta.1),
        );
        obstacles.push(moved_bounds);
    }
    let transforms = state
        .selection
        .iter()
        .filter_map(|id| {
            let (dx, dy) = offsets.get(id).copied().unwrap_or((0.0, 0.0));
            state
                .document
                .shape(*id)
                .map(|shape| (shape.id, shape.transform.then(Transform::translate(dx, dy))))
        })
        .collect::<Vec<_>>();
    if transforms.iter().any(|(id, transform)| {
        state
            .document
            .shape(*id)
            .is_some_and(|shape| shape.transform != *transform)
    }) {
        actions::apply(state, Command::SetTransforms(transforms));
    }
}

fn nested_selection_clusters(
    units: Vec<(Vec<Shape>, pf_core::Rect)>,
) -> Vec<(Vec<Shape>, pf_core::Rect)> {
    let mut clusters: Vec<(Vec<Shape>, pf_core::Rect)> = Vec::new();
    for (shapes, bounds) in units {
        let mut merged_shapes = shapes;
        let mut merged_bounds = bounds;
        let mut index = 0;
        while index < clusters.len() {
            let other = clusters[index].1;
            if rect_contains(other, merged_bounds) || rect_contains(merged_bounds, other) {
                let (other_shapes, other_bounds) = clusters.remove(index);
                merged_shapes.extend(other_shapes);
                merged_bounds = merged_bounds.union(&other_bounds);
                index = 0;
            } else {
                index += 1;
            }
        }
        clusters.push((merged_shapes, merged_bounds));
    }
    clusters
}

fn rect_contains(outer: pf_core::Rect, inner: pf_core::Rect) -> bool {
    inner.min.x >= outer.min.x - 1e-9
        && inner.min.y >= outer.min.y - 1e-9
        && inner.max.x <= outer.max.x + 1e-9
        && inner.max.y <= outer.max.y + 1e-9
}

pub(crate) fn size_selection_units(
    state: &AppState,
) -> Vec<(bool, u64, Vec<Shape>, pf_core::Rect)> {
    let mut units = Vec::new();
    let mut seen = HashSet::new();
    for id in &state.selection {
        let (is_group, key, shapes): (bool, u64, Vec<Shape>) =
            if let Some(group) = state.document.root_group_for_shape(*id) {
                (
                    true,
                    group.0,
                    state
                        .document
                        .shapes_in_group(group)
                        .into_iter()
                        .filter_map(|member| state.document.shape(member).cloned())
                        .collect(),
                )
            } else {
                (
                    false,
                    id.0,
                    state.document.shape(*id).cloned().into_iter().collect(),
                )
            };
        if !seen.insert((is_group, key)) {
            continue;
        }
        let Some(bounds) = shapes
            .iter()
            .filter_map(Shape::bounds)
            .reduce(|a, b| a.union(&b))
        else {
            continue;
        };
        units.push((is_group, key, shapes, bounds));
    }
    units
}

pub fn can_match_size(state: &AppState) -> bool {
    size_selection_units(state).len() >= 2
}

pub fn make_same_size(state: &mut AppState, width: bool, preserve_aspect: bool) {
    let units = size_selection_units(state);
    if units.len() < 2 {
        return;
    }
    let Some(target_id) = state.selection.last().copied() else {
        return;
    };
    let target_key = if let Some(group) = state.document.root_group_for_shape(target_id) {
        (true, group.0)
    } else {
        (false, target_id.0)
    };
    let Some((_, _, _, target_bounds)) = units
        .iter()
        .find(|(is_group, key, _, _)| (*is_group, *key) == target_key)
    else {
        return;
    };
    let target_dimension = if width {
        target_bounds.width()
    } else {
        target_bounds.height()
    };
    if !target_dimension.is_finite() || target_dimension <= 1e-9 {
        state.set_status(
            StatusLevel::Warning,
            "The target object has no measurable size in that direction",
        );
        return;
    }
    let mut transforms = Vec::new();
    for (is_group, key, shapes, bounds) in units {
        if (is_group, key) == target_key {
            continue;
        }
        let current = if width {
            bounds.width()
        } else {
            bounds.height()
        };
        if !current.is_finite() || current <= 1e-9 {
            continue;
        }
        let factor = target_dimension / current;
        let (sx, sy) = if width {
            (factor, if preserve_aspect { factor } else { 1.0 })
        } else {
            (if preserve_aspect { factor } else { 1.0 }, factor)
        };
        let center = Point::new(
            (bounds.min.x + bounds.max.x) * 0.5,
            (bounds.min.y + bounds.max.y) * 0.5,
        );
        let resize = Transform::scale_about(center, sx, sy);
        transforms.extend(
            shapes
                .into_iter()
                .map(|shape| (shape.id, shape.transform.then(resize))),
        );
    }
    if transforms.is_empty() {
        return;
    }
    let count = transforms.len();
    actions::apply(state, Command::SetTransforms(transforms));
    state.set_status(
        StatusLevel::Info,
        format!(
            "Matched {} selected shape(s) to the target {}",
            count,
            if width { "width" } else { "height" }
        ),
    );
}

fn draw_modifier_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    tool: ToolbarModifier,
    color: Color32,
) {
    let center = rect.center();
    let stroke = Stroke::new(1.5, color);
    let p = |x: f32, y: f32| Pos2::new(center.x + x, center.y + y);
    match tool {
        ToolbarModifier::Offset => {
            painter.circle_stroke(center, 8.0, stroke);
            painter.circle_stroke(center, 4.5, stroke);
        }
        ToolbarModifier::Weld
        | ToolbarModifier::Union
        | ToolbarModifier::Subtract
        | ToolbarModifier::Intersect => {
            painter.circle_stroke(p(-3.0, 0.0), 6.0, stroke);
            painter.circle_stroke(p(3.0, 0.0), 6.0, stroke);
            if matches!(tool, ToolbarModifier::Intersect) {
                painter.circle_filled(center, 2.0, color);
            }
            if matches!(tool, ToolbarModifier::Subtract) {
                painter.line_segment([p(-7.0, 0.0), p(-1.0, 0.0)], Stroke::new(2.5, color));
            }
            if matches!(tool, ToolbarModifier::Weld | ToolbarModifier::Union) {
                painter.line_segment([p(-1.0, -7.0), p(1.0, -7.0)], stroke);
            }
        }
        ToolbarModifier::RectArray => {
            for row in 0..3 {
                for column in 0..3 {
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            p(-6.0 + column as f32 * 6.0, -6.0 + row as f32 * 6.0),
                            vec2(3.0, 3.0),
                        ),
                        0.3,
                        color,
                    );
                }
            }
        }
        ToolbarModifier::CircularArray => {
            painter.circle_stroke(center, 7.0, stroke);
            for index in 0..6 {
                let angle = std::f32::consts::TAU * index as f32 / 6.0;
                painter.circle_filled(p(7.0 * angle.cos(), 7.0 * angle.sin()), 1.5, color);
            }
            painter.circle_filled(center, 2.0, color);
        }
        ToolbarModifier::Round => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, vec2(16.0, 16.0)),
                4.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([p(2.0, 8.0), p(8.0, 8.0)], Stroke::new(2.5, color));
        }
        ToolbarModifier::FlipHorizontal => {
            painter.line_segment([p(0.0, -7.0), p(0.0, 7.0)], stroke);
            painter.line_segment([p(-7.0, 0.0), p(-2.0, -4.0)], stroke);
            painter.line_segment([p(-7.0, 0.0), p(-2.0, 4.0)], stroke);
            painter.line_segment([p(7.0, 0.0), p(2.0, -4.0)], stroke);
            painter.line_segment([p(7.0, 0.0), p(2.0, 4.0)], stroke);
        }
        ToolbarModifier::FlipVertical => {
            painter.line_segment([p(-7.0, 0.0), p(7.0, 0.0)], stroke);
            painter.line_segment([p(0.0, -7.0), p(-4.0, -2.0)], stroke);
            painter.line_segment([p(0.0, -7.0), p(4.0, -2.0)], stroke);
            painter.line_segment([p(0.0, 7.0), p(-4.0, 2.0)], stroke);
            painter.line_segment([p(0.0, 7.0), p(4.0, 2.0)], stroke);
        }
        ToolbarModifier::MirrorLine => {
            painter.line_segment([p(-7.0, -6.0), p(7.0, 6.0)], Stroke::new(1.0, color));
            painter.line_segment([p(-7.0, 5.0), p(-2.0, 0.0)], stroke);
            painter.line_segment([p(-7.0, 5.0), p(-1.0, 6.0)], stroke);
            painter.line_segment([p(7.0, -5.0), p(2.0, 0.0)], stroke);
            painter.line_segment([p(7.0, -5.0), p(1.0, -6.0)], stroke);
        }
        ToolbarModifier::CutShapes => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, vec2(16.0, 14.0)),
                1.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([p(-7.0, 6.0), p(7.0, -6.0)], Stroke::new(2.0, color));
        }
        ToolbarModifier::CopyAlongPath => {
            painter.add(egui::Shape::line(
                vec![p(-8.0, 4.0), p(-4.0, -3.0), p(2.0, -4.0), p(8.0, 3.0)],
                stroke,
            ));
            for (x, y) in [(-7.0, 4.0), (0.0, -4.0), (7.0, 2.0)] {
                painter.rect_stroke(
                    egui::Rect::from_center_size(p(x, y), vec2(4.0, 4.0)),
                    0.5,
                    stroke,
                    StrokeKind::Middle,
                );
            }
        }
        ToolbarModifier::SameWidth => {
            painter.line_segment([p(-7.0, -6.0), p(7.0, -6.0)], stroke);
            painter.line_segment([p(-7.0, 6.0), p(7.0, 6.0)], stroke);
            painter.line_segment([p(-5.0, -6.0), p(-5.0, 6.0)], Stroke::new(2.0, color));
            painter.line_segment([p(5.0, -6.0), p(5.0, 6.0)], Stroke::new(2.0, color));
        }
        ToolbarModifier::SameHeight => {
            painter.line_segment([p(-6.0, -7.0), p(-6.0, 7.0)], stroke);
            painter.line_segment([p(6.0, -7.0), p(6.0, 7.0)], stroke);
            painter.line_segment([p(-6.0, -5.0), p(6.0, -5.0)], Stroke::new(2.0, color));
            painter.line_segment([p(-6.0, 5.0), p(6.0, 5.0)], Stroke::new(2.0, color));
        }
        ToolbarModifier::ResizeSlots => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, vec2(15.0, 15.0)),
                1.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.line_segment([p(-3.0, -7.0), p(-3.0, 7.0)], Stroke::new(2.0, color));
            painter.line_segment([p(3.0, -7.0), p(3.0, 7.0)], Stroke::new(2.0, color));
            painter.line_segment([p(-3.0, 0.0), p(3.0, 0.0)], stroke);
        }
    }
}

pub fn flip_selection_horizontal(state: &mut AppState) {
    flip_selection(state, true);
}

pub fn flip_selection_vertical(state: &mut AppState) {
    flip_selection(state, false);
}

fn flip_selection(state: &mut AppState, horizontal: bool) {
    let Some(bounds) = selected_shapes(state)
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|bounds, next| bounds.union(&next))
    else {
        return;
    };
    let center = Point::new(
        (bounds.min.x + bounds.max.x) * 0.5,
        (bounds.min.y + bounds.max.y) * 0.5,
    );
    let (sx, sy) = if horizontal { (-1.0, 1.0) } else { (1.0, -1.0) };
    actions::transform_selection(state, Transform::scale_about(center, sx, sy), false);
    state.set_status(
        StatusLevel::Info,
        if horizontal {
            "Selection flipped horizontally"
        } else {
            "Selection flipped vertically"
        },
    );
}

/// LightBurn-style mirror copy is available when the final selected object is
/// an ungrouped, open, single straight line and at least one source is selected.
pub fn can_mirror_across_line(state: &AppState) -> bool {
    let Some((&guide_id, sources)) = state.selection.split_last() else {
        return false;
    };
    if sources.is_empty() || state.document.is_grouped_shape(guide_id) {
        return false;
    }
    state
        .document
        .shape(guide_id)
        .is_some_and(|shape| straight_open_line(shape).is_some())
}

pub fn mirror_across_selected_line(state: &mut AppState) {
    if !can_mirror_across_line(state) {
        state.set_status(
            StatusLevel::Warning,
            "Select source objects first, then an ungrouped straight line last",
        );
        return;
    }
    let guide_id = *state
        .selection
        .last()
        .expect("validated selection has a guide");
    let Some(guide) = state.document.shape(guide_id).cloned() else {
        return;
    };
    let Some((start, end)) = straight_open_line(&guide) else {
        return;
    };
    let direction = (end - start)
        .normalize()
        .expect("validated line is nonzero");
    let ux = direction.x;
    let uy = direction.y;
    let a = 2.0 * ux * ux - 1.0;
    let b = 2.0 * ux * uy;
    let c = b;
    let d = 2.0 * uy * uy - 1.0;
    let reflection = Transform {
        a,
        b,
        c,
        d,
        e: start.x - a * start.x - c * start.y,
        f: start.y - b * start.x - d * start.y,
    };

    let mut seen = HashSet::new();
    let source_ids: Vec<_> = state.selection[..state.selection.len() - 1]
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    let sources: Vec<_> = source_ids
        .iter()
        .filter_map(|id| state.document.shape(*id).cloned())
        .collect();
    if sources.is_empty() {
        return;
    }

    let first_new_shape = state.document.next_shape_id();
    let new_shape_ids: HashMap<ShapeId, ShapeId> = sources
        .iter()
        .enumerate()
        .map(|(index, shape)| (shape.id, ShapeId(first_new_shape + index as u64)))
        .collect();
    let mut cloned_groups = Vec::new();
    let mut group_ids = HashMap::new();
    for group in state.document.groups() {
        let leaves = state.document.shapes_in_group(group.id);
        if !leaves.is_empty() && leaves.iter().all(|id| new_shape_ids.contains_key(id)) {
            let id = GroupId(state.document.next_group_id().0 + group_ids.len() as u64);
            group_ids.insert(group.id, id);
        }
    }
    for group in state.document.groups() {
        let Some(&new_id) = group_ids.get(&group.id) else {
            continue;
        };
        let members = group
            .members
            .iter()
            .filter_map(|member| match member {
                GroupMember::Shape(id) => new_shape_ids.get(id).copied().map(GroupMember::Shape),
                GroupMember::Group(id) => group_ids.get(id).copied().map(GroupMember::Group),
            })
            .collect();
        cloned_groups.push(Group {
            id: new_id,
            members,
        });
    }

    let mut commands: Vec<_> = sources
        .iter()
        .map(|shape| Command::CreateShape {
            kind: shape.kind.clone(),
            transform: shape.transform.then(reflection),
            layer: Some(shape.layer_id),
        })
        .collect();
    if !cloned_groups.is_empty() {
        let mut groups = state.document.groups().to_vec();
        groups.extend(cloned_groups);
        commands.push(Command::SetGroups {
            label: "Mirror across line",
            groups,
        });
    }
    actions::apply(
        state,
        Command::Batch {
            label: "Mirror across line",
            commands,
        },
    );

    let new_ids: Vec<_> = sources
        .iter()
        .filter_map(|shape| new_shape_ids.get(&shape.id).copied())
        .collect();
    for (source, new_id) in sources.iter().zip(&new_ids) {
        if let Some(text) = state.text_objects.get(&source.id).cloned() {
            state.text_objects.insert(*new_id, text);
        }
        if let Some(params) = state.primary_shapes.get(&source.id).cloned() {
            state.primary_shapes.insert(*new_id, params);
        }
    }
    state.selection = new_ids;
    state.selected_layer = state
        .selection
        .last()
        .and_then(|id| state.document.shape(*id).map(|shape| shape.layer_id));
    state.selected_nodes.clear();
    state.selected_segment = None;
    state.selected_segment_point = None;
    state.set_status(
        StatusLevel::Info,
        "Mirrored copies created across the selected line",
    );
}

fn straight_open_line(shape: &Shape) -> Option<(Point, Point)> {
    let ShapeKind::Path(path) = &shape.kind else {
        return None;
    };
    let [subpath] = path.subpaths() else {
        return None;
    };
    if subpath.is_closed() {
        return None;
    }
    let [Segment::Line { from, to }] = subpath.segments() else {
        return None;
    };
    (from.distance(*to) > 1e-9)
        .then_some((*from, *to))
        .map(|(from, to)| {
            (
                shape.transform.apply_point(from),
                shape.transform.apply_point(to),
            )
        })
}

pub fn show_menu(ui: &mut Ui, state: &mut AppState) {
    let selected = state.selection.len();
    ui.label(format!("{selected} selected"));
    ui.separator();

    ui.horizontal(|ui| {
        ui.label("Offset");
        ui.add(
            egui::DragValue::new(&mut state.modifier_offset_mm)
                .speed(0.25)
                .suffix(" mm"),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Direction");
        ui.radio_value(
            &mut state.modifier_offset_direction,
            OffsetDirection::Outward,
            "Outward",
        );
        ui.radio_value(
            &mut state.modifier_offset_direction,
            OffsetDirection::Inward,
            "Inward",
        );
        ui.radio_value(
            &mut state.modifier_offset_direction,
            OffsetDirection::Both,
            "Both",
        );
    });
    ui.horizontal(|ui| {
        ui.label("Corner style");
        ui.radio_value(
            &mut state.modifier_offset_corner_style,
            OffsetCornerStyle::Rounded,
            "Rounded",
        );
        ui.radio_value(
            &mut state.modifier_offset_corner_style,
            OffsetCornerStyle::Bevel,
            "Bevel",
        );
        ui.radio_value(
            &mut state.modifier_offset_corner_style,
            OffsetCornerStyle::Corner,
            "Corner",
        );
    });
    if ui
        .add_enabled(selected > 0, egui::Button::new("Offset selected shapes"))
        .on_hover_text("Create an offset copy of every selected closed shape. Positive distance expands outward; negative buffer is used for inward offsets.")
        .clicked()
    {
        offset_selected(state);
    }

    if ui
        .add_enabled(
            can_weld(state),
            egui::Button::new("Weld all selected shapes"),
        )
        .clicked()
    {
        weld_selected(state);
    }

    ui.menu_button(
        "Boolean Assistant (select exactly 2 closed vector objects/groups)",
        |ui| {
            let enabled = can_boolean(state);
            if ui
                .add_enabled(enabled, egui::Button::new("Union"))
                .clicked()
            {
                open_boolean_assistant(state, BooleanOperation::Union);
                ui.close();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Subtract (first minus second)"))
                .clicked()
            {
                open_boolean_assistant(state, BooleanOperation::Subtract);
                ui.close();
            }
            if ui
                .add_enabled(enabled, egui::Button::new("Intersect"))
                .clicked()
            {
                open_boolean_assistant(state, BooleanOperation::Intersect);
                ui.close();
            }
        },
    );

    if ui.add_enabled(can_cut_shapes(state), egui::Button::new("Cut Shapes (cutter must be selected last)"))
        .on_hover_text("Splits selected closed vector shapes using the last selected ungrouped closed vector. The cutter is deleted; inside and outside results are grouped separately.")
        .clicked()
    {
        cut_shapes(state);
        ui.close();
    }

    if ui
        .add_enabled(selected > 0, egui::Button::new("Grid Array…"))
        .clicked()
    {
        open_array_dialog(state, ArrayDialogKind::Grid);
        ui.close();
    }
    if ui
        .add_enabled(selected > 0, egui::Button::new("Circular Array…"))
        .clicked()
    {
        open_array_dialog(state, ArrayDialogKind::Circular);
        ui.close();
    }

    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Corner radius");
        ui.add(
            egui::DragValue::new(&mut state.modifier_corner_radius_mm)
                .speed(0.25)
                .range(-100.0..=100.0)
                .suffix(" mm"),
        );
    });
    if ui
        .add_enabled(selected > 0, egui::Button::new(if state.canvas_tool == crate::state::CanvasTool::RoundCorners { "Apply to chosen corners (Enter)" } else { "Choose corners to round" }))
        .on_hover_text("Activate, click each corner to toggle it, then press Enter or click this again to round the chosen corners. Esc cancels.")
        .clicked()
    {
        toggle_corner_rounding(state);
        ui.close();
    }
}

fn compute_offset_results(
    state: &AppState,
) -> Result<Vec<(ShapeId, pf_core::LayerId, Path)>, &'static str> {
    if !state.modifier_offset_mm.is_finite() {
        return Err("Offset distance must be finite");
    }
    let mut shapes = selected_shapes(state);
    if state.modifier_offset_outer_only {
        let source = shapes.clone();
        shapes.retain(|shape| {
            let Some(bounds) = shape.bounds() else {
                return false;
            };
            let area = (bounds.max.x - bounds.min.x).abs() * (bounds.max.y - bounds.min.y).abs();
            !source.iter().any(|other| {
                if shape.id == other.id {
                    return false;
                }
                let Some(other_bounds) = other.bounds() else {
                    return false;
                };
                let other_area = (other_bounds.max.x - other_bounds.min.x).abs()
                    * (other_bounds.max.y - other_bounds.min.y).abs();
                other_area > area + 1e-9 && shape_fully_contains(other, shape)
            })
        });
    }
    let directions = match state.modifier_offset_direction {
        OffsetDirection::Outward => &[1.0][..],
        OffsetDirection::Inward => &[-1.0][..],
        OffsetDirection::Both => &[1.0, -1.0][..],
    };
    let mut results = Vec::new();
    for shape in &shapes {
        let geometry =
            geometry_from_shape(shape).map_err(|_| "Offset needs closed, valid shape outlines")?;
        for direction in directions {
            let distance = state.modifier_offset_mm.abs() * *direction;
            let result = match state.modifier_offset_corner_style {
                OffsetCornerStyle::Rounded => geometry.buffer(distance),
                OffsetCornerStyle::Bevel => geometry
                    .buffer_with_style(BufferStyle::new(distance).line_join(LineJoin::Bevel)),
                OffsetCornerStyle::Corner => geometry
                    .buffer_with_style(BufferStyle::new(distance).line_join(LineJoin::Miter(0.05))),
            };
            let result = if state.modifier_offset_simplify {
                result.simplify(state.modifier_offset_simplify_tolerance_mm.max(0.001))
            } else {
                result
            };
            let path = path_from_geometry(&result);
            if !path.is_empty() {
                results.push((shape.id, shape.layer_id, path));
            }
        }
    }
    if results.is_empty() {
        Err("Offset produced no geometry")
    } else {
        Ok(results)
    }
}

fn offset_selected(state: &mut AppState) {
    let results = match compute_offset_results(state) {
        Ok(results) => results,
        Err(message) => {
            state.set_status(StatusLevel::Error, message);
            return;
        }
    };
    let originals = state.selection.clone();
    let first_new_id = state.document.next_shape_id();
    let mut commands: Vec<_> = results
        .iter()
        .map(|(_, layer, path)| Command::CreateShape {
            kind: ShapeKind::Path(path.clone()),
            transform: Transform::identity(),
            layer: Some(*layer),
        })
        .collect();
    if state.modifier_offset_delete_originals {
        commands.push(Command::DeleteShapes(originals.clone()));
    }
    apply_batch(state, "Offset shapes", commands);
    let new_ids: Vec<_> = (0..results.len())
        .map(|index| ShapeId(first_new_id + index as u64))
        .collect();
    if state.modifier_offset_select_results {
        state.selection = new_ids;
    } else if state.modifier_offset_delete_originals {
        state.selection.clear();
    } else {
        state.selection = originals;
    }
    state.selected_layer = results.first().map(|(_, layer, _)| *layer);
    state.selected_nodes.clear();
    state.selected_node = None;
    state.set_status(
        StatusLevel::Info,
        format!("Created {} offset path(s)", results.len()),
    );
}

fn weld_selected(state: &mut AppState) {
    let units = selected_units(state);
    if units.len() < 2
        || !units
            .iter()
            .all(|unit| boolean_geometry_from_shapes(unit).is_ok())
    {
        state.set_status(
            StatusLevel::Error,
            "Weld needs at least two closed vector objects or groups",
        );
        return;
    }
    let shapes: Vec<Shape> = units.iter().flatten().cloned().collect();
    if shapes.is_empty() {
        return;
    }
    let mut result = match boolean_geometry_from_shapes(&units[0]) {
        Ok(geometry) => geometry,
        Err(_) => {
            return state.set_status(
                StatusLevel::Error,
                "Weld needs closed, valid shape outlines",
            );
        }
    };
    for unit in &units[1..] {
        let next = match boolean_geometry_from_shapes(unit) {
            Ok(geometry) => geometry,
            Err(_) => {
                return state.set_status(
                    StatusLevel::Error,
                    "Weld needs closed, valid shape outlines",
                );
            }
        };
        result = result.boolean_op_with_fill_rule(&next, OpType::Union, FillRule::EvenOdd);
    }
    replace_with_result(state, &shapes, result, "Weld shapes");
}

/// Unions the disconnected outline components of a single text object.
pub(crate) fn weld_single_shape(state: &mut AppState, id: ShapeId) {
    let Some(shape) = state.document.shape(id).cloned() else {
        return;
    };
    let Ok(geometry) = geometry_from_shape(&shape) else {
        state.set_status(
            StatusLevel::Error,
            "Automatic text welding needs closed font outlines",
        );
        return;
    };
    let mut polygons = geometry.0.into_iter();
    let Some(first) = polygons.next() else {
        return;
    };
    let result = polygons.fold(MultiPolygon(vec![first]), |acc, polygon| {
        acc.boolean_op_with_fill_rule(
            &MultiPolygon(vec![polygon]),
            OpType::Union,
            FillRule::EvenOdd,
        )
    });
    let transform = shape.transform;
    let Some(inverse) = transform.inverse() else {
        return;
    };
    let local_path = path_from_geometry(&result).transform(&inverse);
    actions::set_shape_geometry(state, id, ShapeKind::Path(local_path), transform);
}

fn boolean_inputs(
    state: &AppState,
) -> Result<(Vec<Vec<Shape>>, MultiPolygon<f64>, MultiPolygon<f64>), &'static str> {
    let units = selected_units(state);
    if units.len() != 2 {
        return Err("Select exactly two objects or groups for Boolean operations");
    }
    let first = boolean_geometry_from_shapes(&units[0])
        .map_err(|_| "Boolean operands must contain only closed, valid vector shapes")?;
    let second = boolean_geometry_from_shapes(&units[1])
        .map_err(|_| "Boolean operands must contain only closed, valid vector shapes")?;
    Ok((units, first, second))
}

fn boolean_geometry_from_shapes(shapes: &[Shape]) -> Result<MultiPolygon<f64>, ()> {
    if shapes
        .iter()
        .any(|shape| matches!(shape.kind, ShapeKind::Image(_)))
    {
        return Err(());
    }
    geometry_from_shapes(shapes)
}

fn boolean_result(
    state: &AppState,
    operation: BooleanOperation,
) -> Result<MultiPolygon<f64>, &'static str> {
    let (_, first, second) = boolean_inputs(state)?;
    Ok(match operation {
        BooleanOperation::Union => {
            first.boolean_op_with_fill_rule(&second, OpType::Union, FillRule::EvenOdd)
        }
        BooleanOperation::Subtract => {
            first.boolean_op_with_fill_rule(&second, OpType::Difference, FillRule::EvenOdd)
        }
        BooleanOperation::Intersect => {
            first.boolean_op_with_fill_rule(&second, OpType::Intersection, FillRule::EvenOdd)
        }
    })
}

fn can_boolean(state: &AppState) -> bool {
    boolean_inputs(state).is_ok()
}

fn can_weld(state: &AppState) -> bool {
    let units = selected_units(state);
    units.len() >= 2
        && units
            .iter()
            .all(|unit| boolean_geometry_from_shapes(unit).is_ok())
}

fn boolean_selected(state: &mut AppState, operation: BooleanOperation) {
    let (units, _, _) = match boolean_inputs(state) {
        Ok(inputs) => inputs,
        Err(message) => return state.set_status(StatusLevel::Error, message),
    };
    let result = match boolean_result(state, operation) {
        Ok(result) => result,
        Err(message) => return state.set_status(StatusLevel::Error, message),
    };
    let shapes: Vec<Shape> = units.iter().flatten().cloned().collect();
    let label = match operation {
        BooleanOperation::Union => "Boolean union",
        BooleanOperation::Subtract => "Boolean subtract",
        BooleanOperation::Intersect => "Boolean intersect",
    };
    replace_with_result(state, &shapes, result, label);
}

/// True when the last selected object is a valid ungrouped closed vector cutter
/// and every preceding selection is a closed vector on a Line or Fill layer.
pub fn can_cut_shapes(state: &AppState) -> bool {
    let Some((&cutter_id, source_ids)) = state.selection.split_last() else {
        return false;
    };
    if source_ids.is_empty() {
        return false;
    }
    let Some(cutter) = state.document.shape(cutter_id) else {
        return false;
    };
    if state.document.is_grouped_shape(cutter_id) || geometry_from_shape(cutter).is_err() {
        return false;
    }
    source_ids.iter().all(|id| {
        if state.document.is_grouped_shape(*id) {
            return false;
        }
        let Some(shape) = state.document.shape(*id) else {
            return false;
        };
        if geometry_from_shape(shape).is_err() {
            return false;
        }
        state
            .document
            .layer(shape.layer_id)
            .is_some_and(|layer| layer.mode != LayerMode::Image)
    })
}

/// Split selected ungrouped closed vectors using the last selected object as
/// the cutter. Results retain the source layer and are grouped by side.
pub fn cut_shapes(state: &mut AppState) {
    if !can_cut_shapes(state) {
        state.set_status(StatusLevel::Warning, "Select closed vector shapes first, then an ungrouped closed cutter last; grouped shapes and image layers are not supported");
        return;
    }
    let cutter_id = *state
        .selection
        .last()
        .expect("validated selection has a cutter");
    let Some(cutter_shape) = state.document.shape(cutter_id).cloned() else {
        return;
    };
    let Ok(cutter_geometry) = geometry_from_shape(&cutter_shape) else {
        return;
    };
    let Ok(cutter_lines) = flatten_path(&cutter_shape.world_path(), FLATTEN_TOLERANCE_MM) else {
        return;
    };
    let source_shapes: Vec<_> = state.selection[..state.selection.len() - 1]
        .iter()
        .filter_map(|id| state.document.shape(*id).cloned())
        .collect();
    if source_shapes.is_empty() {
        return;
    }

    let mut inside_results: Vec<(LayerId, Path)> = Vec::new();
    let mut outside_results: Vec<(LayerId, Path)> = Vec::new();
    for source in &source_shapes {
        let Some(layer) = state.document.layer(source.layer_id) else {
            continue;
        };
        match layer.mode {
            LayerMode::Fill => {
                let Ok(source_geometry) = geometry_from_shape(source) else {
                    continue;
                };
                let inside = source_geometry.boolean_op_with_fill_rule(
                    &cutter_geometry,
                    OpType::Intersection,
                    FillRule::EvenOdd,
                );
                let outside = source_geometry.boolean_op_with_fill_rule(
                    &cutter_geometry,
                    OpType::Difference,
                    FillRule::EvenOdd,
                );
                if !inside.0.is_empty() {
                    inside_results.push((source.layer_id, path_from_geometry(&inside)));
                }
                if !outside.0.is_empty() {
                    outside_results.push((source.layer_id, path_from_geometry(&outside)));
                }
            }
            LayerMode::Line => {
                let Ok((inside, outside)) =
                    split_outline_by_cutter(&source.world_path(), &cutter_lines, &cutter_geometry)
                else {
                    continue;
                };
                if !inside.subpaths().is_empty() {
                    inside_results.push((source.layer_id, inside));
                }
                if !outside.subpaths().is_empty() {
                    outside_results.push((source.layer_id, outside));
                }
            }
            LayerMode::Image => {}
        }
    }
    if inside_results.is_empty() && outside_results.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "The cutter did not produce any vector results",
        );
        return;
    }

    let mut result_ids = Vec::with_capacity(inside_results.len() + outside_results.len());
    let mut inside_ids = Vec::new();
    let mut outside_ids = Vec::new();
    let mut commands = Vec::with_capacity(3 + inside_results.len() + outside_results.len());
    for (side, results, ids) in [
        (true, &inside_results, &mut inside_ids),
        (false, &outside_results, &mut outside_ids),
    ] {
        for (layer, path) in results {
            let id = ShapeId(state.document.next_shape_id() + result_ids.len() as u64);
            result_ids.push(id);
            ids.push(id);
            commands.push(Command::CreateShape {
                kind: ShapeKind::Path(path.clone()),
                transform: Transform::identity(),
                layer: Some(*layer),
            });
        }
        let _ = side;
    }
    let mut deleted_ids: Vec<_> = source_shapes.iter().map(|shape| shape.id).collect();
    deleted_ids.push(cutter_id);
    commands.push(Command::DeleteShapes(deleted_ids));

    let mut groups = state.document.groups().to_vec();
    let mut next_group_id = state.document.next_group_id().0;
    for ids in [&inside_ids, &outside_ids] {
        if !ids.is_empty() {
            groups.push(Group {
                id: GroupId(next_group_id),
                members: ids.iter().copied().map(GroupMember::Shape).collect(),
            });
            next_group_id = next_group_id.saturating_add(1);
        }
    }
    if groups.len() != state.document.groups().len() {
        commands.push(Command::SetGroups {
            label: "Cut shapes",
            groups,
        });
    }
    let revision = state.history.revision();
    apply_batch(state, "Cut shapes", commands);
    if state.history.revision() == revision {
        return;
    }
    state.selection = result_ids;
    state.selected_layer = state
        .selection
        .first()
        .and_then(|id| state.document.shape(*id).map(|shape| shape.layer_id));
    state.selected_nodes.clear();
    state.selected_node = None;
    state.selected_segment = None;
    state.selected_segment_point = None;
    state.set_status(
        StatusLevel::Info,
        format!(
            "Cut shapes into {} inside and {} outside result(s)",
            inside_ids.len(),
            outside_ids.len()
        ),
    );
}

fn split_outline_by_cutter(
    source: &Path,
    cutter_lines: &[pf_core::Polyline],
    cutter_geometry: &MultiPolygon<f64>,
) -> Result<(Path, Path), ()> {
    let outlines = flatten_path(source, FLATTEN_TOLERANCE_MM).map_err(|_| ())?;
    if outlines.is_empty()
        || outlines
            .iter()
            .any(|line| !line.closed || line.points.len() < 4)
    {
        return Err(());
    }
    let cutter_edges: Vec<_> = cutter_lines
        .iter()
        .flat_map(|line| line.points.windows(2).map(|pair| (pair[0], pair[1])))
        .collect();
    let mut inside_subpaths = Vec::new();
    let mut outside_subpaths = Vec::new();
    for outline in outlines {
        let mut runs: Vec<(bool, Vec<Point>)> = Vec::new();
        let mut had_crossing = false;
        for pair in outline.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let mut splits = vec![0.0, 1.0];
            for (c, d) in &cutter_edges {
                if let Some(t) = segment_intersection_parameter(a, b, *c, *d) {
                    if t > 1e-8 && t < 1.0 - 1e-8 {
                        had_crossing = true;
                    }
                    splits.push(t.clamp(0.0, 1.0));
                }
            }
            splits.sort_by(f64::total_cmp);
            splits.dedup_by(|left, right| (*left - *right).abs() < 1e-8);
            for interval in splits.windows(2) {
                let (t0, t1) = (interval[0], interval[1]);
                if t1 - t0 < 1e-9 {
                    continue;
                }
                let start = interpolate_point(a, b, t0);
                let end = interpolate_point(a, b, t1);
                let midpoint = interpolate_point(a, b, (t0 + t1) * 0.5);
                let is_inside = cutter_geometry.contains(&GeoPoint::new(midpoint.x, midpoint.y));
                if let Some((last_inside, points)) =
                    runs.last_mut().filter(|(side, _)| *side == is_inside)
                {
                    let _ = last_inside;
                    if points
                        .last()
                        .is_some_and(|last| last.distance(start) <= 1e-6)
                    {
                        points.push(end);
                    } else {
                        runs.push((is_inside, vec![start, end]));
                    }
                } else {
                    runs.push((is_inside, vec![start, end]));
                }
            }
        }
        if runs.len() > 1 && runs.first().map(|run| run.0) == runs.last().map(|run| run.0) {
            let mut tail = runs.pop().expect("run count checked").1;
            let first = &mut runs[0].1;
            if tail
                .last()
                .zip(first.first())
                .is_some_and(|(end, start)| end.distance(*start) <= 1e-6)
            {
                tail.pop();
            }
            tail.extend(first.iter().copied().skip(1));
            runs[0].1 = tail;
        }
        for (is_inside, points) in runs {
            if points.len() < 2 {
                continue;
            }
            let closed = !had_crossing
                && points
                    .first()
                    .zip(points.last())
                    .is_some_and(|(a, b)| a.distance(*b) <= 1e-6);
            let segments: Vec<_> = points
                .windows(2)
                .filter_map(|pair| {
                    (pair[0].distance(pair[1]) > 1e-9).then_some(Segment::Line {
                        from: pair[0],
                        to: pair[1],
                    })
                })
                .collect();
            if segments.is_empty() {
                continue;
            }
            let Ok(subpath) = SubPath::new(segments, closed) else {
                continue;
            };
            if is_inside {
                inside_subpaths.push(subpath);
            } else {
                outside_subpaths.push(subpath);
            }
        }
    }
    Ok((Path::new(inside_subpaths), Path::new(outside_subpaths)))
}

fn segment_intersection_parameter(a: Point, b: Point, c: Point, d: Point) -> Option<f64> {
    let r = b - a;
    let s = d - c;
    let cross = r.x * s.y - r.y * s.x;
    if cross.abs() < 1e-12 {
        return None;
    }
    let ca = c - a;
    let t = (ca.x * s.y - ca.y * s.x) / cross;
    let u = (ca.x * r.y - ca.y * r.x) / cross;
    ((-1e-9..=1.0 + 1e-9).contains(&t) && (-1e-9..=1.0 + 1e-9).contains(&u)).then_some(t)
}

fn interpolate_point(a: Point, b: Point, t: f64) -> Point {
    Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

fn replace_with_result(
    state: &mut AppState,
    shapes: &[Shape],
    result: MultiPolygon<f64>,
    label: &'static str,
) {
    let ids: Vec<ShapeId> = shapes.iter().map(|shape| shape.id).collect();
    let mut commands = Vec::new();
    if let Some(primary) = shapes.first()
        && !result.0.is_empty()
    {
        commands.push(Command::SetShapeGeometry {
            id: primary.id,
            kind: ShapeKind::Path(path_from_geometry(&result)),
            transform: Transform::identity(),
        });
    }
    let deleted = if result.0.is_empty() {
        ids.as_slice()
    } else {
        &ids[1..]
    };
    if !deleted.is_empty() {
        commands.push(Command::DeleteShapes(deleted.to_vec()));
    }
    let primary_id = shapes.first().map(|shape| shape.id);
    let primary_layer = shapes.first().map(|shape| shape.layer_id);
    let revision = state.history.revision();
    apply_batch(state, label, commands);
    if state.history.revision() == revision {
        return;
    }
    state.selection = if result.0.is_empty() {
        Vec::new()
    } else {
        primary_id.into_iter().collect()
    };
    state.selected_layer = primary_layer;
}

fn open_array_dialog(state: &mut AppState, kind: ArrayDialogKind) {
    state.array_dialog_kind = Some(kind);
    if let Some(bounds) = selected_array_shapes(state)
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b))
    {
        if kind == ArrayDialogKind::Grid {
            state.modifier_array_total_width_mm = bounds.width()
                + (state.modifier_array_columns.saturating_sub(1) as f64)
                    * array_step(
                        state.modifier_array_spacing_x_mm,
                        bounds.width(),
                        state.modifier_array_spacing_mode,
                    );
            state.modifier_array_total_height_mm = bounds.height()
                + (state.modifier_array_rows.saturating_sub(1) as f64)
                    * array_step(
                        state.modifier_array_spacing_y_mm,
                        bounds.height(),
                        state.modifier_array_spacing_mode,
                    );
        } else {
            state.modifier_circular_center_x_mm = (bounds.min.x + bounds.max.x) * 0.5;
            state.modifier_circular_center_y_mm = (bounds.min.y + bounds.max.y) * 0.5;
            state.modifier_circular_step_degrees =
                360.0 / state.modifier_circular_count.max(2) as f64;
        }
    }
}

pub fn show_array_dialog(ctx: &egui::Context, state: &mut AppState) {
    let Some(kind) = state.array_dialog_kind else {
        state.array_preview_paths.clear();
        return;
    };
    let title = match kind {
        ArrayDialogKind::Grid => "Grid Array",
        ArrayDialogKind::Circular => "Circular Array",
    };
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    egui::Window::new(title)
        .open(&mut open)
        .default_size(vec2(500.0, 560.0))
        .resizable(true)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if kind == ArrayDialogKind::Grid {
                    ui.heading("Grid settings");
                    ui.horizontal(|ui| {
                        if state.modifier_array_use_total_size {
                            ui.label(format!("Columns: {}", effective_grid_layout(state).map(|v| v.0).unwrap_or(0)));
                            ui.label(format!("Rows: {}", effective_grid_layout(state).map(|v| v.1).unwrap_or(0)));
                        } else {
                            ui.label("Columns");
                            ui.add(egui::DragValue::new(&mut state.modifier_array_columns).range(1..=100));
                            ui.label("Rows");
                            ui.add(egui::DragValue::new(&mut state.modifier_array_rows).range(1..=100));
                        }
                    });
                    ui.checkbox(&mut state.modifier_array_use_total_size, "Set total width and height instead of row/column counts");
                    ui.horizontal(|ui| {
                        ui.label("Total width");
                        ui.add_enabled(state.modifier_array_use_total_size, egui::DragValue::new(&mut state.modifier_array_total_width_mm).speed(0.5).range(0.1..=100000.0).suffix(" mm"));
                        ui.label("Total height");
                        ui.add_enabled(state.modifier_array_use_total_size, egui::DragValue::new(&mut state.modifier_array_total_height_mm).speed(0.5).range(0.1..=100000.0).suffix(" mm"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Spacing is measured");
                        ui.radio_value(&mut state.modifier_array_spacing_mode, ArraySpacingMode::EdgePadding, "between edges");
                        ui.radio_value(&mut state.modifier_array_spacing_mode, ArraySpacingMode::CenterToCenter, "center-to-center");
                    });
                    ui.horizontal(|ui| {
                        ui.label("X spacing");
                        ui.add(egui::DragValue::new(&mut state.modifier_array_spacing_x_mm).speed(0.5).suffix(" mm"));
                        ui.label("Y spacing");
                        ui.add(egui::DragValue::new(&mut state.modifier_array_spacing_y_mm).speed(0.5).suffix(" mm"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("X shift on alternate columns");
                        ui.add(egui::DragValue::new(&mut state.modifier_array_column_shift_mm).speed(0.25).suffix(" mm"));
                        ui.label("Y shift on alternate rows");
                        ui.add(egui::DragValue::new(&mut state.modifier_array_row_shift_mm).speed(0.25).suffix(" mm"));
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut state.modifier_array_shift_half_columns, "Half-height column shift");
                        ui.checkbox(&mut state.modifier_array_shift_half_rows, "Half-width row shift");
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut state.modifier_array_reverse_x, "Reverse X");
                        ui.checkbox(&mut state.modifier_array_reverse_y, "Reverse Y");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Mirror alternate columns");
                        ui.checkbox(&mut state.modifier_array_mirror_columns_x, "X");
                        ui.checkbox(&mut state.modifier_array_mirror_columns_y, "Y");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Mirror alternate rows");
                        ui.checkbox(&mut state.modifier_array_mirror_rows_x, "X");
                        ui.checkbox(&mut state.modifier_array_mirror_rows_y, "Y");
                    });
                    ui.checkbox(&mut state.modifier_array_random_orientation, "Random orientation");
                    if state.modifier_array_random_orientation {
                        ui.horizontal(|ui| {
                            ui.label("Random seed");
                            ui.add(egui::DragValue::new(&mut state.modifier_array_random_seed));
                        });
                    }
                    ui.separator();
                    if let Some((columns, rows, width, height)) = effective_grid_layout(state) {
                        ui.label(format!("Result: {columns} × {rows} cells, {} objects, {width:.1} × {height:.1} mm", columns * rows));
                    } else {
                        ui.colored_label(Color32::LIGHT_RED, "Spacing and total size must produce positive, finite row and column steps.");
                    }
                } else {
                    ui.heading("Circular settings");
                    ui.checkbox(&mut state.modifier_circular_use_last_selected_center, "Use last selected object's center");
                    if !state.modifier_circular_use_last_selected_center {
                        ui.horizontal(|ui| {
                            ui.label("Center X");
                            ui.add(egui::DragValue::new(&mut state.modifier_circular_center_x_mm).speed(0.5).suffix(" mm"));
                            ui.label("Center Y");
                            ui.add(egui::DragValue::new(&mut state.modifier_circular_center_y_mm).speed(0.5).suffix(" mm"));
                        });
                    }
                    let (start_changed, end_changed, step_changed) = ui.horizontal(|ui| {
                        ui.label("Start");
                        let start = ui.add(egui::DragValue::new(&mut state.modifier_circular_start_degrees).speed(1.0).suffix("°"));
                        ui.label("End");
                        let end = ui.add(egui::DragValue::new(&mut state.modifier_circular_end_degrees).speed(1.0).suffix("°"));
                        ui.label("Step");
                        let step = ui.add(egui::DragValue::new(&mut state.modifier_circular_step_degrees).speed(1.0).suffix("°"));
                        (start.changed(), end.changed(), step.changed())
                    }).inner;
                    let count_changed = ui.horizontal(|ui| {
                        ui.label("Copy count");
                        ui.add(egui::DragValue::new(&mut state.modifier_circular_count).range(2..=360)).changed()
                    }).inner;
                    let copies = state.modifier_circular_count.max(2) as f64;
                    let full_circle = (state.modifier_circular_end_degrees - state.modifier_circular_start_degrees).abs() >= 359.999;
                    if step_changed {
                        let intervals = if full_circle { copies } else { copies - 1.0 };
                        state.modifier_circular_end_degrees = state.modifier_circular_start_degrees + state.modifier_circular_step_degrees * intervals;
                    } else if start_changed || end_changed || count_changed {
                        let intervals = if full_circle { copies } else { copies - 1.0 };
                        state.modifier_circular_step_degrees = (state.modifier_circular_end_degrees - state.modifier_circular_start_degrees) / intervals.max(1.0);
                    }
                    ui.checkbox(&mut state.modifier_circular_rotate_copies, "Rotate object copies");
                    let shape_count = selected_array_shapes(state).len();
                    ui.label(format!("Result: {} total objects, {} generated copies; step {:.2}°", shape_count.saturating_mul(state.modifier_circular_count as usize), shape_count.saturating_mul(state.modifier_circular_count.saturating_sub(1) as usize), state.modifier_circular_step_degrees));
                }
                ui.separator();
                ui.checkbox(&mut state.modifier_array_group_results, "Group results")
                    .on_hover_text("Groups the original objects and generated copies after creating the array.");
                ui.checkbox(&mut state.modifier_array_select_results, "Select results");
                ui.checkbox(&mut state.modifier_array_increment_variable_text, "Auto-increment variable text");
                if state.modifier_array_increment_variable_text {
                    ui.horizontal(|ui| {
                        ui.label("Increment each copy by");
                        ui.add(egui::DragValue::new(&mut state.modifier_array_variable_increment));
                    });
                }
                ui.separator();
                ui.small("Preview is shown on the canvas. Originals remain unchanged until you create the array.");
                ui.horizontal(|ui| {
                    apply = ui.add_enabled(!state.array_preview_paths.is_empty(), egui::Button::new("Create array")).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
    if cancel {
        open = false;
    }
    if !open {
        state.array_dialog_kind = None;
        state.array_preview_paths.clear();
        return;
    }
    if kind == ArrayDialogKind::Grid {
        if let Some((columns, rows, width, height)) = effective_grid_layout(state) {
            if state.modifier_array_use_total_size {
                state.modifier_array_columns = columns;
                state.modifier_array_rows = rows;
            } else {
                state.modifier_array_total_width_mm = width;
                state.modifier_array_total_height_mm = height;
            }
        }
    }
    state.array_preview_paths = compute_array_preview(state, kind).unwrap_or_default();
    if apply {
        match kind {
            ArrayDialogKind::Grid => rectangular_array(state),
            ArrayDialogKind::Circular => circular_array(state),
        }
        state.array_dialog_kind = None;
        state.array_preview_paths.clear();
    }
}

fn selected_array_shapes(state: &AppState) -> Vec<Shape> {
    let mut seen = HashSet::new();
    selected_units(state)
        .into_iter()
        .flatten()
        .filter(|shape| seen.insert(shape.id))
        .collect()
}

fn array_step(spacing: f64, object_size: f64, mode: ArraySpacingMode) -> f64 {
    match mode {
        ArraySpacingMode::CenterToCenter => spacing,
        ArraySpacingMode::EdgePadding => object_size + spacing,
    }
}

fn array_bounds(state: &AppState) -> Option<pf_core::Rect> {
    selected_array_shapes(state)
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b))
}

fn effective_grid_layout(state: &AppState) -> Option<(u32, u32, f64, f64)> {
    let bounds = array_bounds(state)?;
    let step_x = array_step(
        state.modifier_array_spacing_x_mm,
        bounds.width(),
        state.modifier_array_spacing_mode,
    );
    let step_y = array_step(
        state.modifier_array_spacing_y_mm,
        bounds.height(),
        state.modifier_array_spacing_mode,
    );
    if !(step_x.is_finite() && step_y.is_finite() && step_x > 0.0 && step_y > 0.0) {
        return None;
    }
    let (columns, rows) = if state.modifier_array_use_total_size {
        let columns = (((state.modifier_array_total_width_mm.max(bounds.width()) - bounds.width())
            / step_x)
            .floor() as u32
            + 1)
        .clamp(1, 100);
        let rows = (((state.modifier_array_total_height_mm.max(bounds.height()) - bounds.height())
            / step_y)
            .floor() as u32
            + 1)
        .clamp(1, 100);
        (columns, rows)
    } else {
        (
            state.modifier_array_columns.clamp(1, 100),
            state.modifier_array_rows.clamp(1, 100),
        )
    };
    Some((
        columns,
        rows,
        bounds.width() + (columns.saturating_sub(1) as f64) * step_x,
        bounds.height() + (rows.saturating_sub(1) as f64) * step_y,
    ))
}

fn grid_copy_transforms(state: &AppState) -> Option<Vec<(ShapeId, Transform)>> {
    let shapes = selected_array_shapes(state);
    let bounds = shapes
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b))?;
    let (columns, rows, _, _) = effective_grid_layout(state)?;
    let step_x = array_step(
        state.modifier_array_spacing_x_mm,
        bounds.width(),
        state.modifier_array_spacing_mode,
    );
    let step_y = array_step(
        state.modifier_array_spacing_y_mm,
        bounds.height(),
        state.modifier_array_spacing_mode,
    );
    let center = Point::new(
        (bounds.min.x + bounds.max.x) * 0.5,
        (bounds.min.y + bounds.max.y) * 0.5,
    );
    let mut copies = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            if row == 0 && column == 0 {
                continue;
            }
            let sx = if state.modifier_array_reverse_x {
                -1.0
            } else {
                1.0
            };
            let sy = if state.modifier_array_reverse_y {
                -1.0
            } else {
                1.0
            };
            let mut dx = column as f64 * step_x
                + if row % 2 == 1 && state.modifier_array_shift_half_rows {
                    bounds.width() * 0.5
                } else {
                    0.0
                };
            let mut dy = row as f64 * step_y
                + if column % 2 == 1 && state.modifier_array_shift_half_columns {
                    bounds.height() * 0.5
                } else {
                    0.0
                };
            if column % 2 == 1 {
                dx += state.modifier_array_column_shift_mm;
            }
            if row % 2 == 1 {
                dy += state.modifier_array_row_shift_mm;
            }
            dx *= sx;
            dy *= sy;
            let copy_center = Point::new(center.x + dx, center.y + dy);
            let flip_x = (column % 2 == 1 && state.modifier_array_mirror_columns_x)
                || (row % 2 == 1 && state.modifier_array_mirror_rows_x);
            let flip_y = (column % 2 == 1 && state.modifier_array_mirror_columns_y)
                || (row % 2 == 1 && state.modifier_array_mirror_rows_y);
            let mut delta = Transform::translate(dx, dy).then(Transform::scale_about(
                copy_center,
                if flip_x { -1.0 } else { 1.0 },
                if flip_y { -1.0 } else { 1.0 },
            ));
            if state.modifier_array_random_orientation {
                let angle = seeded_angle(state.modifier_array_random_seed, row, column);
                delta = delta.then(Transform::rotate_about(copy_center, angle));
            }
            for shape in &shapes {
                copies.push((shape.id, shape.transform.then(delta)));
            }
        }
    }
    Some(copies)
}

fn seeded_angle(seed: u64, row: u32, column: u32) -> f64 {
    let mut value = seed ^ ((row as u64) << 32) ^ column as u64 ^ 0x9e3779b97f4a7c15;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    (value as f64 / u64::MAX as f64) * std::f64::consts::TAU
}

fn circular_copy_transforms(state: &AppState) -> Option<Vec<(ShapeId, Transform)>> {
    let shapes = selected_array_shapes(state);
    let bounds = shapes
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b))?;
    let source_center = Point::new(
        (bounds.min.x + bounds.max.x) * 0.5,
        (bounds.min.y + bounds.max.y) * 0.5,
    );
    let center = if state.modifier_circular_use_last_selected_center {
        let last = state
            .selection
            .last()
            .and_then(|id| state.document.shape(*id))?;
        let bounds = last.bounds()?;
        Point::new(
            (bounds.min.x + bounds.max.x) * 0.5,
            (bounds.min.y + bounds.max.y) * 0.5,
        )
    } else {
        Point::new(
            state.modifier_circular_center_x_mm,
            state.modifier_circular_center_y_mm,
        )
    };
    let count = state.modifier_circular_count.clamp(2, 360);
    let step = state.modifier_circular_step_degrees.to_radians();
    if !(center.x.is_finite() && center.y.is_finite() && step.is_finite() && step.abs() > 1e-9) {
        return None;
    }
    let mut copies = Vec::new();
    for index in 1..count {
        let angle = state.modifier_circular_start_degrees.to_radians() + step * index as f64;
        let target_center = Transform::rotate_about(center, angle).apply_point(source_center);
        let delta = if state.modifier_circular_rotate_copies {
            Transform::rotate_about(center, angle)
        } else {
            Transform::translate(
                target_center.x - source_center.x,
                target_center.y - source_center.y,
            )
        };
        for shape in &shapes {
            copies.push((shape.id, shape.transform.then(delta)));
        }
    }
    Some(copies)
}

fn compute_array_preview(state: &AppState, kind: ArrayDialogKind) -> Option<Vec<Path>> {
    let copies = match kind {
        ArrayDialogKind::Grid => grid_copy_transforms(state)?,
        ArrayDialogKind::Circular => circular_copy_transforms(state)?,
    };
    Some(
        copies
            .into_iter()
            .filter_map(|(id, transform)| {
                state
                    .document
                    .shape(id)
                    .map(|shape| shape.kind.to_path().transform(&transform))
            })
            .collect(),
    )
}

fn rectangular_array(state: &mut AppState) {
    let Some(copies) = grid_copy_transforms(state) else {
        state.set_status(
            StatusLevel::Warning,
            "Grid array settings need positive, finite spacing and size",
        );
        return;
    };
    create_array(state, copies, "Grid array");
}

fn circular_array(state: &mut AppState) {
    let Some(copies) = circular_copy_transforms(state) else {
        state.set_status(
            StatusLevel::Warning,
            "Circular array settings must be finite",
        );
        return;
    };
    create_array(state, copies, "Circular array");
}

fn create_array(state: &mut AppState, copies: Vec<(ShapeId, Transform)>, label: &'static str) {
    if copies.is_empty() {
        state.set_status(StatusLevel::Warning, "Array would not create any copies");
        return;
    }
    let shapes = selected_array_shapes(state);
    if shapes.is_empty() {
        return;
    }
    let original_ids: Vec<_> = shapes.iter().map(|shape| shape.id).collect();
    let first_new = state.document.next_shape_id();
    let new_ids: Vec<_> = (0..copies.len())
        .map(|index| ShapeId(first_new + index as u64))
        .collect();
    let mut commands: Vec<_> = copies
        .iter()
        .filter_map(|(id, transform)| {
            state.document.shape(*id).map(|shape| Command::CreateShape {
                kind: shape.kind.clone(),
                transform: *transform,
                layer: Some(shape.layer_id),
            })
        })
        .collect();
    let selected_ids: HashSet<_> = original_ids.iter().copied().collect();
    let group_templates: Vec<_> = state
        .document
        .groups()
        .iter()
        .filter(|group| {
            let leaves = state.document.shapes_in_group(group.id);
            !leaves.is_empty() && leaves.iter().all(|id| selected_ids.contains(id))
        })
        .cloned()
        .collect();
    let source_count = shapes.len().max(1);
    let mut next_group = state.document.next_group_id().0;
    let mut copied_groups = Vec::new();
    let mut copied_root_groups = Vec::new();
    let nested_template_ids: HashSet<_> = group_templates
        .iter()
        .flat_map(|group| group.members.iter())
        .filter_map(|member| {
            if let GroupMember::Group(id) = member {
                Some(*id)
            } else {
                None
            }
        })
        .collect();
    let root_templates: Vec<_> = group_templates
        .iter()
        .filter(|group| !nested_template_ids.contains(&group.id))
        .map(|group| group.id)
        .collect();
    for (copy_index, copy_shapes) in copies.chunks(source_count).enumerate() {
        let shape_map: HashMap<_, _> = copy_shapes
            .iter()
            .enumerate()
            .map(|(index, (source_id, _))| (*source_id, new_ids[copy_index * source_count + index]))
            .collect();
        let group_map: HashMap<_, _> = group_templates
            .iter()
            .map(|group| {
                let id = GroupId(next_group);
                next_group = next_group.saturating_add(1);
                (group.id, id)
            })
            .collect();
        for template in &group_templates {
            let members = template
                .members
                .iter()
                .filter_map(|member| match member {
                    GroupMember::Shape(id) => shape_map.get(id).copied().map(GroupMember::Shape),
                    GroupMember::Group(id) => group_map.get(id).copied().map(GroupMember::Group),
                })
                .collect();
            copied_groups.push(Group {
                id: group_map[&template.id],
                members,
            });
        }
        let roots: Vec<_> = root_templates
            .iter()
            .filter_map(|id| group_map.get(id).copied())
            .collect();
        copied_root_groups.push(roots);
    }
    let mut groups = state.document.groups().to_vec();
    groups.extend(copied_groups);
    if state.modifier_array_group_results {
        let mut members = Vec::new();
        let original_roots: HashSet<_> = original_ids
            .iter()
            .filter_map(|id| state.document.root_group_for_shape(*id))
            .collect();
        for root in original_roots {
            members.push(GroupMember::Group(root));
        }
        for id in &original_ids {
            if !state.document.is_grouped_shape(*id) {
                members.push(GroupMember::Shape(*id));
            }
        }
        for (copy_index, copy_shapes) in copies.chunks(source_count).enumerate() {
            for (index, (source_id, _)) in copy_shapes.iter().enumerate() {
                if !state.document.is_grouped_shape(*source_id) {
                    members.push(GroupMember::Shape(
                        new_ids[copy_index * source_count + index],
                    ));
                }
            }
            members.extend(
                copied_root_groups
                    .get(copy_index)
                    .into_iter()
                    .flatten()
                    .copied()
                    .map(GroupMember::Group),
            );
        }
        if !members.is_empty() {
            groups.push(Group {
                id: GroupId(next_group),
                members,
            });
        }
    }
    if groups.len() != state.document.groups().len() {
        let command_label = label;
        let command = Command::SetGroups {
            label: command_label,
            groups,
        };
        commands.push(command);
    }
    let revision = state.history.revision();
    apply_batch(state, label, commands);
    if state.history.revision() == revision {
        return;
    }
    for (index, (source_id, _)) in copies.iter().enumerate() {
        let Some(new_id) = new_ids.get(index).copied() else {
            continue;
        };
        if let Some(mut text) = state.text_objects.get(source_id).cloned() {
            if state.modifier_array_increment_variable_text && text.variable_enabled {
                let ordinal = (index / source_count + 1) as i64;
                text.variable_value = text.variable_value.saturating_add(
                    state
                        .modifier_array_variable_increment
                        .saturating_mul(ordinal),
                );
            }
            state.text_objects.insert(new_id, text);
        }
        if let Some(params) = state.primary_shapes.get(source_id).cloned() {
            state.primary_shapes.insert(new_id, params);
        }
    }
    state.selection = if state.modifier_array_select_results {
        original_ids.into_iter().chain(new_ids).collect()
    } else {
        original_ids
    };
    state.selected_layer = state
        .selection
        .first()
        .and_then(|id| state.document.shape(*id).map(|shape| shape.layer_id));
    state.selected_nodes.clear();
    state.selected_node = None;
    state.set_status(
        StatusLevel::Info,
        format!("Created {} array copy/copies", copies.len()),
    );
}

pub fn can_copy_along_path(state: &AppState) -> bool {
    let [source_id, path_id] = state.selection.as_slice() else {
        return false;
    };
    if source_id == path_id || state.document.is_grouped_shape(*path_id) {
        return false;
    }
    let Some(path_shape) = state.document.shape(*path_id) else {
        return false;
    };
    let ShapeKind::Path(path) = &path_shape.kind else {
        return false;
    };
    let Ok(lines) = flatten_path(&path_shape.world_path(), FLATTEN_TOLERANCE_MM) else {
        return false;
    };
    if lines.len() != 1 || lines[0].points.len() < 2 {
        return false;
    }
    let sources = copy_path_source_shapes(state, *source_id);
    !sources.is_empty()
        && sources
            .iter()
            .all(|shape| !matches!(shape.kind, ShapeKind::Image(_)))
        && path.subpaths().len() == 1
}

fn copy_path_source_shapes(state: &AppState, source_id: ShapeId) -> Vec<Shape> {
    if let Some(group_id) = state.document.root_group_for_shape(source_id) {
        state
            .document
            .shapes_in_group(group_id)
            .into_iter()
            .filter_map(|id| state.document.shape(id).cloned())
            .collect()
    } else {
        state
            .document
            .shape(source_id)
            .cloned()
            .into_iter()
            .collect()
    }
}

fn copy_path_transforms(state: &AppState) -> Option<Vec<(ShapeId, Transform)>> {
    if !can_copy_along_path(state) {
        return None;
    }
    let source_id = *state.selection.first()?;
    let path_id = *state.selection.last()?;
    let sources = copy_path_source_shapes(state, source_id);
    let source_bounds = sources
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b))?;
    let center = Point::new(
        (source_bounds.min.x + source_bounds.max.x) * 0.5,
        (source_bounds.min.y + source_bounds.max.y) * 0.5,
    );
    let path_shape = state.document.shape(path_id)?;
    let lines = flatten_path(&path_shape.world_path(), FLATTEN_TOLERANCE_MM).ok()?;
    let polyline = lines.first()?;
    let path_points = &polyline.points;
    let lengths: Vec<_> = path_points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .collect();
    let total: f64 = lengths.iter().sum();
    if !total.is_finite() || total <= 1e-8 {
        return None;
    }
    let mut distances = Vec::new();
    match state.copy_path_spacing_mode {
        CopyPathSpacingMode::CopyCount => {
            let count = state.copy_path_count.clamp(1, 1000) as usize;
            if polyline.closed {
                distances.extend((0..count).map(|index| total * index as f64 / count as f64));
            } else if count == 1 {
                distances.push(0.0);
            } else {
                distances.extend((0..count).map(|index| total * index as f64 / (count - 1) as f64));
            }
        }
        CopyPathSpacingMode::Distance => {
            if !state.copy_path_spacing_mm.is_finite() || state.copy_path_spacing_mm <= 0.0 {
                return None;
            }
            let mut at = 0.0;
            while at <= total + 1e-8 && distances.len() < 1000 {
                if polyline.closed && at >= total - 1e-8 {
                    break;
                }
                distances.push(at.min(total));
                at += state.copy_path_spacing_mm;
            }
        }
    }
    if distances.is_empty() {
        return None;
    }
    let sample = |distance: f64| -> (Point, f64) {
        let mut remaining = if polyline.closed {
            distance.rem_euclid(total)
        } else {
            distance.clamp(0.0, total)
        };
        for (index, length) in lengths.iter().enumerate() {
            if remaining <= *length || index + 1 == lengths.len() {
                let t = if *length <= 1e-12 {
                    0.0
                } else {
                    (remaining / *length).clamp(0.0, 1.0)
                };
                let a = path_points[index];
                let b = path_points[index + 1];
                return (interpolate_point(a, b, t), (b.y - a.y).atan2(b.x - a.x));
            }
            remaining -= *length;
        }
        (*path_points.last().unwrap_or(&Point::ORIGIN), 0.0)
    };
    let n = distances.len();
    let final_scale = if state.copy_path_scale_copies {
        state.copy_path_final_scale_percent.clamp(1.0, 1000.0) / 100.0
    } else {
        1.0
    };
    let mut copies = Vec::with_capacity(n * sources.len());
    for (index, distance) in distances.iter().enumerate() {
        let (position, tangent) = sample(*distance);
        let fraction = if n <= 1 {
            1.0
        } else {
            index as f64 / (n - 1) as f64
        };
        let scale = 1.0 + (final_scale - 1.0) * fraction;
        let angle = if state.copy_path_rotate_copies {
            tangent
        } else {
            0.0
        };
        let placement = Transform::scale_about(center, scale, scale)
            .then(Transform::rotate_about(center, angle))
            .then(Transform::translate(
                position.x - center.x,
                position.y - center.y,
            ));
        copies.extend(
            sources
                .iter()
                .map(|shape| (shape.id, shape.transform.then(placement))),
        );
    }
    Some(copies)
}

pub fn show_copy_path_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.copy_path_dialog_open {
        state.copy_path_preview_paths.clear();
        return;
    }
    let mut open = state.copy_path_dialog_open;
    let mut apply = false;
    let mut cancel = false;
    egui::Window::new("Copy Along Path")
        .open(&mut open)
        .resizable(true)
        .default_size(vec2(360.0, 330.0))
        .show(ctx, |ui| {
            ui.label("Select one object or group first, then one ungrouped vector path last.");
            ui.horizontal(|ui| {
                ui.radio_value(&mut state.copy_path_spacing_mode, CopyPathSpacingMode::CopyCount, "Number of copies");
                ui.radio_value(&mut state.copy_path_spacing_mode, CopyPathSpacingMode::Distance, "Space between copies");
            });
            match state.copy_path_spacing_mode {
                CopyPathSpacingMode::CopyCount => { ui.add(egui::Slider::new(&mut state.copy_path_count, 1..=100).text("Copies")); }
                CopyPathSpacingMode::Distance => { ui.add(egui::DragValue::new(&mut state.copy_path_spacing_mm).range(0.1..=10000.0).speed(0.5).suffix(" mm between centers")); }
            }
            ui.checkbox(&mut state.copy_path_rotate_copies, "Rotate copies to follow path direction");
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.copy_path_scale_copies, "Scale copies");
                ui.add_enabled(state.copy_path_scale_copies, egui::DragValue::new(&mut state.copy_path_final_scale_percent).range(1.0..=1000.0).speed(1.0).suffix("% final size"));
            });
            ui.checkbox(&mut state.copy_path_increment_variable_text, "Increment variable text");
            ui.add_enabled(state.copy_path_increment_variable_text, egui::DragValue::new(&mut state.copy_path_variable_increment).speed(1).prefix("Step "));
            ui.checkbox(&mut state.copy_path_select_results, "Select results");
            if !can_copy_along_path(state) { ui.colored_label(Color32::YELLOW, "Choose one vector object/group first, then a single ungrouped vector path last."); }
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.add_enabled(can_copy_along_path(state) && copy_path_transforms(state).is_some(), egui::Button::new("Apply")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if cancel {
        open = false;
    }
    state.copy_path_dialog_open = open;
    if !open {
        state.copy_path_preview_paths.clear();
        return;
    }
    state.copy_path_preview_paths = copy_path_transforms(state)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, transform)| {
            state
                .document
                .shape(id)
                .map(|shape| shape.kind.to_path().transform(&transform))
        })
        .collect();
    if apply {
        create_path_copies(state);
        state.copy_path_dialog_open = false;
        state.copy_path_preview_paths.clear();
    }
}

fn create_path_copies(state: &mut AppState) {
    let Some(copies) = copy_path_transforms(state) else {
        state.set_status(
            StatusLevel::Warning,
            "Copy Along Path needs one object/group and a valid path selected last",
        );
        return;
    };
    let source_id = state.selection[0];
    let sources = copy_path_source_shapes(state, source_id);
    let source_count = sources.len();
    if source_count == 0 {
        return;
    }
    let first_new = state.document.next_shape_id();
    let new_ids: Vec<_> = (0..copies.len())
        .map(|index| ShapeId(first_new + index as u64))
        .collect();
    let mut commands: Vec<_> = copies
        .iter()
        .filter_map(|(id, transform)| {
            state.document.shape(*id).map(|shape| Command::CreateShape {
                kind: shape.kind.clone(),
                transform: *transform,
                layer: Some(shape.layer_id),
            })
        })
        .collect();
    let source_ids: HashSet<_> = sources.iter().map(|shape| shape.id).collect();
    let templates: Vec<_> = state
        .document
        .groups()
        .iter()
        .filter(|group| {
            let leaves = state.document.shapes_in_group(group.id);
            !leaves.is_empty() && leaves.iter().all(|id| source_ids.contains(id))
        })
        .cloned()
        .collect();
    let mut groups = state.document.groups().to_vec();
    let mut next_group = state.document.next_group_id().0;
    for copy_index in 0..(copies.len() / source_count) {
        let map: HashMap<_, _> = sources
            .iter()
            .enumerate()
            .map(|(index, source)| (source.id, new_ids[copy_index * source_count + index]))
            .collect();
        let group_map: HashMap<_, _> = templates
            .iter()
            .map(|group| {
                let id = GroupId(next_group);
                next_group = next_group.saturating_add(1);
                (group.id, id)
            })
            .collect();
        for group in &templates {
            let members = group
                .members
                .iter()
                .filter_map(|member| match member {
                    GroupMember::Shape(id) => map.get(id).copied().map(GroupMember::Shape),
                    GroupMember::Group(id) => group_map.get(id).copied().map(GroupMember::Group),
                })
                .collect();
            groups.push(Group {
                id: group_map[&group.id],
                members,
            });
        }
    }
    if groups.len() > state.document.groups().len() {
        commands.push(Command::SetGroups {
            label: "Copy along path",
            groups,
        });
    }
    let revision = state.history.revision();
    apply_batch(state, "Copy along path", commands);
    if revision == state.history.revision() {
        return;
    }
    for (index, (source_id, _)) in copies.iter().enumerate() {
        let Some(new_id) = new_ids.get(index).copied() else {
            continue;
        };
        if let Some(mut text) = state.text_objects.get(source_id).cloned() {
            if state.copy_path_increment_variable_text && text.variable_enabled {
                text.variable_value = text.variable_value.saturating_add(
                    state
                        .copy_path_variable_increment
                        .saturating_mul((index / source_count + 1) as i64),
                );
            }
            state.text_objects.insert(new_id, text);
        }
        if let Some(params) = state.primary_shapes.get(source_id).cloned() {
            state.primary_shapes.insert(new_id, params);
        }
    }
    let source_selection = state.selection.clone();
    state.selection = if state.copy_path_select_results {
        new_ids
    } else {
        source_selection
    };
    state.selected_layer = state
        .selection
        .last()
        .and_then(|id| state.document.shape(*id).map(|shape| shape.layer_id));
    state.set_status(
        StatusLevel::Info,
        format!("Created {} copies along path", copies.len() / source_count),
    );
}

pub fn toggle_corner_rounding(state: &mut AppState) {
    if state.canvas_tool == CanvasTool::RoundCorners {
        apply_selected_corners(state);
        state.canvas_tool = CanvasTool::Select;
        state.rounding_nodes.clear();
    } else {
        state.canvas_tool = CanvasTool::RoundCorners;
        state.rounding_nodes.clear();
        state.selected_node = None;
        state.selected_nodes.clear();
        state.selected_segment = None;
        state.selected_segment_point = None;
        state.set_status(
            StatusLevel::Info,
            "Click the selected shape corners to toggle them, then press Enter or click the rounding tool again. Esc cancels.",
        );
    }
}

pub fn apply_selected_corners(state: &mut AppState) {
    let nodes = state.rounding_nodes.clone();
    if nodes.is_empty() {
        state.set_status(StatusLevel::Warning, "Select one or more corners first");
        return;
    }
    round_selected(state, &nodes);
}

fn round_selected(state: &mut AppState, selected_nodes: &[NodeRef]) {
    let radius = state.modifier_corner_radius_mm;
    if !radius.is_finite() || radius.abs() <= 1e-9 {
        state.set_status(
            StatusLevel::Warning,
            "Corner radius must be finite and non-zero",
        );
        return;
    }
    let shapes = selected_shapes(state);
    let mut commands = Vec::new();
    let mut converted = Vec::new();
    for shape in &shapes {
        if !selected_nodes.iter().any(|node| node.shape_id == shape.id) {
            continue;
        }
        let path = shape.world_path();
        let mut subpaths = Vec::with_capacity(path.subpaths().len());
        let mut changed = false;
        for (subpath_index, subpath) in path.subpaths().iter().enumerate() {
            let anchors: HashSet<_> = selected_nodes
                .iter()
                .filter(|node| node.shape_id == shape.id && node.subpath == subpath_index)
                .map(|node| node.anchor)
                .collect();
            if anchors.is_empty() {
                subpaths.push(subpath.clone());
                continue;
            }
            let selected_arcs: HashSet<_> = anchors
                .iter()
                .copied()
                .filter(|index| matches!(subpath.segments().get(*index), Some(Segment::Arc { .. })))
                .collect();
            let updated = if selected_arcs.is_empty() {
                fillet_subpath(subpath, radius, &anchors)
            } else {
                sharpen_arc_subpath(subpath, &selected_arcs)
            };
            if let Some(updated) = updated {
                changed = true;
                subpaths.push(updated);
            } else {
                subpaths.push(subpath.clone());
            }
        }
        if !changed {
            continue;
        }
        let rounded = Path::new(subpaths);
        if rounded.is_empty() {
            state.set_status(
                StatusLevel::Warning,
                "No corners could be rounded on the selected shapes",
            );
            return;
        }
        commands.push(Command::SetShapeGeometry {
            id: shape.id,
            kind: ShapeKind::Path(rounded),
            transform: Transform::identity(),
        });
        converted.push(shape.id);
    }
    apply_batch(state, "Round corners", commands);
    for id in converted {
        state.primary_shapes.remove(&id);
    }
}

fn selected_shapes(state: &AppState) -> Vec<Shape> {
    state
        .selection
        .iter()
        .filter_map(|id| state.document.shape(*id).cloned())
        .collect()
}

fn selected_units(state: &AppState) -> Vec<Vec<Shape>> {
    let mut units = Vec::new();
    let mut seen_shapes = HashSet::new();
    let mut seen_groups = HashSet::new();
    for shape_id in &state.selection {
        if let Some(group_id) = state.document.root_group_for_shape(*shape_id) {
            if seen_groups.insert(group_id) {
                let shapes: Vec<Shape> = state
                    .document
                    .shapes_in_group(group_id)
                    .into_iter()
                    .filter_map(|id| state.document.shape(id).cloned())
                    .collect();
                seen_shapes.extend(shapes.iter().map(|shape| shape.id));
                units.push(shapes);
            }
        } else if seen_shapes.insert(*shape_id)
            && let Some(shape) = state.document.shape(*shape_id)
        {
            units.push(vec![shape.clone()]);
        }
    }
    units
}

pub(crate) fn geometry_from_shapes(shapes: &[Shape]) -> Result<MultiPolygon<f64>, ()> {
    let mut shapes = shapes.iter();
    let Some(first) = shapes.next() else {
        return Err(());
    };
    let mut geometry = geometry_from_shape(first)?;
    for shape in shapes {
        let next = geometry_from_shape(shape)?;
        geometry = geometry.boolean_op_with_fill_rule(&next, OpType::Union, FillRule::EvenOdd);
    }
    Ok(geometry)
}

pub fn shape_fully_contains(outer: &Shape, inner: &Shape) -> bool {
    let Ok(outer_geometry) = geometry_from_shape(outer) else {
        return false;
    };
    let Ok(inner_geometry) = geometry_from_shape(inner) else {
        let Ok(polylines) = flatten_path(&inner.world_path(), FLATTEN_TOLERANCE_MM) else {
            return false;
        };
        return polylines.iter().all(|polyline| {
            polyline.points.windows(2).all(|pair| {
                let distance = pair[0].distance(pair[1]);
                let steps = (distance / 0.25).ceil().max(1.0) as usize;
                (0..=steps).all(|step| {
                    let t = step as f64 / steps as f64;
                    let point = GeoPoint::new(
                        pair[0].x + (pair[1].x - pair[0].x) * t,
                        pair[0].y + (pair[1].y - pair[0].y) * t,
                    );
                    outer_geometry.contains(&point)
                })
            })
        });
    };
    inner_geometry
        .boolean_op_with_fill_rule(&outer_geometry, OpType::Difference, FillRule::EvenOdd)
        .0
        .is_empty()
}

fn geometry_from_shape(shape: &Shape) -> Result<MultiPolygon<f64>, ()> {
    let flattened = flatten_path(&shape.world_path(), FLATTEN_TOLERANCE_MM).map_err(|_| ())?;
    if flattened.is_empty()
        || flattened
            .iter()
            .any(|path| !path.closed || path.points.len() < 4)
    {
        return Err(());
    }
    let mut filled = MultiPolygon(Vec::new());
    for polyline in flattened {
        let ring = LineString(
            polyline
                .points
                .into_iter()
                .map(|point| Coord {
                    x: point.x,
                    y: point.y,
                })
                .collect(),
        );
        let contour = MultiPolygon(vec![Polygon::new(ring, Vec::new())]);
        // SVG and PhotonForge paths use even-odd fill semantics. Folding
        // contours one at a time preserves holes and resolves overlaps.
        filled = filled.boolean_op_with_fill_rule(&contour, OpType::Xor, FillRule::EvenOdd);
    }
    Ok(filled)
}

fn path_from_geometry(geometry: &MultiPolygon<f64>) -> Path {
    let mut subpaths = Vec::new();
    for polygon in &geometry.0 {
        append_ring(&mut subpaths, polygon.exterior());
        for ring in polygon.interiors() {
            append_ring(&mut subpaths, ring);
        }
    }
    Path::new(subpaths)
}

fn append_ring(subpaths: &mut Vec<SubPath>, ring: &LineString<f64>) {
    let points: Vec<Point> = ring
        .0
        .iter()
        .map(|coordinate| Point::new(coordinate.x, coordinate.y))
        .collect();
    if points.len() < 4 {
        return;
    }
    let segments = points
        .windows(2)
        .map(|pair| Segment::Line {
            from: pair[0],
            to: pair[1],
        })
        .collect();
    if let Ok(path) = SubPath::new(segments, true) {
        subpaths.push(path);
    }
}

fn fillet_subpath(subpath: &SubPath, radius: f64, selected: &HashSet<usize>) -> Option<SubPath> {
    let segments = subpath.segments();
    let closed = subpath.is_closed();
    let edge_count = segments.len();
    let mut vertices: Vec<_> = segments.iter().map(Segment::start).collect();
    if !closed {
        vertices.push(segments.last()?.end());
    }
    let mut corners: Vec<Option<(Point, Point, Point, f64, f64)>> = vec![None; vertices.len()];
    for &index in selected {
        if index >= vertices.len() || (!closed && (index == 0 || index == edge_count)) {
            continue;
        }
        let previous_edge = if index == 0 {
            edge_count - 1
        } else {
            index - 1
        };
        let next_edge = index % edge_count;
        let (
            Segment::Line {
                from: previous,
                to: vertex,
            },
            Segment::Line { to: next, .. },
        ) = (segments[previous_edge], segments[next_edge])
        else {
            continue;
        };
        let incoming = (vertex - previous).normalize()?;
        let outgoing = (next - vertex).normalize()?;
        let turn = incoming.cross(outgoing).atan2(incoming.dot(outgoing));
        let tangent_factor = (turn.abs() * 0.5).tan();
        if tangent_factor.abs() < 1e-8
            || turn.abs() < 1e-6
            || (std::f64::consts::PI - turn.abs()).abs() < 1e-6
        {
            continue;
        }
        // Keep the tangent offset signed. A negative radius puts the arc on
        // the opposite side of the corner and moves both tangent points past
        // the vertex; using abs(radius) here makes the arc endpoints and
        // center disagree, so SubPath::new rejects the geometry.
        let max_distance = (vertex.distance(previous).min(vertex.distance(next)) * 0.49).max(0.0);
        let distance = radius.signum() * (radius.abs() * tangent_factor).min(max_distance);
        let signed_radius = distance / tangent_factor;
        let incoming_point = vertex - incoming * distance;
        let outgoing_point = vertex + outgoing * distance;
        let normal = Vec2::new(-incoming.y, incoming.x) * turn.signum();
        let center = incoming_point + normal * signed_radius;
        let start_angle = (incoming_point.y - center.y).atan2(incoming_point.x - center.x);
        corners[index] = Some((incoming_point, outgoing_point, center, start_angle, turn));
    }
    if corners.iter().all(Option::is_none) {
        return None;
    }
    let mut output = Vec::new();
    for edge in 0..edge_count {
        let next_vertex = if edge + 1 == vertices.len() {
            0
        } else {
            edge + 1
        };
        match segments[edge] {
            Segment::Line { .. } => {
                let from = corners[edge].map_or(vertices[edge], |corner| corner.1);
                let to = corners[next_vertex].map_or(vertices[next_vertex], |corner| corner.0);
                if from.distance(to) > 1e-9 {
                    output.push(Segment::Line { from, to });
                }
            }
            _ => output.push(segments[edge]),
        }
        if let Some((incoming, end, center, start_angle, direction)) = corners[next_vertex] {
            let end_angle = (end.y - center.y).atan2(end.x - center.x);
            let arc_radius = incoming.distance(center);
            output.push(Segment::Arc {
                center,
                radii: Vec2::new(arc_radius, arc_radius),
                x_rotation: 0.0,
                start_angle,
                sweep_angle: signed_sweep(start_angle, end_angle, direction.signum()),
            });
        }
    }
    SubPath::new(output, closed).ok()
}

fn sharpen_arc_subpath(subpath: &SubPath, selected_arcs: &HashSet<usize>) -> Option<SubPath> {
    let segments = subpath.segments();
    let count = segments.len();
    let mut replacements: HashMap<usize, Segment> = HashMap::new();
    let mut removed = HashSet::new();
    for &index in selected_arcs {
        if !matches!(segments.get(index), Some(Segment::Arc { .. })) {
            continue;
        }
        if !subpath.is_closed() && (index == 0 || index + 1 >= count) {
            continue;
        }
        let previous = if index == 0 { count - 1 } else { index - 1 };
        let next = (index + 1) % count;
        let (Segment::Line { from: p0, to: p1 }, Segment::Line { to: p3, .. }) =
            (segments[previous], segments[next])
        else {
            continue;
        };
        let Some(corner) = line_intersection(p0, p1, segments[next].start(), p3) else {
            continue;
        };
        if replacements.contains_key(&previous) || replacements.contains_key(&next) {
            continue;
        }
        replacements.insert(
            previous,
            Segment::Line {
                from: p0,
                to: corner,
            },
        );
        replacements.insert(
            next,
            Segment::Line {
                from: corner,
                to: p3,
            },
        );
        removed.insert(index);
    }
    if removed.is_empty() {
        return None;
    }
    let output: Vec<_> = (0..count)
        .filter_map(|index| {
            if removed.contains(&index) {
                None
            } else {
                Some(replacements.get(&index).copied().unwrap_or(segments[index]))
            }
        })
        .collect();
    SubPath::new(output, subpath.is_closed()).ok()
}

fn line_intersection(a: Point, b: Point, c: Point, d: Point) -> Option<Point> {
    let r = b - a;
    let s = d - c;
    let determinant = r.cross(s);
    if determinant.abs() < 1e-10 {
        return None;
    }
    let t = (c - a).cross(s) / determinant;
    Some(a + r * t)
}

fn resize_slots_plan(state: &AppState) -> (Vec<(ShapeId, Path)>, usize, usize) {
    if !state.resize_slots_old_mm.is_finite()
        || state.resize_slots_old_mm <= 0.0
        || !state.resize_slots_new_mm.is_finite()
        || state.resize_slots_new_mm <= 0.0
        || !state.resize_slots_tolerance_mm.is_finite()
        || state.resize_slots_tolerance_mm < 0.0
    {
        return (Vec::new(), 0, state.selection.len());
    }
    let mut results = Vec::new();
    let mut candidates_total = 0;
    let mut unsupported = 0;
    for id in &state.selection {
        if state.document.is_grouped_shape(*id) {
            unsupported += 1;
            continue;
        }
        let Some(shape) = state.document.shape(*id) else {
            unsupported += 1;
            continue;
        };
        let path = shape.world_path();
        let mut changed_any = false;
        let mut candidate_count = 0;
        let mut output_subpaths = Vec::with_capacity(path.subpaths().len());
        for subpath in path.subpaths() {
            let segments = subpath.segments();
            if !subpath.is_closed()
                || segments.len() < 4
                || segments
                    .iter()
                    .any(|segment| !matches!(segment, Segment::Line { .. }))
            {
                unsupported += 1;
                output_subpaths.push(subpath.clone());
                continue;
            }
            let vertices: Vec<_> = segments.iter().map(Segment::start).collect();
            let twice_area: f64 = (0..vertices.len())
                .map(|index| {
                    (vertices[index] - Point::ORIGIN)
                        .cross(vertices[(index + 1) % vertices.len()] - Point::ORIGIN)
                })
                .sum();
            if twice_area.abs() < 1e-9 {
                unsupported += 1;
                output_subpaths.push(subpath.clone());
                continue;
            }
            let orientation = twice_area.signum();
            let mut delta_by_vertex = vec![Vec2::new(0.0, 0.0); vertices.len()];
            let mut contributions = vec![0_u32; vertices.len()];
            for index in 0..vertices.len() {
                let start = vertices[index];
                let end = vertices[(index + 1) % vertices.len()];
                let edge = end - start;
                let length = edge.length();
                if (length - state.resize_slots_old_mm).abs() > state.resize_slots_tolerance_mm
                    || length <= 1e-9
                {
                    continue;
                }
                let previous = start - vertices[(index + vertices.len() - 1) % vertices.len()];
                let next = vertices[(index + 2) % vertices.len()] - end;
                let turn_before = previous.cross(edge);
                let turn_after = edge.cross(next);
                let normalized_before = turn_before.abs() / (previous.length() * length).max(1e-9);
                let normalized_after = turn_after.abs() / (next.length() * length).max(1e-9);
                if normalized_before < 0.5
                    || normalized_after < 0.5
                    || turn_before * turn_after <= 0.0
                {
                    continue;
                }
                let is_tab = turn_before * orientation > 0.0 && turn_after * orientation > 0.0;
                let is_slot = turn_before * orientation < 0.0 && turn_after * orientation < 0.0;
                if !is_tab && !is_slot {
                    continue;
                }
                let adjust_width = is_slot && state.resize_slots_width;
                let adjust_depth = is_slot && state.resize_slots_depth;
                let adjust_tab = is_tab && state.resize_tabs_height;
                if !(adjust_width || adjust_depth || adjust_tab) {
                    continue;
                }
                candidate_count += 1;
                let unit = edge * (1.0 / length);
                let inside_normal = Vec2::new(-unit.y, unit.x) * orientation;
                let mut start_delta = Vec2::new(0.0, 0.0);
                let mut end_delta = Vec2::new(0.0, 0.0);
                let size_delta = state.resize_slots_new_mm - state.resize_slots_old_mm;
                if adjust_width {
                    start_delta = start_delta - unit * (size_delta * 0.5);
                    end_delta = end_delta + unit * (size_delta * 0.5);
                }
                if adjust_depth {
                    start_delta = start_delta + inside_normal * size_delta;
                    end_delta = end_delta + inside_normal * size_delta;
                }
                if adjust_tab {
                    start_delta = start_delta - inside_normal * size_delta;
                    end_delta = end_delta - inside_normal * size_delta;
                }
                delta_by_vertex[index] = delta_by_vertex[index] + start_delta;
                delta_by_vertex[(index + 1) % vertices.len()] =
                    delta_by_vertex[(index + 1) % vertices.len()] + end_delta;
                contributions[index] += 1;
                contributions[(index + 1) % vertices.len()] += 1;
            }
            let mut changed_vertices = vertices.clone();
            for index in 0..vertices.len() {
                if contributions[index] > 0 {
                    changed_vertices[index] = vertices[index]
                        + delta_by_vertex[index] * (1.0 / contributions[index] as f64);
                }
            }
            let new_segments: Vec<_> = (0..vertices.len())
                .map(|index| Segment::Line {
                    from: changed_vertices[index],
                    to: changed_vertices[(index + 1) % vertices.len()],
                })
                .collect();
            if candidate_count > 0
                && let Ok(updated) = SubPath::new(new_segments, true)
            {
                changed_any = true;
                output_subpaths.push(updated);
            } else {
                output_subpaths.push(subpath.clone());
            }
        }
        candidates_total += candidate_count;
        if changed_any {
            results.push((*id, Path::new(output_subpaths)));
        }
    }
    (results, candidates_total, unsupported)
}

pub fn show_resize_slots_dialog(ctx: &egui::Context, state: &mut AppState) {
    if !state.resize_slots_dialog_open {
        state.resize_slots_preview_paths.clear();
        return;
    }
    let mut open = state.resize_slots_dialog_open;
    let mut apply = false;
    let mut accept = false;
    let mut cancel = false;
    let (preview, count, unsupported) = resize_slots_plan(state);
    egui::Window::new("Resize Slots & Tabs")
        .open(&mut open)
        .resizable(false)
        .default_size(vec2(390.0, 355.0))
        .show(ctx, |ui| {
            ui.label("Adjust sharp, ungrouped vector slots and tabs to a new material thickness.");
            ui.horizontal(|ui| { ui.label("Old thickness"); ui.add(egui::DragValue::new(&mut state.resize_slots_old_mm).range(0.01..=100.0).speed(0.1).suffix(" mm")); });
            ui.horizontal(|ui| { ui.label("New thickness"); ui.add(egui::DragValue::new(&mut state.resize_slots_new_mm).range(0.01..=100.0).speed(0.1).suffix(" mm")); });
            ui.horizontal(|ui| { ui.label("Tolerance"); ui.add(egui::DragValue::new(&mut state.resize_slots_tolerance_mm).range(0.0..=10.0).speed(0.05).suffix(" mm")); });
            ui.separator();
            ui.label("Adjust");
            ui.checkbox(&mut state.resize_slots_depth, "Slot depth");
            ui.checkbox(&mut state.resize_slots_width, "Slot width");
            ui.checkbox(&mut state.resize_tabs_height, "Tab height");
            ui.separator();
            ui.label(format!("Preview: {count} matching slot/tab segment(s) in {} object(s)", preview.len()));
            if unsupported > 0 { ui.colored_label(Color32::YELLOW, format!("Skipped {unsupported} grouped, curved, open, or unsupported object/path item(s).")); }
            if count == 0 { ui.colored_label(Color32::GRAY, "No sharp slot or tab edges match the old thickness and tolerance."); }
            ui.horizontal(|ui| {
                apply = ui.add_enabled(count > 0, egui::Button::new("Apply and continue")).clicked();
                accept = ui.add_enabled(count > 0, egui::Button::new("OK")).clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    state.resize_slots_dialog_open = open && !accept && !cancel;
    if accept || apply {
        apply_resize_slots(state);
    }
    if accept || cancel || !open {
        state.resize_slots_preview_paths.clear();
    } else {
        state.resize_slots_preview_paths = resize_slots_plan(state)
            .0
            .into_iter()
            .map(|(_, path)| path)
            .collect();
    }
}

fn apply_resize_slots(state: &mut AppState) {
    let (results, count, _) = resize_slots_plan(state);
    if results.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "No eligible slot or tab geometry matched these settings",
        );
        return;
    }
    let converted: Vec<_> = results.iter().map(|(id, _)| *id).collect();
    let commands = results
        .into_iter()
        .map(|(id, path)| Command::SetShapeGeometry {
            id,
            kind: ShapeKind::Path(path),
            transform: Transform::identity(),
        })
        .collect();
    apply_batch(state, "Resize slots and tabs", commands);
    for id in converted {
        state.primary_shapes.remove(&id);
        state.text_objects.remove(&id);
    }
    state.resize_slots_old_mm = state.resize_slots_new_mm;
    state.set_status(
        StatusLevel::Info,
        format!("Adjusted {count} slot/tab segment(s)"),
    );
}

fn signed_sweep(start: f64, end: f64, direction: f64) -> f64 {
    let mut sweep = end - start;
    if direction > 0.0 {
        while sweep <= 0.0 {
            sweep += std::f64::consts::TAU;
        }
    } else {
        while sweep >= 0.0 {
            sweep -= std::f64::consts::TAU;
        }
    }
    sweep
}

fn apply_batch(state: &mut AppState, label: &'static str, commands: Vec<Command>) {
    if commands.is_empty() {
        return;
    }
    actions::apply(state, Command::Batch { label, commands });
}
