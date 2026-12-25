//! Selection transforms in the top editing toolbar.

use egui::{DragValue, Ui};
use pf_core::{EllipseShape, Path, Point, Rect, RectShape, ShapeId, ShapeKind, Transform};
use pf_io::{SvgImportOptions, import_svg_with_text};

use crate::actions;
use crate::modifiers;
use crate::state::{
    AppState, CanvasTool, PrimaryShapeParams, StatusLevel, TextAlign, TextAlignY, TextEditor,
    TextObject,
};

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let text_id = selected_text_id(state);
    if state.toolbar_text_selection_id != text_id {
        state.toolbar_text_selection_id = text_id;
        if let Some(style) = text_id.and_then(|id| state.text_objects.get(&id).cloned()) {
            load_text_controls(state, &style);
        }
    }
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(bounds) = selection_bounds(state) {
                    transform_controls(ui, state, bounds);
                } else {
                    ui.add_enabled_ui(false, |ui| {
                        transform_controls(
                            ui,
                            state,
                            Rect::new(Point::ORIGIN, Point::new(1.0, 1.0)),
                        );
                    });
                }
                ui.separator();
                primary_shape_controls(ui, state);
                ui.separator();
                let text_enabled = state.text_editor.is_some()
                    || text_id.is_some()
                    || (state.selection.is_empty() && state.canvas_tool == CanvasTool::Text);
                let before = toolbar_text_style(state, String::new());
                ui.add_enabled_ui(text_enabled, |ui| text_controls(ui, state));
                let after = toolbar_text_style(state, String::new());
                if before != after
                    && state.text_editor.is_none()
                    && let Some(id) = text_id
                {
                    apply_text_style_to_shape(state, id, after);
                }
                if let Some((text_id, path_id)) = selected_text_and_path(state)
                    && ui.button("Apply Path to Text").clicked()
                {
                    apply_path_to_text(state, text_id, path_id);
                }
            });
        });
}

fn primary_shape_controls(ui: &mut Ui, state: &mut AppState) {
    let [id] = state.selection.as_slice() else {
        return;
    };
    let id = *id;
    let Some(mut params) = state.primary_shapes.get(&id).copied() else {
        return;
    };
    let before = params;
    ui.menu_button("Shape ▾", |ui| match params.tool {
        CanvasTool::Rectangle => {
            ui.label("Rectangle");
            ui.add(
                DragValue::new(&mut params.corner_radius_mm)
                    .speed(0.1)
                    .range(0.0..=100_000.0)
                    .suffix(" mm radius"),
            );
        }
        CanvasTool::Triangle | CanvasTool::Pentagon | CanvasTool::Octagon | CanvasTool::Polygon => {
            ui.label("Polygon");
            ui.add(
                DragValue::new(&mut params.sides)
                    .range(3..=128)
                    .suffix(" sides"),
            );
        }
        CanvasTool::Star | CanvasTool::DualStar => {
            ui.label(if params.tool == CanvasTool::DualStar {
                "Dual Star"
            } else {
                "Star"
            });
            ui.add(
                DragValue::new(&mut params.points)
                    .range(3..=64)
                    .suffix(" points"),
            );
            ui.add(
                DragValue::new(&mut params.ratio)
                    .speed(0.01)
                    .range(0.05..=0.95)
                    .suffix(" inner ratio"),
            );
            if params.tool == CanvasTool::DualStar {
                ui.add(
                    DragValue::new(&mut params.ratio2)
                        .speed(0.01)
                        .range(0.05..=0.95)
                        .suffix(" second ratio"),
                );
            }
            ui.add(
                DragValue::new(&mut params.bulge)
                    .speed(0.01)
                    .range(0.0..=1.0)
                    .suffix(" bulge"),
            );
        }
        _ => {
            ui.label("This shape has no primary settings.");
        }
    });
    if params != before {
        rebuild_primary_shape(state, id, params);
    }
}

