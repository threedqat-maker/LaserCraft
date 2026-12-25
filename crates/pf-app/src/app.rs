//! Top-level application state and the root UI layout.

use std::time::Duration;

use egui::{Color32, Key, KeyboardShortcut, Modifiers, Pos2, Sense, Stroke, StrokeKind};
use pf_core::layer::PALETTE;

use crate::actions;
use crate::modifiers;
use crate::panels::{
    canvas, connection, console, control, import_warnings, layers, machine, preview,
};
use crate::state::{AppState, CanvasTool, SideTab, StatusLevel};
use crate::top_toolbar;

const IMPORT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::I);
const OPEN_PROJECT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const SAVE_PROJECT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const DRAW_LINE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::L);
const MEASURE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::M);
const TRIM_SHAPES: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);
const AUTO_JOIN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::J);
const TRACE_IMAGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::T);
const ADJUST_IMAGE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::I);
const GROUP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::G);
const UNGROUP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::U);
const SAVE_GCODE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
const REDO_SHIFT: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);

pub struct LaserCraftApp {
    state: AppState,
}

impl Default for LaserCraftApp {
    fn default() -> Self {
        LaserCraftApp {
            state: AppState::new(),
        }
    }
}

impl eframe::App for LaserCraftApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        actions::poll_jobs(&mut self.state);
        actions::poll_device(&mut self.state);
        crate::nesting::poll_worker(&mut self.state);
        top_toolbar::refresh_linked_path_text(&mut self.state);
        if self.state.job.is_some()
            || self.state.device.connection.is_some()
            || self.state.nesting_worker.is_some()
        {
            ui.ctx().request_repaint_after(JOB_POLL);
        }
        handle_shortcuts(ui, &mut self.state);
        egui::Panel::top("menu_bar").show(ui, |ui| show_menu_bar(ui, &mut self.state));
        egui::Panel::top("object_toolbar").show(ui, |ui| top_toolbar::show(ui, &mut self.state));
        egui::Panel::top("tools_toolbar")
            .show(ui, |ui| modifiers::show_toolbar(ui, &mut self.state));
        egui::Panel::bottom("status_bar").show(ui, |ui| show_status_bar(ui, &mut self.state));
        egui::Panel::left("tool_bar")
            .resizable(false)
            .default_size(58.0)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    tool_button(ui, &mut self.state, CanvasTool::Select, "Select: click a shape to select it; drag to move or resize. Shift-click adds to the selection.");
                    tool_button(ui, &mut self.state, CanvasTool::Rectangle, "Rectangle: click and drag on the work area to draw a rectangle.");
                    tool_button(ui, &mut self.state, CanvasTool::Ellipse, "Ellipse: click and drag on the work area to draw an ellipse.");
                    shape_tool_button(ui, &mut self.state);
                    tool_button(ui, &mut self.state, CanvasTool::Line, "Draw Lines (Ctrl/Cmd+L): click to add connected vertices. Press S to toggle smooth-node mode, or click and drag to set a curve handle. Snap to objects or grid; hold Alt for a wider object snap range and alignment guides, Ctrl/Cmd to toggle snapping and suppress auto-join for nodes placed while held. Click the start point to close; right-click or press Esc to finish open. Shift snaps to 45°. Right-click this tool for snap settings.");
                    tool_button(ui, &mut self.state, CanvasTool::Text, "Text: click the work area and type. Ctrl+Enter finishes; Esc cancels. Click existing LaserCraft text to edit it.");
                    tool_button(ui, &mut self.state, CanvasTool::Measure, "Measure (Alt+M): click a shape or segment for dimensions, or drag between two points. Hold Shift to constrain the measurement to 45° increments.");
                    tool_button(ui, &mut self.state, CanvasTool::EditNodes, "Edit Nodes: click nodes to select; drag empty canvas to marquee-select multiple nodes; drag nodes or curve handles to move them. I inserts a node, S smooths, L makes a line, C makes a corner, D deletes, B breaks, T trims, E extends, A aligns. Right-click for the full menu.");
                    tool_button(ui, &mut self.state, CanvasTool::Trim, "Trim Shapes (Ctrl/Cmd+K): hover a vector segment to preview the section removed between intersections, then click. Shift-click preserves the removed piece on the active layer. Ctrl/Cmd-click disables automatic joining. Esc returns to Select.");
                    tool_button(ui, &mut self.state, CanvasTool::TwoPointTransform, "Two-Point Rotate / Scale: click to place a pivot, then drag from a second point to rotate the selection around it. Hold Shift while dragging to scale uniformly. Object snapping applies; Esc cancels.");
                });
            });
        if self.state.device.show_console {
            egui::Panel::bottom("console")
                .resizable(true)
                .default_size(180.0)
                .show(ui, |ui| console::show_console(ui, &mut self.state));
        }
        egui::Panel::right("side_panel")
            .resizable(true)
            .default_size(390.0)
            .min_size(320.0)
            .show(ui, |ui| show_side_panel(ui, &mut self.state));
        layers::show_layer_control_dialog(ui.ctx(), &mut self.state);
        modifiers::show_offset_dialog(ui.ctx(), &mut self.state);
        modifiers::show_boolean_dialog(ui.ctx(), &mut self.state);
        modifiers::show_array_dialog(ui.ctx(), &mut self.state);
        modifiers::show_copy_path_dialog(ui.ctx(), &mut self.state);
        modifiers::show_resize_slots_dialog(ui.ctx(), &mut self.state);
        crate::nesting::show_dialog(ui.ctx(), &mut self.state);
        egui::CentralPanel::default().show(ui, |ui| canvas::show_canvas(ui, &mut self.state));
        import_warnings::show_import_warnings(ui, &mut self.state);
        show_unsaved_project_dialog(ui.ctx(), &mut self.state);
        crate::measure::show_dialog(ui.ctx(), &mut self.state);
        crate::image_trace::show_dialog(ui.ctx(), &mut self.state);
        crate::image_tools::show_dialogs(ui.ctx(), &mut self.state);
    }
}