fn rebuild_primary_shape(state: &mut AppState, id: ShapeId, params: PrimaryShapeParams) {
    let Some(transform) = state.document.shape(id).map(|shape| shape.transform) else {
        return;
    };
    let bounds = params.local_bounds;
    let kind = match params.tool {
        CanvasTool::Rectangle => RectShape::new(
            bounds.width(),
            bounds.height(),
            params
                .corner_radius_mm
                .min(bounds.width().min(bounds.height()) / 2.0),
        )
        .map(ShapeKind::Rect),
        CanvasTool::Ellipse => {
            EllipseShape::new(bounds.width() / 2.0, bounds.height() / 2.0).map(ShapeKind::Ellipse)
        }
        CanvasTool::Triangle | CanvasTool::Pentagon | CanvasTool::Octagon | CanvasTool::Polygon => {
            crate::panels::canvas::regular_polygon(bounds, params.sides, false)
                .map(ShapeKind::Polygon)
        }
        CanvasTool::Star | CanvasTool::DualStar => {
            Ok(ShapeKind::Path(crate::panels::canvas::primary_star_path(
                bounds,
                params.points,
                params.ratio,
                params.ratio2,
                params.bulge,
                params.tool == CanvasTool::DualStar,
            )))
        }
        _ => return,
    };
    match kind {
        Ok(kind) => {
            actions::set_shape_geometry(state, id, kind, transform);
            state.primary_shapes.insert(id, params);
        }
        Err(error) => state.set_status(
            StatusLevel::Error,
            format!("Could not update shape: {error}"),
        ),
    }
}

fn selected_text_and_path(state: &AppState) -> Option<(ShapeId, ShapeId)> {
    let [first, second] = state.selection.as_slice() else {
        return None;
    };
    match (
        state.text_objects.contains_key(first),
        state.text_objects.contains_key(second),
    ) {
        (true, false) => Some((*first, *second)),
        (false, true) => Some((*second, *first)),
        _ => None,
    }
}

fn apply_path_to_text(state: &mut AppState, text_id: ShapeId, path_id: ShapeId) {
    let Some(text_shape) = state.document.shape(text_id) else {
        return;
    };
    let Some(path_shape) = state.document.shape(path_id) else {
        return;
    };
    let Some(style) = state.text_objects.get(&text_id).cloned() else {
        return;
    };
    let path_data = svg_path_data(
        &path_shape.world_path(),
        text_shape.transform.e,
        text_shape.transform.f,
        state.profile.work_area().height(),
    );
    if path_data.is_empty() {
        return;
    }
    let mut updated = style;
    updated.path_data = Some(path_data);
    updated.path_source = Some(path_id);
    updated.bend_degrees = 0.0;
    apply_text_style_to_shape(state, text_id, updated);
    state.selection = vec![text_id, path_id];
}

fn svg_path_data(path: &Path, offset_x: f64, offset_y: f64, page_height: f64) -> String {
    use pf_core::Segment;
    let map = |point: Point| Point::new(point.x - offset_x, page_height - (point.y - offset_y));
    let mut data = String::new();
    for subpath in path.subpaths() {
        if let Some(first) = subpath.segments().first() {
            let p = map(first.start());
            data.push_str(&format!("M {} {} ", p.x, p.y));
        }
        for segment in subpath.segments() {
            match *segment {
                Segment::Line { to, .. } => {
                    let p = map(to);
                    data.push_str(&format!("L {} {} ", p.x, p.y));
                }
                Segment::QuadBezier { ctrl, to, .. } => {
                    let c = map(ctrl);
                    let p = map(to);
                    data.push_str(&format!("Q {} {} {} {} ", c.x, c.y, p.x, p.y));
                }
                Segment::CubicBezier {
                    ctrl1, ctrl2, to, ..
                } => {
                    let c1 = map(ctrl1);
                    let c2 = map(ctrl2);
                    let p = map(to);
                    data.push_str(&format!(
                        "C {} {} {} {} {} {} ",
                        c1.x, c1.y, c2.x, c2.y, p.x, p.y
                    ));
                }
                Segment::Arc { .. } => {
                    for step in 1..=24 {
                        let p = map(segment.point_at(step as f64 / 24.0));
                        data.push_str(&format!("L {} {} ", p.x, p.y));
                    }
                }
            }
        }
        if subpath.is_closed() {
            data.push_str("Z ");
        }
    }
    data
}

fn selected_text_id(state: &AppState) -> Option<ShapeId> {
    let [id] = state.selection.as_slice() else {
        return None;
    };
    state.text_objects.contains_key(id).then_some(*id)
}

fn load_text_controls(state: &mut AppState, style: &TextObject) {
    state.text_font_family.clone_from(&style.font_family);
    state.text_size_mm = style.size_mm;
    state.text_hspace_percent = style.hspace_percent;
    state.text_vspace_percent = style.vspace_percent;
    state.text_align = style.align;
    state.text_align_y = style.align_y;
    state.text_bold = style.bold;
    state.text_italic = style.italic;
    state.text_uppercase = style.uppercase;
    state.text_right_to_left = style.right_to_left;
    state.text_auto_weld = style.auto_weld;
    state.text_variable_enabled = style.variable_enabled;
    state.text_variable_value = style.variable_value;
    state.text_bend_degrees = style.bend_degrees;
    state.text_distort = style.distort;
    state.text_path_data.clone_from(&style.path_data);
}

fn toolbar_text_style(state: &AppState, text: String) -> TextObject {
    TextObject {
        text,
        font_family: state.text_font_family.clone(),
        size_mm: state.text_size_mm,
        hspace_percent: state.text_hspace_percent,
        vspace_percent: state.text_vspace_percent,
        align: state.text_align,
        align_y: state.text_align_y,
        bold: state.text_bold,
        italic: state.text_italic,
        uppercase: state.text_uppercase,
        right_to_left: state.text_right_to_left,
        auto_weld: state.text_auto_weld,
        variable_enabled: state.text_variable_enabled,
        variable_value: state.text_variable_value,
        bend_degrees: state.text_bend_degrees,
        distort: state.text_distort,
        path_data: state.text_path_data.clone(),
        path_source: None,
        imported: false,
    }
}

pub fn apply_text_style_to_shape(state: &mut AppState, id: ShapeId, mut style: TextObject) {
    let Some(existing) = state.text_objects.get(&id).cloned() else {
        return;
    };
    style.text = existing.text;
    let mut path = match outline_text(state.profile.work_area(), &style.text, &style) {
        Ok(Some(path)) => path,
        Ok(None) => return,
        Err(error) => {
            state.set_status(
                StatusLevel::Error,
                format!("Text style could not be applied: {error}"),
            );
            return;
        }
    };
    if existing.imported
        && let (Some(old_bounds), Some(new_bounds)) = (
            state.document.shape(id).and_then(|shape| shape.bounds()),
            path.bounds(),
        )
    {
        path = path.transform(&Transform::translate(
            old_bounds.min.x - new_bounds.min.x,
            old_bounds.min.y - new_bounds.min.y,
        ));
    }
    let Some(transform) = state.document.shape(id).map(|shape| shape.transform) else {
        return;
    };
    actions::set_shape_geometry(state, id, ShapeKind::Path(path), transform);
    let auto_weld = style.auto_weld;
    state.text_objects.insert(id, style);
    if auto_weld {
        modifiers::weld_single_shape(state, id);
    }
}

/// Rebuilds text whose path link changed since the previous frame. Keeping the
/// source ID in TextObject also preserves the relationship in saved projects.
pub fn refresh_linked_path_text(state: &mut AppState) {
    let links: Vec<_> = state
        .text_objects
        .iter()
        .filter_map(|(&text_id, style)| {
            style
                .path_source
                .map(|path_id| (text_id, path_id, style.clone()))
        })
        .collect();
    for (text_id, path_id, mut style) in links {
        let Some(path_shape) = state.document.shape(path_id).cloned() else {
            continue;
        };
        let Some(text_shape) = state.document.shape(text_id).cloned() else {
            continue;
        };
        let path_data = svg_path_data(
            &path_shape.world_path(),
            text_shape.transform.e,
            text_shape.transform.f,
            state.profile.work_area().height(),
        );
        if path_data.is_empty() || style.path_data.as_deref() == Some(path_data.as_str()) {
            continue;
        }
        style.path_data = Some(path_data);
        let Ok(Some(mut outline)) = outline_text(state.profile.work_area(), &style.text, &style)
        else {
            continue;
        };
        if style.imported
            && let (Some(old_bounds), Some(new_bounds)) = (text_shape.bounds(), outline.bounds())
        {
            outline = outline.transform(&Transform::translate(
                old_bounds.min.x - new_bounds.min.x,
                old_bounds.min.y - new_bounds.min.y,
            ));
        }
        actions::set_shape_geometry(
            state,
            text_id,
            ShapeKind::Path(outline),
            text_shape.transform,
        );
        state.text_objects.insert(text_id, style);
    }
}