fn tool_button(ui: &mut egui::Ui, state: &mut AppState, tool: CanvasTool, label: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 32.0), Sense::click());
    let painter = ui.painter();
    if state.canvas_tool == tool {
        painter.rect_filled(rect.shrink(1.0), 4.0, ui.visuals().selection.bg_fill);
    }
    let color = if state.canvas_tool == tool {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    draw_tool_icon(painter, rect, tool, color);
    let clicked = response.clicked();
    let response = response.on_hover_text(label);
    if tool == CanvasTool::EditNodes {
        response.context_menu(|ui| canvas::show_node_editor_menu(ui, state));
    } else if tool == CanvasTool::Line {
        response.context_menu(|ui| {
            ui.label("Snapping");
            ui.checkbox(&mut state.object_snapping_enabled, "Snap to objects");
            ui.add(
                egui::DragValue::new(&mut state.snap_distance_px)
                    .speed(0.5)
                    .range(2.0..=80.0)
                    .suffix(" px object range"),
            );
            ui.separator();
            ui.checkbox(&mut state.grid_snapping_enabled, "Snap to grid");
            ui.add(
                egui::DragValue::new(&mut state.grid_snap_spacing_mm)
                    .speed(0.1)
                    .range(0.1..=1000.0)
                    .suffix(" mm grid spacing"),
            );
            ui.small("Grid snap spacing is independent of the visual grid.");
            ui.small("Alt widens object snapping and shows alignment guides.");
            ui.small("Ctrl/Cmd temporarily toggles both snap types and suppresses auto-join at placed nodes.");
        });
    }
    if clicked {
        if tool == CanvasTool::EditNodes
            && state
                .selection
                .iter()
                .any(|id| state.document.is_grouped_shape(*id))
        {
            state.set_status(
                crate::state::StatusLevel::Warning,
                "Ungroup objects before editing their nodes",
            );
            return;
        }
        if state.canvas_tool == CanvasTool::Text && tool != CanvasTool::Text {
            top_toolbar::finish_text_edit(state);
        }
        if state.canvas_tool == CanvasTool::RoundCorners {
            state.rounding_nodes.clear();
        }
        if state.canvas_tool == CanvasTool::Line && tool != CanvasTool::Line {
            state.line_nodes.clear();
            state.interaction = crate::state::Interaction::Idle;
        }
        if state.canvas_tool == CanvasTool::Measure && tool != CanvasTool::Measure {
            state.measure_drag = None;
        }
        if state.canvas_tool == CanvasTool::Trim && tool != CanvasTool::Trim {
            state.trim_preview = None;
        }
        if tool == CanvasTool::TwoPointTransform && state.selection.is_empty() {
            state.set_status(
                crate::state::StatusLevel::Warning,
                "Select one or more objects before using Two-Point Rotate / Scale",
            );
            return;
        }
        if tool != CanvasTool::TwoPointTransform {
            state.two_point_pivot = None;
        } else {
            state.two_point_pivot = None;
            state.set_status(
                crate::state::StatusLevel::Info,
                "Click to place a pivot, then drag from a second point; Shift scales",
            );
        }
        state.canvas_tool = tool;
        if tool != CanvasTool::EditNodes {
            state.selected_node = None;
            state.selected_nodes.clear();
            state.selected_segment = None;
            state.selected_segment_point = None;
        }
    }
}

fn shape_tool_button(ui: &mut egui::Ui, state: &mut AppState) {
    ui.horizontal(|ui| {
        let tool = state.last_shape_tool;
        let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 32.0), Sense::click());
        if state.canvas_tool == tool {
            ui.painter()
                .rect_filled(rect.shrink(1.0), 4.0, ui.visuals().selection.bg_fill);
        }
        let color = if state.canvas_tool == tool {
            Color32::WHITE
        } else {
            ui.visuals().text_color()
        };
        draw_tool_icon(ui.painter(), rect, tool, color);
        let response = response.on_hover_text(format!(
            "{}: click and drag to draw. Open the arrow for primary shapes and options.",
            shape_tool_name(tool)
        ));
        if response.clicked() {
            activate_canvas_tool(state, tool);
        }
        ui.menu_button("▾", |ui| {
            ui.label("Primary shapes");
            ui.separator();
            for (shape, name) in primary_shape_choices() {
                if ui
                    .selectable_label(state.last_shape_tool == shape, name)
                    .clicked()
                {
                    state.last_shape_tool = shape;
                    activate_canvas_tool(state, shape);
                    ui.close();
                }
            }
            ui.separator();
            ui.label("Creation options");
            match state.last_shape_tool {
                CanvasTool::Rectangle => {
                    ui.add(
                        egui::DragValue::new(&mut state.shape_corner_radius_mm)
                            .range(0.0..=1000.0)
                            .suffix(" mm radius"),
                    );
                }
                CanvasTool::Polygon => {
                    ui.add(
                        egui::DragValue::new(&mut state.polygon_sides)
                            .range(3..=128)
                            .prefix("Sides "),
                    );
                }
                CanvasTool::Star => {
                    ui.add(
                        egui::DragValue::new(&mut state.star_points)
                            .range(3..=64)
                            .prefix("Points "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.star_ratio)
                            .range(0.0..=1.0)
                            .prefix("Ratio "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.star_bulge)
                            .range(0.0..=1.0)
                            .prefix("Bulge "),
                    );
                }
                CanvasTool::DualStar => {
                    ui.add(
                        egui::DragValue::new(&mut state.star_points)
                            .range(3..=64)
                            .prefix("Points per set "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.star_ratio)
                            .range(0.0..=1.0)
                            .prefix("Ratio 1 "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.star_ratio2)
                            .range(0.0..=1.0)
                            .prefix("Ratio 2 "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut state.star_bulge)
                            .range(0.0..=1.0)
                            .prefix("Bulge "),
                    );
                }
                _ => {}
            }
            ui.small("Ctrl/Cmd: draw from center · Shift: constrain to regular proportions");
        });
    });
}