fn transform_controls(ui: &mut Ui, state: &mut AppState, bounds: Rect) {
    if state.toolbar_selection_ids != state.selection {
        state.toolbar_selection_ids = state.selection.clone();
        state.toolbar_base_size = Some((bounds.width().max(1e-9), bounds.height().max(1e-9)));
        state.toolbar_scale_x_percent = 100.0;
        state.toolbar_scale_y_percent = 100.0;
    }
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label("X");
            let mut x = origin_point(bounds, state.toolbar_origin).x;
            if ui.add(position_value(&mut x)).changed() {
                let anchor = origin_point(bounds, state.toolbar_origin);
                actions::transform_selection(state, Transform::translate(x - anchor.x, 0.0), false);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Y");
            let mut y = origin_point(bounds, state.toolbar_origin).y;
            if ui.add(position_value(&mut y)).changed() {
                let anchor = origin_point(bounds, state.toolbar_origin);
                actions::transform_selection(state, Transform::translate(0.0, y - anchor.y), false);
            }
        });
    });
    ui.vertical(|ui| {
        ui.add_space(2.0);
        ui.checkbox(&mut state.lock_aspect_ratio, "🔒")
            .on_hover_text("Lock width and height proportions");
    });
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label("W");
            let mut width = bounds.width();
            let changed = ui.add(size_value(&mut width)).changed();
            if changed {
                let sx = width / bounds.width().max(1e-9);
                let sy = if state.lock_aspect_ratio { sx } else { 1.0 };
                scale_selection(state, bounds, sx, sy);
                if let Some((base_width, base_height)) = state.toolbar_base_size {
                    state.toolbar_scale_x_percent = (bounds.width() * sx / base_width) * 100.0;
                    state.toolbar_scale_y_percent = (bounds.height() * sy / base_height) * 100.0;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("H");
            let mut height = bounds.height();
            let changed = ui.add(size_value(&mut height)).changed();
            if changed {
                let sy = height / bounds.height().max(1e-9);
                let sx = if state.lock_aspect_ratio { sy } else { 1.0 };
                scale_selection(state, bounds, sx, sy);
                if let Some((base_width, base_height)) = state.toolbar_base_size {
                    state.toolbar_scale_x_percent = (bounds.width() * sx / base_width) * 100.0;
                    state.toolbar_scale_y_percent = (bounds.height() * sy / base_height) * 100.0;
                }
            }
        });
    });
    ui.vertical(|ui| {
        let (base_width, base_height) = state
            .toolbar_base_size
            .unwrap_or((bounds.width(), bounds.height()));
        let mut changed_x = false;
        let mut changed_y = false;
        ui.horizontal(|ui| {
            ui.label("X");
            changed_x = ui
                .add(percent_value(&mut state.toolbar_scale_x_percent))
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Y");
            changed_y = ui
                .add(percent_value(&mut state.toolbar_scale_y_percent))
                .changed();
        });
        if changed_x || changed_y {
            if state.lock_aspect_ratio {
                let percent = if changed_x {
                    state.toolbar_scale_x_percent
                } else {
                    state.toolbar_scale_y_percent
                };
                state.toolbar_scale_x_percent = percent;
                state.toolbar_scale_y_percent = percent;
            }
            let target_w = base_width * state.toolbar_scale_x_percent / 100.0;
            let target_h = base_height * state.toolbar_scale_y_percent / 100.0;
            scale_selection(
                state,
                bounds,
                target_w / bounds.width().max(1e-9),
                target_h / bounds.height().max(1e-9),
            );
        }
    });
    ui.separator();

    ui.vertical(|ui| {
        ui.label("Origin")
            .on_hover_text("Anchor for position and rotation");
        egui::Grid::new("object_origin_grid")
            .spacing([1.0, 0.0])
            .show(ui, |ui| {
                for row in (0..3).rev() {
                    for col in 0..3 {
                        let index = row * 3 + col;
                        let button = egui::Button::new(if state.toolbar_origin == index {
                            "●"
                        } else {
                            "○"
                        })
                        .min_size(egui::vec2(16.0, 13.0));
                        if ui.add(button).on_hover_text(origin_name(index)).clicked() {
                            state.toolbar_origin = index;
                        }
                    }
                    ui.end_row();
                }
            });
    });
    ui.separator();
    ui.vertical(|ui| {
        ui.label("↻");
        let angle = state
            .selection
            .first()
            .and_then(|id| state.document.shape(*id))
            .map(|shape| shape.transform.b.atan2(shape.transform.a).to_degrees())
            .unwrap_or(0.0);
        let mut degrees = angle;
        if ui
            .add(DragValue::new(&mut degrees).speed(0.5).suffix("°"))
            .changed()
        {
            let anchor = origin_point(bounds, state.toolbar_origin);
            let prior = state
                .selection
                .first()
                .and_then(|id| state.document.shape(*id))
                .map(|shape| shape.transform.b.atan2(shape.transform.a).to_degrees())
                .unwrap_or(0.0);
            actions::transform_selection(
                state,
                Transform::rotate_about(anchor, (degrees - prior).to_radians()),
                false,
            );
        }
    });
}