fn activate_canvas_tool(state: &mut AppState, tool: CanvasTool) {
    if tool == CanvasTool::EditNodes
        && state
            .selection
            .iter()
            .any(|id| state.document.is_grouped_shape(*id))
    {
        state.set_status(
            crate::state::StatusLevel::Warning,
            "Ungroup objects before editing their nodes",
        );
        return;
    }
    if state.canvas_tool == CanvasTool::Text && tool != CanvasTool::Text {
        top_toolbar::finish_text_edit(state);
    }
    if state.canvas_tool == CanvasTool::RoundCorners {
        state.rounding_nodes.clear();
    }
    if state.canvas_tool == CanvasTool::Line && tool != CanvasTool::Line {
        state.line_nodes.clear();
        state.interaction = crate::state::Interaction::Idle;
    }
    if state.canvas_tool == CanvasTool::Measure && tool != CanvasTool::Measure {
        state.measure_drag = None;
    }
    if state.canvas_tool == CanvasTool::Trim && tool != CanvasTool::Trim {
        state.trim_preview = None;
    }
    if tool == CanvasTool::TwoPointTransform && state.selection.is_empty() {
        state.set_status(
            crate::state::StatusLevel::Warning,
            "Select one or more objects before using Two-Point Rotate / Scale",
        );
        return;
    }
    if tool != CanvasTool::TwoPointTransform {
        state.two_point_pivot = None;
    } else {
        state.two_point_pivot = None;
        state.set_status(
            crate::state::StatusLevel::Info,
            "Click to place a pivot, then drag from a second point; Shift scales",
        );
    }
    state.canvas_tool = tool;
    if tool != CanvasTool::EditNodes {
        state.selected_node = None;
        state.selected_nodes.clear();
        state.selected_segment = None;
        state.selected_segment_point = None;
    }
}

fn primary_shape_choices() -> [(CanvasTool, &'static str); 8] {
    [
        (CanvasTool::Rectangle, "Rectangle"),
        (CanvasTool::Ellipse, "Ellipse"),
        (CanvasTool::Triangle, "Triangle"),
        (CanvasTool::Pentagon, "Pentagon"),
        (CanvasTool::Polygon, "Polygon"),
        (CanvasTool::Octagon, "Octagon"),
        (CanvasTool::Star, "Star"),
        (CanvasTool::DualStar, "Dual Star"),
    ]
}

fn shape_tool_name(tool: CanvasTool) -> &'static str {
    primary_shape_choices()
        .into_iter()
        .find(|(shape, _)| *shape == tool)
        .map_or("Shape", |(_, name)| name)
}

fn draw_tool_icon(painter: &egui::Painter, rect: egui::Rect, tool: CanvasTool, color: Color32) {
    let center = rect.center();
    let stroke = Stroke::new(1.6, color);
    let point = |x: f32, y: f32| Pos2::new(center.x + x, center.y + y);
    match tool {
        CanvasTool::Select => {
            let points = [
                point(-7.0, -9.0),
                point(-7.0, 8.0),
                point(-2.0, 4.0),
                point(1.0, 10.0),
                point(4.0, 8.5),
                point(1.0, 3.0),
                point(7.0, 3.0),
            ];
            painter.add(egui::Shape::closed_line(points.to_vec(), stroke));
        }
        CanvasTool::Rectangle => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(16.0, 13.0)),
                0.0,
                stroke,
                StrokeKind::Middle,
            );
        }
        CanvasTool::Ellipse => {
            painter.add(egui::Shape::ellipse_stroke(
                center,
                egui::vec2(8.0, 6.5),
                stroke,
            ));
        }
        CanvasTool::Triangle
        | CanvasTool::Pentagon
        | CanvasTool::Polygon
        | CanvasTool::Octagon
        | CanvasTool::Star
        | CanvasTool::DualStar => {
            let (count, ratio) = match tool {
                CanvasTool::Triangle => (3, None),
                CanvasTool::Pentagon => (5, None),
                CanvasTool::Polygon => (6, None),
                CanvasTool::Octagon => (8, None),
                CanvasTool::Star => (10, Some(0.48)),
                CanvasTool::DualStar => (16, Some(0.68)),
                _ => unreachable!(),
            };
            let points = (0..count)
                .map(|i| {
                    let angle = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * i as f32 / count as f32;
                    let radius = if i % 2 == 1 {
                        ratio.unwrap_or(1.0)
                    } else {
                        1.0
                    };
                    point(8.0 * radius * angle.cos(), 8.0 * radius * angle.sin())
                })
                .collect();
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        CanvasTool::Line => {
            painter.line_segment([point(-8.0, 7.0), point(8.0, -7.0)], stroke);
        }
        CanvasTool::Text => {
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "A",
                egui::FontId::proportional(20.0),
                color,
            );
        }
        CanvasTool::EditNodes => {
            let nodes = [point(-8.0, 5.0), point(0.0, -5.0), point(8.0, 5.0)];
            painter.add(egui::Shape::line(nodes.to_vec(), stroke));
            for node in nodes {
                painter.circle_filled(node, 2.5, ui_icon_node_fill(color));
                painter.circle_stroke(node, 2.5, stroke);
            }
        }
        CanvasTool::Trim => {
            painter.line_segment([point(-8.0, -7.0), point(7.0, 8.0)], stroke);
            painter.line_segment([point(-8.0, 7.0), point(7.0, -8.0)], stroke);
            painter.circle_stroke(point(-5.0, -4.0), 3.0, stroke);
            painter.circle_stroke(point(4.0, 5.0), 3.0, stroke);
        }
        CanvasTool::RoundCorners => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(16.0, 16.0)),
                4.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.circle_filled(point(5.0, 5.0), 2.0, color);
        }
        CanvasTool::Measure => {
            painter.line_segment([point(-8.0, 7.0), point(8.0, -7.0)], stroke);
            for (x, y) in [(-5.0, 4.0), (0.0, -1.0), (5.0, -6.0)] {
                painter.line_segment([point(x - 1.5, y + 1.5), point(x + 1.5, y - 1.5)], stroke);
            }
        }
        CanvasTool::TwoPointTransform => {
            painter.circle_stroke(point(-4.0, 3.0), 4.5, stroke);
            painter.circle_filled(point(-4.0, 3.0), 1.8, color);
            painter.line_segment([point(0.0, 0.0), point(8.0, -7.0)], stroke);
            painter.circle_filled(point(8.0, -7.0), 2.0, color);
        }
        CanvasTool::WarpDeform => {
            painter.add(egui::Shape::line(
                [point(-7.0, -6.0), point(0.0, -3.0), point(7.0, -7.0)].to_vec(),
                stroke,
            ));
            painter.add(egui::Shape::line(
                [point(-7.0, 6.0), point(0.0, 3.0), point(7.0, 7.0)].to_vec(),
                stroke,
            ));
        }
    }
}

fn ui_icon_node_fill(color: Color32) -> Color32 {
    color.gamma_multiply(0.35)
}

fn show_menu_bar(ui: &mut egui::Ui, state: &mut AppState) {
    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            if ui
                .add(
                    egui::Button::new("Open Project…")
                        .shortcut_text(ui.ctx().format_shortcut(&OPEN_PROJECT)),
                )
                .clicked()
            {
                actions::open_project(state);
            }
            if ui
                .add(
                    egui::Button::new("Save Project")
                        .shortcut_text(ui.ctx().format_shortcut(&SAVE_PROJECT)),
                )
                .clicked()
            {
                actions::save_project(state);
            }
            if ui.button("Save Project As…").clicked() {
                actions::save_project_as(state);
            }
            ui.separator();
            let import = ui.add_enabled(
                state.job.is_none(),
                egui::Button::new("Import SVG…").shortcut_text(ui.ctx().format_shortcut(&IMPORT)),
            );
            if import.clicked() {
                actions::import_svg(state);
            }
            if ui.button("Import Image…").clicked() {
                actions::import_raster_image(state);
            }
            let save = ui.add_enabled(
                state.job.is_none(),
                egui::Button::new("Save G-code…")
                    .shortcut_text(ui.ctx().format_shortcut(&SAVE_GCODE)),
            );
            if save.clicked() {
                actions::save_gcode(state);
            }
            ui.separator();
            if ui.button("Quit").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        ui.menu_button("Edit", |ui| {
            let undo = ui.add_enabled(
                state.history.can_undo(),
                egui::Button::new(edit_label("Undo", state.history.undo_label()))
                    .shortcut_text(ui.ctx().format_shortcut(&UNDO)),
            );
            if undo.clicked() {
                actions::undo(state);
            }
            let redo = ui.add_enabled(
                state.history.can_redo(),
                egui::Button::new(edit_label("Redo", state.history.redo_label()))
                    .shortcut_text(ui.ctx().format_shortcut(&REDO)),
            );
            if redo.clicked() {
                actions::redo(state);
            }
            ui.separator();
            let has_selection = !state.selection.is_empty();
            let joinable_selection = has_selection
                && state
                    .selection
                    .iter()
                    .all(|id| !state.document.is_grouped_shape(*id))
                && state.selection.iter().any(|id| {
                    state
                        .document
                        .shape(*id)
                        .is_some_and(|shape| !matches!(shape.kind, pf_core::ShapeKind::Image(_)))
                });
            if ui
                .add_enabled(
                    joinable_selection,
                    egui::Button::new("Auto-Join Selected Paths with Tolerance… (Alt+J)"),
                )
                .clicked()
            {
                state.auto_join_dialog_open = true;
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Convert to Path"))
                .clicked()
            {
                actions::convert_selection_to_paths(state);
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Break Apart"))
                .clicked()
            {
                actions::break_apart_selection(state);
            }
            let has_image = state.selection.iter().any(|id| {
                state
                    .document
                    .shape(*id)
                    .is_some_and(|shape| matches!(shape.kind, pf_core::ShapeKind::Image(_)))
            });
            if ui
                .add_enabled(has_image, egui::Button::new("Adjust Image…"))
                .clicked()
            {
                crate::image_tools::open_adjust_image(state);
            }
            if ui
                .add_enabled(has_image, egui::Button::new("Refresh Image"))
                .clicked()
            {
                crate::image_tools::refresh_or_replace(state, false, false);
            }
            if ui
                .add_enabled(has_image, egui::Button::new("Replace Image…"))
                .clicked()
            {
                crate::image_tools::refresh_or_replace(state, true, false);
            }
            if ui
                .add_enabled(has_image, egui::Button::new("Replace Image to Fit…"))
                .clicked()
            {
                crate::image_tools::refresh_or_replace(state, true, true);
            }
            let has_vectors = state.selection.iter().any(|id| {
                state
                    .document
                    .shape(*id)
                    .is_some_and(|shape| !matches!(shape.kind, pf_core::ShapeKind::Image(_)))
            });
            if ui
                .add_enabled(has_vectors, egui::Button::new("Convert to Bitmap…"))
                .clicked()
            {
                crate::image_tools::open_convert_bitmap(state);
            }
            ui.separator();
            if ui
                .add_enabled(has_selection, egui::Button::new("Close Path (0.5 mm)"))
                .clicked()
            {
                actions::close_selection_paths(state, 0.5, false);
            }
            if ui
                .add_enabled(
                    has_selection,
                    egui::Button::new("Close Selected Paths with Tolerance…"),
                )
                .clicked()
            {
                state.close_paths_dialog_open = true;
            }
            ui.separator();
            if ui.button("Delete Duplicates").clicked() {
                actions::delete_duplicate_shapes(state);
            }
            let optimizable = state.selection.iter().any(|id| {
                state.document.shape(*id).is_some_and(|shape| {
                    !state.document.is_grouped_shape(*id)
                        && !matches!(shape.kind, pf_core::ShapeKind::Image(_))
                })
            });
            if ui
                .add_enabled(optimizable, egui::Button::new("Optimize Selected Shapes…"))
                .clicked()
            {
                state.optimize_shapes_dialog_open = true;
            }
            if ui
                .add_enabled(
                    has_selection,
                    egui::Button::new("Create Rubber-Band Outline…"),
                )
                .clicked()
            {
                state.rubber_band_dialog_open = true;
            }
            if ui
                .add_enabled(
                    actions::can_generate_path_from_cut(state),
                    egui::Button::new("Generate Path From Cut"),
                )
                .clicked()
            {
                actions::generate_path_from_cut(state);
            }
            ui.separator();
            if ui
                .add_enabled(has_selection, egui::Button::new("Warp Selection…"))
                .clicked()
            {
                actions::begin_warp_deform(state, crate::state::WarpMode::Perspective);
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Deform Selection…"))
                .clicked()
            {
                actions::begin_warp_deform(state, crate::state::WarpMode::Mesh);
            }
            if state.canvas_tool == CanvasTool::WarpDeform {
                ui.separator();
                if ui.button("Reset Warp / Deform Handles").clicked() {
                    actions::reset_warp_deform(state);
                }
                if ui.button("Apply Warp / Deform").clicked() {
                    actions::apply_warp_deform_selection(state);
                }
                if ui.button("Cancel Warp / Deform").clicked() {
                    actions::cancel_warp_deform(state);
                }
            }
            ui.separator();
            ui.menu_button("Node editor", |ui| canvas::show_node_editor_menu(ui, state));
        });
        ui.menu_button("Modifiers", |ui| modifiers::show_menu(ui, state));
        ui.menu_button("Tools", |ui| {
            let selected_image = state.selection.iter().any(|id| {
                state
                    .document
                    .shape(*id)
                    .is_some_and(|shape| matches!(&shape.kind, pf_core::ShapeKind::Image(_)))
            });
            let trace = ui.add_enabled(
                selected_image,
                egui::Button::new("Trace Image…")
                    .shortcut_text(ui.ctx().format_shortcut(&TRACE_IMAGE)),
            );
            if trace.clicked() {
                actions::trace_selected_image(state);
            }
            let selected_vectors = state.selection.iter().any(|id| {
                state
                    .document
                    .shape(*id)
                    .is_some_and(|shape| !matches!(shape.kind, pf_core::ShapeKind::Image(_)))
            });
            if ui
                .add_enabled(
                    selected_image && selected_vectors,
                    egui::Button::new("Apply Mask to Image"),
                )
                .clicked()
            {
                crate::image_tools::apply_mask(state);
                ui.close();
            }
            if ui
                .add_enabled(
                    selected_image && selected_vectors,
                    egui::Button::new("Crop Image (destructive)"),
                )
                .clicked()
            {
                crate::image_tools::crop_image(state);
                ui.close();
            }
            let cut_shapes = ui.add_enabled(
                modifiers::can_cut_shapes(state),
                egui::Button::new("Cut Shapes").shortcut_text("Alt+Shift+C"),
            );
            if cut_shapes.clicked() {
                modifiers::cut_shapes(state);
                ui.close();
            }
            if ui
                .add_enabled(
                    !state.selection.is_empty(),
                    egui::Button::new("Resize Slots & Tabs…"),
                )
                .clicked()
            {
                state.resize_slots_dialog_open = true;
                ui.close();
            }
        });
        ui.menu_button("Arrange", |ui| {
            modifiers::show_arrange_menu(ui, state);
            ui.separator();
            if ui
                .add_enabled(
                    modifiers::can_copy_along_path(state),
                    egui::Button::new("Copy Along Path…"),
                )
                .clicked()
            {
                state.copy_path_dialog_open = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    modifiers::can_match_size(state),
                    egui::Button::new("Make Same Width"),
                )
                .clicked()
            {
                modifiers::make_same_size(state, true, ui.input(|input| input.modifiers.shift));
            }
            if ui
                .add_enabled(
                    modifiers::can_match_size(state),
                    egui::Button::new("Make Same Height"),
                )
                .clicked()
            {
                modifiers::make_same_size(state, false, ui.input(|input| input.modifiers.shift));
            }
            let group = ui.add_enabled(
                state.selection.len() > 1,
                egui::Button::new("Group").shortcut_text(ui.ctx().format_shortcut(&GROUP)),
            );
            if group.clicked() {
                actions::group_selection(state);
            }
            let ungroup_enabled = state
                .selection
                .iter()
                .any(|id| state.document.is_grouped_shape(*id));
            let ungroup = ui.add_enabled(
                ungroup_enabled,
                egui::Button::new("Ungroup").shortcut_text(ui.ctx().format_shortcut(&UNGROUP)),
            );
            if ungroup.clicked() {
                actions::ungroup_selection(state);
            }
            let auto_group =
                ui.add_enabled(state.selection.len() > 1, egui::Button::new("Auto-Group"));
            if auto_group.clicked() {
                actions::auto_group_selection(state);
            }
            ui.separator();
            if ui
                .add_enabled(
                    !state.selection.is_empty(),
                    egui::Button::new("Flip Horizontal"),
                )
                .clicked()
            {
                modifiers::flip_selection_horizontal(state);
            }
            if ui
                .add_enabled(
                    !state.selection.is_empty(),
                    egui::Button::new("Flip Vertical"),
                )
                .clicked()
            {
                modifiers::flip_selection_vertical(state);
            }
            if ui
                .add_enabled(
                    modifiers::can_mirror_across_line(state),
                    egui::Button::new("Mirror Across Line"),
                )
                .clicked()
            {
                modifiers::mirror_across_selected_line(state);
            }
            ui.separator();
            ui.checkbox(&mut state.group_imported_shapes, "Group imported shapes");
        });
        ui.menu_button("View", |ui| {
            if ui.button("Fit work area (F)").clicked() {
                state.needs_fit = true;
            }
            ui.checkbox(&mut state.show_frame_time, "Show frame time");
            ui.checkbox(&mut state.device.show_console, "Console");
        });
    });
    if state.close_paths_dialog_open {
        let mut open = state.close_paths_dialog_open;
        let mut tolerance = state.close_paths_tolerance_mm;
        let mut move_ends = state.close_paths_move_ends;
        let mut apply_close = false;
        let mut cancel_close = false;
        egui::Window::new("Close Selected Paths")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label("Close open paths when their endpoints are within this distance:");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut tolerance)
                            .range(0.0..=100.0)
                            .speed(0.1)
                            .suffix(" mm"),
                    );
                });
                ui.radio_value(&mut move_ends, false, "Join ends with a line");
                ui.radio_value(&mut move_ends, true, "Move ends together");
                ui.horizontal(|ui| {
                    if ui.button("Close Paths").clicked() {
                        apply_close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_close = true;
                    }
                });
            });
        state.close_paths_dialog_open = open;
        if cancel_close {
            state.close_paths_dialog_open = false;
        }
        state.close_paths_tolerance_mm = tolerance;
        state.close_paths_move_ends = move_ends;
        if apply_close {
            state.close_paths_dialog_open = false;
            actions::close_selection_paths(state, tolerance, move_ends);
        }
    }
    if state.auto_join_dialog_open {
        let mut open = state.auto_join_dialog_open;
        let mut tolerance = state.auto_join_tolerance_mm;
        let mut apply_join = false;
        let mut cancel_join = false;
        egui::Window::new("Auto-Join Selected Paths")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label("Join selected path endpoints within this distance:");
                ui.add(
                    egui::DragValue::new(&mut tolerance)
                        .range(0.0..=100.0)
                        .speed(0.01)
                        .suffix(" mm"),
                );
                ui.horizontal(|ui| {
                    if ui.button("Join Paths").clicked() {
                        apply_join = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel_join = true;
                    }
                });
            });
        state.auto_join_dialog_open = open && !cancel_join;
        state.auto_join_tolerance_mm = tolerance;
        if apply_join {
            state.auto_join_dialog_open = false;
            actions::auto_join_selection(state, tolerance);
        }
    }
    if state.optimize_shapes_dialog_open {
        let mut open = state.optimize_shapes_dialog_open;
        let mut tolerance = state.optimize_shapes_tolerance_mm;
        let mut apply_optimization = false;
        let mut cancel_optimization = false;
        let shape_count = actions::optimize_shapes_preview(state, tolerance).0;
        egui::Window::new("Optimize Selected Shapes")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label("Simplify straight-line contours while keeping every point within the chosen tolerance.");
                ui.add(egui::Slider::new(&mut tolerance, 0.0..=5.0).step_by(0.01).text("Tolerance (mm)"));
                let (_, preview_before, preview_after) = actions::optimize_shapes_preview(state, tolerance);
                ui.label(format!("{shape_count} shape(s): {preview_before} segments → {preview_after} segments"));
                ui.small("Existing Bézier curves and arcs are preserved unchanged. Grouped shapes must be ungrouped first.");
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() { apply_optimization = true; }
                    if ui.button("Cancel").clicked() { cancel_optimization = true; }
                });
            });
        state.optimize_shapes_dialog_open = open && !cancel_optimization;
        state.optimize_shapes_tolerance_mm = tolerance;
        if apply_optimization {
            state.optimize_shapes_dialog_open = false;
            actions::optimize_selected_shapes(state, tolerance);
        }
    }
    if state.rubber_band_dialog_open {
        let mut open = state.rubber_band_dialog_open;
        let mut margin = state.rubber_band_margin_mm;
        let mut create_outline = false;
        let mut cancel_outline = false;
        let preview = actions::rubber_band_outline_preview(state, margin);
        egui::Window::new("Create Rubber-Band Outline")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label("Create a closed path around the selected objects.");
                ui.add(egui::Slider::new(&mut margin, 0.0..=25.0).step_by(0.25).text("Approx. margin (mm)"));
                ui.small("The outline follows concave edges where possible. If a safe concave contour cannot enclose everything, it falls back to a convex outline.");
                ui.small("Margin expands radially from the outline center, so clearance is approximate rather than a constant offset.");
                ui.horizontal(|ui| {
                    if ui.add_enabled(preview.is_some(), egui::Button::new("Create Outline")).clicked() { create_outline = true; }
                    if ui.button("Cancel").clicked() { cancel_outline = true; }
                });
            });
        state.rubber_band_dialog_open = open && !cancel_outline;
        state.rubber_band_margin_mm = margin;
        if create_outline {
            state.rubber_band_dialog_open = false;
            state.rubber_band_preview_path = None;
            actions::create_rubber_band_outline(state, margin);
        } else if state.rubber_band_dialog_open {
            state.rubber_band_preview_path = actions::rubber_band_outline_preview(state, margin);
        } else {
            state.rubber_band_preview_path = None;
        }
    }
}