fn position_value(value: &mut f64) -> DragValue<'_> {
    DragValue::new(value)
        .speed(0.1)
        .range(-100_000.0..=100_000.0)
        .suffix(" mm")
}

fn size_value(value: &mut f64) -> DragValue<'_> {
    DragValue::new(value)
        .speed(0.1)
        .range(0.01..=100_000.0)
        .suffix(" mm")
}

fn percent_value(value: &mut f64) -> DragValue<'_> {
    DragValue::new(value)
        .speed(0.5)
        .range(0.1..=10_000.0)
        .suffix("%")
}

fn scale_selection(state: &mut AppState, bounds: Rect, sx: f64, sy: f64) {
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
        return;
    }
    let anchor = origin_point(bounds, state.toolbar_origin);
    actions::transform_selection(state, Transform::scale_about(anchor, sx, sy), false);
}

fn origin_point(bounds: Rect, index: u8) -> Point {
    let x = match index % 3 {
        0 => bounds.min.x,
        1 => bounds.center().x,
        _ => bounds.max.x,
    };
    let y = match index / 3 {
        0 => bounds.min.y,
        1 => bounds.center().y,
        _ => bounds.max.y,
    };
    Point::new(x, y)
}

fn origin_name(index: u8) -> &'static str {
    [
        "Bottom left",
        "Bottom center",
        "Bottom right",
        "Middle left",
        "Center",
        "Middle right",
        "Top left",
        "Top center",
        "Top right",
    ]
    .get(index as usize)
    .copied()
    .unwrap_or("Origin")
}

fn selection_bounds(state: &AppState) -> Option<Rect> {
    state
        .selection
        .iter()
        .filter_map(|id: &ShapeId| state.document.shape(*id)?.bounds())
        .reduce(|bounds, next| bounds.union(&next))
}