/// "GRBL: Idle" while connected, for the status bar.
fn device_summary(snapshot: &pf_device::DeviceSnapshot) -> Option<String> {
    use pf_device::LinkState;
    match &snapshot.link {
        LinkState::Disconnected => None,
        LinkState::Opening | LinkState::Identifying => Some(String::from("GRBL: connecting…")),
        LinkState::Ready { .. } => Some(match &snapshot.status {
            Some(status) => format!("GRBL: {}", connection::state_name(status.state)),
            None => String::from("GRBL: connected"),
        }),
    }
}

fn edit_label(verb: &str, step: Option<&str>) -> String {
    match step {
        Some(step) => format!("{verb} {step}"),
        None => verb.to_owned(),
    }
}

/// How often to check on a background job while it runs.
const JOB_POLL: Duration = Duration::from_millis(50);

/// Text fields keep their own undo, so document shortcuts only fire when
/// no widget has keyboard focus.
fn handle_shortcuts(ui: &mut egui::Ui, state: &mut AppState) {
    if ui.memory(|m| m.focused().is_some()) {
        return;
    }
    // Most specific first: a plain Ctrl+Z also matches Ctrl+Shift+Z.
    let (
        draw_line,
        measure,
        trace_image,
        adjust_image,
        trim_shapes,
        auto_join,
        group,
        ungroup,
        save_project,
        open_project,
        save,
        import,
        redo_shift,
        redo,
        undo,
    ) = ui.input_mut(|i| {
        (
            i.consume_shortcut(&DRAW_LINE),
            i.consume_shortcut(&MEASURE),
            i.consume_shortcut(&TRACE_IMAGE),
            i.consume_shortcut(&ADJUST_IMAGE),
            i.consume_shortcut(&TRIM_SHAPES),
            i.consume_shortcut(&AUTO_JOIN),
            i.consume_shortcut(&GROUP),
            i.consume_shortcut(&UNGROUP),
            i.consume_shortcut(&SAVE_PROJECT),
            i.consume_shortcut(&OPEN_PROJECT),
            i.consume_shortcut(&SAVE_GCODE),
            i.consume_shortcut(&IMPORT),
            i.consume_shortcut(&REDO_SHIFT),
            i.consume_shortcut(&REDO),
            i.consume_shortcut(&UNDO),
        )
    });
    if draw_line {
        activate_canvas_tool(state, CanvasTool::Line);
    } else if measure {
        activate_canvas_tool(state, CanvasTool::Measure);
    } else if trim_shapes {
        activate_canvas_tool(state, CanvasTool::Trim);
    } else if auto_join && !state.selection.is_empty() {
        state.auto_join_dialog_open = true;
    } else if trace_image {
        actions::trace_selected_image(state);
    } else if adjust_image {
        crate::image_tools::open_adjust_image(state);
    } else if group {
        actions::group_selection(state);
    } else if ungroup {
        actions::ungroup_selection(state);
    } else if save_project {
        actions::save_project(state);
    } else if open_project {
        actions::open_project(state);
    } else if save {
        actions::save_gcode(state);
    } else if import {
        actions::import_svg(state);
    } else if redo_shift || redo {
        actions::redo(state);
    } else if undo {
        actions::undo(state);
    }
}

fn show_unsaved_project_dialog(ctx: &egui::Context, state: &mut AppState) {
    if state.pending_project_open.is_none() {
        return;
    }
    let mut save = false;
    let mut discard = false;
    let mut cancel = false;
    egui::Window::new("Unsaved project")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label("Save your changes before opening another project?");
            ui.horizontal(|ui| {
                if ui.button("Save and Open").clicked() {
                    save = true;
                }
                if ui.button("Discard and Open").clicked() {
                    discard = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if save {
        actions::save_project(state);
    } else if discard {
        actions::discard_and_open_project(state);
    } else if cancel {
        actions::cancel_open_project(state);
    }
}

/// Stop sits here too, so it is in reach from every tab while connected.
fn show_status_bar(ui: &mut egui::Ui, state: &mut AppState) {
    let area = state.profile.work_area();
    let mut stop = false;
    ui.horizontal(|ui| {
        if state.device.snapshot.is_connected()
            && ui
                .add(control::stop_button())
                .on_hover_text("Feed hold, soft reset, then laser off (M5)")
                .clicked()
        {
            stop = true;
        }
        if state.job.is_some() {
            ui.spinner();
        }
        if let Some(status) = &state.status {
            let color = match status.level {
                StatusLevel::Info => ui.visuals().text_color(),
                StatusLevel::Warning => ui.visuals().warn_fg_color,
                StatusLevel::Error => ui.visuals().error_fg_color,
            };
            ui.colored_label(color, &status.text);
            ui.separator();
        }
        ui.label(format!(
            "{} layer(s) · {} shape(s) · {} selected · work area {} × {} mm",
            state.document.layers().len(),
            state.document.shapes().len(),
            state.selection.len(),
            area.width(),
            area.height()
        ));
        ui.separator();
        show_layer_palette(ui, state);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(format!("{:.0}%", state.viewport.zoom() * 100.0));
            if let Some(device) = device_summary(&state.device.snapshot) {
                ui.separator();
                ui.label(device);
            }
            if let Some(measurement) = state.line_measurement {
                ui.monospace(format!(
                    "dX {:+.1} dY {:+.1} L {:.1} mm ∠{:.1}°",
                    measurement.dx,
                    measurement.dy,
                    measurement.length,
                    measurement.angle_degrees
                ))
                .on_hover_text("Live segment measurements from the previous vertex. The angle is measured from +X.");
            } else if let Some(p) = state.cursor_mm {
                ui.monospace(format!("X {:8.2}  Y {:8.2} mm", p.x, p.y));
            }
        });
    });
    if stop {
        actions::device_control(state, pf_device::ControlRequest::Stop);
    }
}

fn show_layer_palette(ui: &mut egui::Ui, state: &mut AppState) {
    let active = state
        .selected_layer
        .filter(|id| state.document.layer(*id).is_some())
        .or_else(|| state.document.layers().first().map(|layer| layer.id));
    for (index, color) in PALETTE.iter().copied().enumerate() {
        let is_selected = active
            .and_then(|id| state.document.layer(id))
            .is_some_and(|layer| layer.color == color);
        let [r, g, b] = color;
        let background = Color32::from_rgb(r, g, b);
        let luminance = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
        let foreground = if luminance < 140 {
            Color32::WHITE
        } else {
            Color32::BLACK
        };
        let button = egui::Button::new(
            egui::RichText::new(format!("{index:02}"))
                .size(10.0)
                .color(foreground),
        )
        .fill(background)
        .stroke(Stroke::new(
            if is_selected { 2.0 } else { 0.5 },
            if is_selected {
                Color32::WHITE
            } else {
                Color32::from_gray(90)
            },
        ))
        .min_size(egui::vec2(24.0, 22.0));
        if ui
            .add(button)
            .on_hover_text(format!(
                "Layer {index:02} · #{r:02X}{g:02X}{b:02X}. Vector shapes of this color share one layer; raster images use a separate Image layer. Line and Fill are settings on the vector layer."
            ))
            .clicked()
        {
            actions::select_or_add_palette_layer(state, index, color);
        }
    }
}

fn show_side_panel(ui: &mut egui::Ui, state: &mut AppState) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut state.side_tab, SideTab::Layers, "Layers");
        ui.selectable_value(&mut state.side_tab, SideTab::Pages, "Pages");
        ui.selectable_value(&mut state.side_tab, SideTab::Machine, "Machine");
        ui.selectable_value(&mut state.side_tab, SideTab::Preview, "Preview");
        ui.selectable_value(&mut state.side_tab, SideTab::Device, "Device");
    });
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt("right_sidebar_content")
        .auto_shrink([false, false])
        .show(ui, |ui| match state.side_tab {
            SideTab::Layers => layers::show_layers(ui, state),
            SideTab::Pages => show_pages_panel(ui, state),
            SideTab::Machine => machine::show_machine(ui, state),
            SideTab::Preview => preview::show_preview(ui, state),
            SideTab::Device => connection::show_connection(ui, state),
        });
    sync_page_layer_settings(state);
}