fn text_controls(ui: &mut Ui, state: &mut AppState) {
    if state.text_font_families.is_empty() {
        state.text_font_families = pf_io::installed_font_families();
        if !state
            .text_font_families
            .iter()
            .any(|family| family.eq_ignore_ascii_case(&state.text_font_family))
            && let Some(family) = state.text_font_families.first()
        {
            state.text_font_family.clone_from(family);
        }
    }
    ui.vertical(|ui| {
        egui::ComboBox::from_id_salt("text_font_family")
            .width(135.0)
            .selected_text(&state.text_font_family)
            .show_ui(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.text_font_filter)
                        .hint_text("Filter fonts"),
                );
                ui.checkbox(&mut state.text_show_favorites_only, "Favorites only");
                ui.separator();
                let filter = state.text_font_filter.to_lowercase();
                let mut families: Vec<String> = state
                    .text_font_families
                    .iter()
                    .filter(|family| {
                        (!state.text_show_favorites_only
                            || state.text_font_favorites.contains(family))
                            && (filter.is_empty() || family.to_lowercase().contains(&filter))
                    })
                    .cloned()
                    .collect();
                families.sort_by_key(|family| {
                    (
                        !state.text_font_favorites.contains(family),
                        family.to_lowercase(),
                    )
                });
                for family in families {
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut state.text_font_family,
                            family.clone(),
                            family.clone(),
                        );
                        let favorite = state.text_font_favorites.contains(&family);
                        if ui
                            .small_button(if favorite { "★" } else { "☆" })
                            .on_hover_text(if favorite {
                                "Remove font from favorites"
                            } else {
                                "Add font to favorites"
                            })
                            .clicked()
                        {
                            if favorite {
                                state.text_font_favorites.retain(|name| name != &family);
                            } else {
                                state.text_font_favorites.push(family);
                            }
                        }
                    });
                }
            });
        ui.horizontal(|ui| {
            ui.toggle_value(&mut state.text_bold, "B")
                .on_hover_text("Bold");
            ui.toggle_value(&mut state.text_italic, "I")
                .on_hover_text("Italic");
            ui.toggle_value(&mut state.text_uppercase, "AA")
                .on_hover_text("Convert text to uppercase");
        });
        ui.horizontal(|ui| {
            ui.toggle_value(&mut state.text_right_to_left, "RTL")
                .on_hover_text("Force right-to-left text direction");
            ui.toggle_value(&mut state.text_auto_weld, "Weld")
                .on_hover_text("Union overlapping glyph outlines");
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut state.text_variable_enabled, "Variable")
                .on_hover_text("Replace {SERIAL} with the selected serial number");
            ui.add_enabled(
                state.text_variable_enabled,
                DragValue::new(&mut state.text_variable_value)
                    .prefix("Serial ")
                    .range(0..=i64::MAX),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Bend");
            ui.add(
                DragValue::new(&mut state.text_bend_degrees)
                    .range(-170.0..=170.0)
                    .suffix("°"),
            );
            ui.checkbox(&mut state.text_distort, "Distort");
            if ui.small_button("Reset").clicked() {
                state.text_bend_degrees = 0.0;
            }
        });
    });
    ui.separator();
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label("Height");
            ui.add(
                DragValue::new(&mut state.text_size_mm)
                    .speed(0.25)
                    .range(0.1..=5000.0)
                    .suffix(" mm"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("H space");
            ui.add(
                DragValue::new(&mut state.text_hspace_percent)
                    .speed(0.5)
                    .range(-90.0..=500.0)
                    .suffix("%"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("V space");
            ui.add(
                DragValue::new(&mut state.text_vspace_percent)
                    .speed(0.5)
                    .range(-90.0..=500.0)
                    .suffix("%"),
            );
        });
    });
    ui.separator();
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label("Align X");
            egui::ComboBox::from_id_salt("text_align")
                .selected_text(match state.text_align {
                    TextAlign::Left => "Left",
                    TextAlign::Center => "Middle",
                    TextAlign::Right => "Right",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut state.text_align, TextAlign::Left, "Left");
                    ui.selectable_value(&mut state.text_align, TextAlign::Center, "Middle");
                    ui.selectable_value(&mut state.text_align, TextAlign::Right, "Right");
                });
        });
        ui.horizontal(|ui| {
            ui.label("Align Y");
            egui::ComboBox::from_id_salt("text_align_y")
                .selected_text(match state.text_align_y {
                    TextAlignY::Bottom => "Bottom",
                    TextAlignY::Middle => "Middle",
                    TextAlignY::Top => "Top",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut state.text_align_y, TextAlignY::Bottom, "Bottom");
                    ui.selectable_value(&mut state.text_align_y, TextAlignY::Middle, "Middle");
                    ui.selectable_value(&mut state.text_align_y, TextAlignY::Top, "Top");
                });
        });
    });
    if let Some(editor) = state.text_editor.as_mut() {
        editor.style.font_family.clone_from(&state.text_font_family);
        editor.style.size_mm = state.text_size_mm;
        editor.style.hspace_percent = state.text_hspace_percent;
        editor.style.vspace_percent = state.text_vspace_percent;
        editor.style.align = state.text_align;
        editor.style.align_y = state.text_align_y;
        editor.style.bold = state.text_bold;
        editor.style.italic = state.text_italic;
        editor.style.uppercase = state.text_uppercase;
        editor.style.right_to_left = state.text_right_to_left;
        editor.style.auto_weld = state.text_auto_weld;
        editor.style.variable_enabled = state.text_variable_enabled;
        editor.style.variable_value = state.text_variable_value;
        editor.style.bend_degrees = state.text_bend_degrees;
        editor.style.distort = state.text_distort;
        editor.style.path_data.clone_from(&state.text_path_data);
    }
}

pub fn refresh_text_preview(state: &mut AppState) {
    let Some(editor) = state.text_editor.as_ref() else {
        return;
    };
    let key = (editor.text.clone(), editor.style.clone());
    if editor.preview_key.as_ref() == Some(&key) {
        return;
    }
    let result = outline_text(state.profile.work_area(), &key.0, &key.1);
    if let Some(editor) = state.text_editor.as_mut() {
        editor.preview_key = Some(key);
        match result {
            Ok(path) => editor.preview_path = path,
            Err(error) => {
                editor.preview_path = None;
                state.set_status(StatusLevel::Error, format!("Text preview failed: {error}"));
            }
        }
    }
}