fn sync_page_layer_settings(state: &mut AppState) {
    let active = state.document.layers().to_vec();
    if active == state.last_shared_layer_settings {
        return;
    }
    state.last_shared_layer_settings.clone_from(&active);
    let active_index = state.active_page;
    for (page_index, page) in state.pages.iter_mut().enumerate() {
        if page_index == active_index {
            continue;
        }
        for (index, source) in active.iter().enumerate() {
            if let Some(target) = page.document.layers().get(index).cloned() {
                let _ = page.document.update_layer(target.id, |layer| {
                    let id = layer.id;
                    *layer = source.clone();
                    layer.id = id;
                });
            } else if let Ok(id) = page.document.add_layer(source.name.clone(), source.color) {
                let _ = page.document.update_layer(id, |layer| {
                    layer.mode = source.mode;
                    layer.power_mode = source.power_mode;
                    layer.speed_mm_min = source.speed_mm_min;
                    layer.power_percent = source.power_percent;
                    layer.passes = source.passes;
                    layer.output_enabled = source.output_enabled;
                });
            }
        }
    }
    if let Some(page) = state.pages.get_mut(active_index) {
        page.document = state.document.clone();
        page.text_objects = state.text_objects.clone();
        page.primary_shapes = state.primary_shapes.clone();
    }
}

fn show_pages_panel(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("Pages");
    ui.label("Each page stores its own artwork.");
    ui.horizontal(|ui| {
        if ui.button("＋ Add").clicked() {
            store_active_page(state);
            let index = state.pages.len() + 1;
            state.pages.push(crate::state::DocumentPage {
                name: format!("Page {index}"),
                document: pf_core::Document::new(),
                text_objects: Default::default(),
                primary_shapes: Default::default(),
            });
            state.last_shared_layer_settings.clear();
            activate_page(state, state.pages.len() - 1);
        }
        if ui.button("Duplicate").clicked() {
            store_active_page(state);
            if let Some(mut page) = state.pages.get(state.active_page).cloned() {
                page.name.push_str(" Copy");
                state.pages.push(page);
                activate_page(state, state.pages.len() - 1);
            }
        }
        if ui.button("Delete").clicked() && state.pages.len() > 1 {
            store_active_page(state);
            state.pages.remove(state.active_page);
            let next = state.active_page.min(state.pages.len() - 1);
            state.active_page = next;
            let page = state.pages[next].clone();
            state.document = page.document;
            state.text_objects = page.text_objects;
            state.primary_shapes = page.primary_shapes;
            state.history = pf_core::History::new();
            state.saved_history_revision = 0;
            state.selection.clear();
            state.text_editor = None;
            state.interaction = crate::state::Interaction::Idle;
            state.selected_layer = state.document.layers().first().map(|layer| layer.id);
            state.display = crate::display::DisplayCache::default();
            state.preview = crate::display::PreviewCache::default();
            state.raster_textures.clear();
            state.raster_texture_keys.clear();
            state.needs_fit = true;
            state.page_revision += 1;
        }
    });
    ui.separator();
    for index in 0..state.pages.len() {
        ui.horizontal(|ui| {
            let selected = index == state.active_page;
            if ui
                .selectable_label(
                    selected,
                    format!(
                        "{}  ·  {} shapes",
                        state.pages[index].name,
                        if selected {
                            state.document.shapes().len()
                        } else {
                            state.pages[index].document.shapes().len()
                        }
                    ),
                )
                .clicked()
                && !selected
            {
                store_active_page(state);
                activate_page(state, index);
            }
            if selected {
                let mut name = state.pages[index].name.clone();
                if ui.text_edit_singleline(&mut name).changed() {
                    state.pages[index].name = name;
                    state.page_revision += 1;
                }
            }
        });
    }
}

fn store_active_page(state: &mut AppState) {
    if let Some(page) = state.pages.get_mut(state.active_page) {
        page.document = state.document.clone();
        page.text_objects = state.text_objects.clone();
        page.primary_shapes = state.primary_shapes.clone();
    }
}

fn activate_page(state: &mut AppState, index: usize) {
    store_active_page(state);
    let Some(page) = state.pages.get(index).cloned() else {
        return;
    };
    state.active_page = index;
    state.page_revision += 1;
    state.document = page.document;
    state.text_objects = page.text_objects;
    state.primary_shapes = page.primary_shapes;
    state.history = pf_core::History::new();
    state.saved_history_revision = 0;
    state.selection.clear();
    state.text_editor = None;
    state.interaction = crate::state::Interaction::Idle;
    state.selected_layer = state.document.layers().first().map(|layer| layer.id);
    state.display = crate::display::DisplayCache::default();
    state.preview = crate::display::PreviewCache::default();
    state.raster_textures.clear();
    state.raster_texture_keys.clear();
    state.needs_fit = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_constructs_with_default_state() {
        let _app = LaserCraftApp::default();
    }

    #[test]
    fn device_summary_names_the_state() {
        use pf_device::{ConnectionState, DeviceEvent, DeviceSnapshot, parse_status};
        let mut snapshot = DeviceSnapshot::default();
        assert_eq!(device_summary(&snapshot), None);
        snapshot.apply(&DeviceEvent::ConnectionChanged(ConnectionState::Opening));
        assert_eq!(
            device_summary(&snapshot).as_deref(),
            Some("GRBL: connecting…")
        );
        let report = parse_status("<Hold:1|MPos:0.000,0.000,0.000|FS:0,0>").unwrap();
        let positions = report.positions(None);
        snapshot.apply(&DeviceEvent::ConnectionChanged(ConnectionState::Ready {
            version: "1.1h".into(),
        }));
        snapshot.apply(&DeviceEvent::Status { report, positions });
        assert_eq!(device_summary(&snapshot).as_deref(), Some("GRBL: Hold:1"));
    }

    #[test]
    fn edit_labels_name_the_step() {
        assert_eq!(
            edit_label("Undo", Some("Change speed")),
            "Undo Change speed"
        );
        assert_eq!(edit_label("Redo", None), "Redo");
    }
}