pub fn finish_text_edit(state: &mut AppState) {
    refresh_text_preview(state);
    if let Some(editor) = state.text_editor.take() {
        create_or_update_text(state, editor);
    }
}

pub fn cancel_text_edit(state: &mut AppState) {
    state.text_editor = None;
}

pub fn open_text_editor(state: &mut AppState, position: Point, shape_id: Option<ShapeId>) {
    let existing = shape_id.and_then(|id| state.text_objects.get(&id).cloned());
    if let Some(object) = &existing {
        state.text_font_family.clone_from(&object.font_family);
        state.text_size_mm = object.size_mm;
        state.text_hspace_percent = object.hspace_percent;
        state.text_vspace_percent = object.vspace_percent;
        state.text_align = object.align;
        state.text_align_y = object.align_y;
        state.text_bold = object.bold;
        state.text_italic = object.italic;
        state.text_uppercase = object.uppercase;
        state.text_right_to_left = object.right_to_left;
        state.text_auto_weld = object.auto_weld;
        state.text_variable_enabled = object.variable_enabled;
        state.text_variable_value = object.variable_value;
        state.text_bend_degrees = object.bend_degrees;
        state.text_distort = object.distort;
        state.text_path_data.clone_from(&object.path_data);
    }
    let style = existing.clone().unwrap_or_else(|| TextObject {
        text: String::new(),
        font_family: state.text_font_family.clone(),
        size_mm: state.text_size_mm,
        hspace_percent: state.text_hspace_percent,
        vspace_percent: state.text_vspace_percent,
        align: state.text_align,
        align_y: state.text_align_y,
        bold: state.text_bold,
        italic: state.text_italic,
        uppercase: state.text_uppercase,
        right_to_left: state.text_right_to_left,
        auto_weld: state.text_auto_weld,
        variable_enabled: state.text_variable_enabled,
        variable_value: state.text_variable_value,
        bend_degrees: state.text_bend_degrees,
        distort: state.text_distort,
        path_data: state.text_path_data.clone(),
        path_source: None,
        imported: false,
    });
    let text = existing.map_or(String::new(), |object| object.text);
    state.text_editor = Some(TextEditor {
        position,
        shape_id,
        text,
        style,
        autofocus: true,
        preview_path: None,
        preview_key: None,
    });
}

fn create_or_update_text(state: &mut AppState, editor: TextEditor) {
    if normalized_text(&editor.text, &editor.style)
        .trim()
        .is_empty()
    {
        return;
    }
    let mut path = match editor.preview_path {
        Some(path) => path,
        None => match outline_text(state.profile.work_area(), &editor.text, &editor.style) {
            Ok(Some(path)) => path,
            Ok(None) => return,
            Err(error) => {
                return state.set_status(
                    StatusLevel::Error,
                    format!("Text could not be outlined: {error}"),
                );
            }
        },
    };
    let style = TextObject {
        text: editor.text,
        ..editor.style
    };
    let id = if let Some(id) = editor
        .shape_id
        .filter(|id| state.document.shape(*id).is_some())
    {
        if style.imported
            && let (Some(old_bounds), Some(new_bounds)) = (
                state.document.shape(id).and_then(|shape| shape.bounds()),
                path.bounds(),
            )
        {
            path = path.transform(&Transform::translate(
                old_bounds.min.x - new_bounds.min.x,
                old_bounds.min.y - new_bounds.min.y,
            ));
        }
        let transform = state
            .document
            .shape(id)
            .map(|shape| shape.transform)
            .unwrap_or(Transform::identity());
        actions::set_shape_geometry(state, id, ShapeKind::Path(path), transform);
        state.selection = vec![id];
        id
    } else {
        actions::create_shape(
            state,
            ShapeKind::Path(path),
            Transform::translate(editor.position.x, editor.position.y),
        );
        match state.selection.first().copied() {
            Some(id) => id,
            None => return,
        }
    };
    let auto_weld = style.auto_weld;
    state.text_objects.insert(id, style);
    if auto_weld {
        modifiers::weld_single_shape(state, id);
    }
    state.canvas_tool = CanvasTool::Select;
}

fn normalized_text(text: &str, style: &TextObject) -> String {
    let expanded = if style.variable_enabled {
        text.replace("{SERIAL}", &style.variable_value.to_string())
    } else {
        text.to_owned()
    };
    if style.uppercase {
        expanded.to_uppercase()
    } else {
        expanded
    }
}

fn outline_text(work: Rect, raw_text: &str, style: &TextObject) -> Result<Option<Path>, String> {
    let text = normalized_text(raw_text, style);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let escaped = xml_escape(&text);
    let family = xml_escape(&style.font_family);
    let anchor = match style.align {
        TextAlign::Left => "start",
        TextAlign::Center => "middle",
        TextAlign::Right => "end",
    };
    let weight = if style.bold { "bold" } else { "normal" };
    let italic = if style.italic { "italic" } else { "normal" };
    let direction = if style.right_to_left {
        " direction=\"rtl\" unicode-bidi=\"bidi-override\""
    } else {
        ""
    };
    let letter_spacing = style.size_mm * style.hspace_percent / 100.0;
    let line_height = style.size_mm * (1.0 + style.vspace_percent / 100.0);
    let estimated_width =
        (text.chars().count().max(1) as f64 * style.size_mm * 0.62).max(style.size_mm);
    let text_path = style
        .path_data
        .as_deref()
        .or_else(|| (style.bend_degrees.abs() > 0.01).then_some(""));
    let generated_curve;
    let content = if let Some(path_data) = text_path {
        let data = if path_data.is_empty() {
            let theta = style.bend_degrees.to_radians().abs().clamp(0.02, 2.96);
            let radius = estimated_width / (2.0 * (theta / 2.0).sin());
            let sweep = if style.bend_degrees > 0.0 { 0 } else { 1 };
            generated_curve = format!(
                "M 0 {} A {} {} 0 0 {} {} {}",
                work.height(),
                radius,
                radius,
                sweep,
                estimated_width,
                work.height()
            );
            generated_curve.as_str()
        } else {
            path_data
        };
        let (length_adjust, text_length) = if style.distort {
            (
                " spacingAndGlyphs",
                format!(" textLength=\"{estimated_width}\""),
            )
        } else {
            (" spacing", String::new())
        };
        let start_offset = match style.align {
            TextAlign::Left => "0%",
            TextAlign::Center => "50%",
            TextAlign::Right => "100%",
        };
        format!(
            "<defs><path id=\"pfTextPath\" d=\"{}\"/></defs><text text-anchor=\"{}\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" font-style=\"{}\" letter-spacing=\"{}\"{}{}><textPath href=\"#pfTextPath\" startOffset=\"{}\" lengthAdjust=\"{}\">{}</textPath></text>",
            xml_escape(data),
            anchor,
            family,
            style.size_mm,
            weight,
            italic,
            letter_spacing,
            direction,
            text_length,
            start_offset,
            length_adjust.trim(),
            escaped
        )
    } else {
        format!(
            "<text x=\"0\" y=\"{}\" font-family=\"{}\" font-size=\"{}\" font-weight=\"{}\" font-style=\"{}\" text-anchor=\"{}\" letter-spacing=\"{}\"{}>{}</text>",
            work.height(),
            family,
            style.size_mm,
            weight,
            italic,
            anchor,
            letter_spacing,
            direction,
            svg_lines(&escaped, line_height)
        )
    };
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}mm\" height=\"{}mm\" viewBox=\"0 0 {} {}\">{}</svg>",
        work.width(),
        work.height(),
        work.width(),
        work.height(),
        content
    );
    let imported = match import_svg_with_text(svg.as_bytes(), &SvgImportOptions::default()) {
        Ok(imported) => imported,
        Err(error) => return Err(error.to_string()),
    };
    let subpaths = imported
        .document
        .shapes()
        .iter()
        .flat_map(|shape| shape.world_path().subpaths().to_vec())
        .collect::<Vec<_>>();
    if subpaths.is_empty() {
        return Err("the selected font produced no vector outlines".to_owned());
    }
    let path = Path::new(subpaths);
    let vertical_offset = path.bounds().map_or(0.0, |bounds| match style.align_y {
        TextAlignY::Bottom => 0.0,
        TextAlignY::Middle => -bounds.center().y,
        TextAlignY::Top => -bounds.max.y,
    });
    Ok(Some(
        path.transform(&Transform::translate(0.0, vertical_offset)),
    ))
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn svg_lines(text: &str, line_height: f64) -> String {
    let mut lines = text.split('\n');
    let Some(first) = lines.next() else {
        return String::new();
    };
    let mut result = first.to_owned();
    for line in lines {
        result.push_str(&format!(
            "<tspan x=\"0\" dy=\"{line_height}\">{line}</tspan>"
        ));
    }
    result
}
