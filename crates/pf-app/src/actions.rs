//! Thin wrappers that call into the library crates and report the outcome
//! in the status bar. Panels call these instead of handling errors.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::Instant;

use pf_core::{
    Command, Document, Group, GroupId, GroupMember, LayerId, LayerMode, MachineProfile,
    Path as VectorPath, Segment, Shape, ShapeId, ShapeKind, SubPath, Transform,
    is_inside_work_area,
};
use pf_device::{
    ConnectOptions, ControlRequest, DeviceEvent, JobKind, JobRequest, ReadOnlyRequest,
    SerialSettings, StreamMode, list_ports,
};
use pf_gcode::JobOptions;
use pf_io::{IoError, SvgImport, SvgImportOptions, WriteMode};

use crate::display::GcodeTarget;
use crate::state::{
    AppState, BackgroundJob, CanvasTool, ClipboardShape, ConnectionMethod, ImportReport,
    StatusLevel,
};
use crate::top_toolbar;

/// File → Open Project: loads a native LaserCraft project and protects unsaved work.
pub fn open_project(state: &mut AppState) {
    top_toolbar::finish_text_edit(state);
    let Some(path) = rfd::FileDialog::new()
        .set_title("Open LaserCraft Project")
        .add_filter("LaserCraft project", &["lcf"])
        .pick_file()
    else {
        return;
    };
    if project_is_dirty(state) {
        state.pending_project_open = Some(path);
    } else {
        load_project(state, &path);
    }
}

pub fn save_project(state: &mut AppState) {
    if let Some(path) = state.project_path.clone() {
        save_project_to(state, path);
    } else {
        save_project_as(state);
    }
}

pub fn save_project_as(state: &mut AppState) {
    top_toolbar::finish_text_edit(state);
    let name = state
        .project_path
        .as_ref()
        .and_then(|path| path.file_name())
        .map_or_else(
            || "Untitled.lcf".into(),
            |name| name.to_string_lossy().into_owned(),
        );
    if let Some(path) = rfd::FileDialog::new()
        .set_title("Save LaserCraft Project")
        .add_filter("LaserCraft project", &["lcf"])
        .set_file_name(name)
        .save_file()
    {
        save_project_to(state, path);
    }
}

fn save_project_to(state: &mut AppState, mut path: PathBuf) {
    top_toolbar::finish_text_edit(state);
    if path.extension().is_none() {
        path.set_extension("lcf");
    }
    match crate::project::save(state, &path) {
        Ok(()) => {
            state.project_path = Some(path.clone());
            state.saved_history_revision = state.history.revision();
            state.saved_profile = state.profile.clone();
            state.saved_page_revision = state.page_revision;
            state.set_status(
                StatusLevel::Info,
                format!("Saved project {}", file_name(&path)),
            );
            if let Some(open_path) = state.pending_project_open.take() {
                load_project(state, &open_path);
            }
        }
        Err(err) => state.set_status(
            StatusLevel::Error,
            format!("Could not save project: {err:#}"),
        ),
    }
}

pub fn discard_and_open_project(state: &mut AppState) {
    if let Some(path) = state.pending_project_open.take() {
        load_project(state, &path);
    }
}

pub fn cancel_open_project(state: &mut AppState) {
    state.pending_project_open = None;
}

fn project_is_dirty(state: &AppState) -> bool {
    state.history.revision() != state.saved_history_revision
        || state.profile != state.saved_profile
        || state.page_revision != state.saved_page_revision
}

fn load_project(state: &mut AppState, path: &Path) {
    match crate::project::load(path) {
        Ok(project) => {
            state.document = project.document;
            state.pages = project.pages;
            state.active_page = project.active_page;
            state.last_shared_layer_settings.clear();
            state.guides = project.guides;
            state.page_revision = 0;
            state.saved_page_revision = 0;
            state.raster_textures.clear();
            state.raster_texture_keys.clear();
            state.trace_dialog = None;
            state.history = pf_core::History::new();
            state.profile = project.profile;
            state.profile_draft = crate::state::ProfileDraft::from_profile(&state.profile);
            state.profile_error = None;
            state.job_options = project.job_options;
            state.text_objects = project.text_objects;
            state.primary_shapes = project.primary_shapes;
            state.project_path = Some(path.to_path_buf());
            state.saved_history_revision = state.history.revision();
            state.saved_profile = state.profile.clone();
            state.saved_page_revision = state.page_revision;
            state.selection.clear();
            state.selected_layer = state.document.layers().first().map(|layer| layer.id);
            state.interaction = crate::state::Interaction::Idle;
            state.text_editor = None;
            state.line_nodes.clear();
            state.selected_node = None;
            state.selected_nodes.clear();
            state.selected_segment = None;
            state.selected_segment_point = None;
            state.display = crate::display::DisplayCache::default();
            state.preview = crate::display::PreviewCache::default();
            state.needs_fit = true;
            state.set_status(
                StatusLevel::Info,
                format!("Opened project {}", file_name(path)),
            );
        }
        Err(err) => state.set_status(
            StatusLevel::Error,
            format!("Could not open project: {err:#}"),
        ),
    }
}

/// File → Import SVG: asks for a file, then reads and parses it on a
/// background thread. The native dialog itself stays on the UI thread,
/// which some platforms require.
pub fn import_svg(state: &mut AppState) {
    if state.job.is_some() {
        return;
    }
    let picked = rfd::FileDialog::new()
        .set_title("Import SVG")
        .add_filter("SVG", &["svg"])
        .pick_file();
    if let Some(path) = picked {
        start_import(state, path);
    }
}

/// File → Import Image: places a portable raster tracing input on the canvas.
pub fn import_raster_image(state: &mut AppState) {
    if state.job.is_some() {
        return;
    }
    let Some(path) = rfd::FileDialog::new()
        .set_title("Import Raster Image")
        .add_filter(
            "Images",
            &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"],
        )
        .pick_file()
    else {
        return;
    };
    let (sender, result) = mpsc::channel();
    let worker_path = path.clone();
    let spawned = thread::Builder::new()
        .name("raster-import".into())
        .spawn(move || {
            let result = std::fs::read(&worker_path)
                .map_err(|source| IoError::Io {
                    path: worker_path.clone(),
                    source,
                })
                .and_then(pf_io::import_raster);
            let _ = sender.send(result);
        });
    match spawned {
        Ok(_) => {
            state.set_status(
                StatusLevel::Info,
                format!("Importing image {}…", file_name(&path)),
            );
            state.job = Some(BackgroundJob::RasterImport { path, result });
        }
        Err(error) => state.set_status(
            StatusLevel::Error,
            format!("Could not start image import: {error}"),
        ),
    }
}

/// Opens the trace window for the selected raster image.
pub fn trace_selected_image(state: &mut AppState) {
    let image_id = state
        .selection
        .iter()
        .rev()
        .find(|id| {
            state
                .document
                .shape(**id)
                .is_some_and(|shape| matches!(shape.kind, ShapeKind::Image(_)))
        })
        .copied();
    if let Some(id) = image_id {
        crate::image_trace::open(state, id);
    } else {
        state.set_status(StatusLevel::Warning, "Select a raster image first");
    }
}

pub fn start_import(state: &mut AppState, path: PathBuf) {
    let (sender, receiver) = mpsc::channel();
    let worker_path = path.clone();
    let spawned = thread::Builder::new()
        .name("svg-import".into())
        .spawn(move || {
            // Sending only fails once the app has closed; nobody is left to tell.
            let _ = sender.send(read_and_import(&worker_path));
        });
    match spawned {
        Ok(_) => {
            state.set_status(
                StatusLevel::Info,
                format!("Importing {}…", file_name(&path)),
            );
            state.job = Some(BackgroundJob::Import {
                path,
                result: receiver,
            });
        }
        Err(err) => state.set_status(
            StatusLevel::Error,
            format!("Could not start the import: {err}"),
        ),
    }
}

fn read_and_import(path: &Path) -> Result<SvgImport, IoError> {
    let bytes = std::fs::read(path).map_err(|source| IoError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    pf_io::import_svg_with_text(&bytes, &SvgImportOptions::default())
}

/// File → Save G-code: asks where to save, then generates and writes the
/// file on a background thread.
pub fn save_gcode(state: &mut AppState) {
    if state.job.is_some() {
        return;
    }
    let stem = state.last_import_stem.as_deref().unwrap_or("job");
    let picked = rfd::FileDialog::new()
        .set_title("Save G-code")
        .add_filter("G-code", &["gcode", "nc"])
        .set_file_name(format!("{stem}.gcode"))
        .save_file();
    if let Some(path) = picked {
        start_export(state, path);
    }
}

/// Overwrites `path`: the save dialog has already confirmed replacing it,
/// and the write is atomic.
pub fn start_export(state: &mut AppState, path: PathBuf) {
    let (sender, receiver) = mpsc::channel();
    let doc = state.document.clone();
    let profile = state.profile.clone();
    let options = state.job_options.clone();
    let worker_path = path.clone();
    let spawned = thread::Builder::new()
        .name("gcode-export".into())
        .spawn(move || {
            // Sending only fails once the app has closed; nobody is left to tell.
            let _ = sender.send(write_gcode(&doc, &profile, &options, &worker_path));
        });
    match spawned {
        Ok(_) => {
            state.set_status(StatusLevel::Info, format!("Saving {}…", file_name(&path)));
            state.job = Some(BackgroundJob::Export {
                path,
                result: receiver,
            });
        }
        Err(err) => state.set_status(StatusLevel::Error, format!("Could not start saving: {err}")),
    }
}

/// Returns the number of lines written.
fn write_gcode(
    doc: &Document,
    profile: &MachineProfile,
    options: &JobOptions,
    path: &Path,
) -> anyhow::Result<usize> {
    let gcode = crate::display::generate_document_gcode(doc, profile, options)
        .map_err(anyhow::Error::msg)?;
    pf_io::export_gcode(path, &gcode, WriteMode::Overwrite)?;
    Ok(gcode.lines().count())
}

/// Plans the job preview if the document, profile or options changed.
pub fn refresh_preview(state: &mut AppState) {
    state.preview.sync(
        &state.document,
        state.history.revision(),
        &state.profile,
        &state.job_options,
    );
}

/// Picks up the result of a finished background job. Call once per frame.
pub fn poll_jobs(state: &mut AppState) {
    let Some(job) = state.job.take() else {
        return;
    };
    match job {
        BackgroundJob::Import { path, result } => match result.try_recv() {
            Ok(Ok(import)) => finish_import(state, &path, import),
            Ok(Err(err)) => {
                state.set_status(StatusLevel::Error, format!("Import failed: {err}"));
            }
            Err(TryRecvError::Empty) => state.job = Some(BackgroundJob::Import { path, result }),
            Err(TryRecvError::Disconnected) => state.set_status(
                StatusLevel::Error,
                format!("Import of {} stopped unexpectedly", file_name(&path)),
            ),
        },
        BackgroundJob::Export { path, result } => match result.try_recv() {
            Ok(Ok(lines)) => state.set_status(
                StatusLevel::Info,
                format!("Saved {lines} lines of G-code to {}", file_name(&path)),
            ),
            Ok(Err(err)) => state.set_status(
                StatusLevel::Error,
                format!("Could not save {}: {err:#}", file_name(&path)),
            ),
            Err(TryRecvError::Empty) => state.job = Some(BackgroundJob::Export { path, result }),
            Err(TryRecvError::Disconnected) => state.set_status(
                StatusLevel::Error,
                format!("Saving {} stopped unexpectedly", file_name(&path)),
            ),
        },
        BackgroundJob::RasterImport { path, result } => match result.try_recv() {
            Ok(Ok(import)) => finish_raster_import(state, &path, import),
            Ok(Err(error)) => {
                state.set_status(StatusLevel::Error, format!("Image import failed: {error}"))
            }
            Err(TryRecvError::Empty) => {
                state.job = Some(BackgroundJob::RasterImport { path, result })
            }
            Err(TryRecvError::Disconnected) => {
                state.set_status(StatusLevel::Error, "Image import stopped unexpectedly")
            }
        },
    }
}

fn finish_raster_import(state: &mut AppState, path: &Path, import: pf_io::RasterImport) {
    let width_mm = f64::from(import.width_px) / 96.0 * 25.4;
    let height_mm = f64::from(import.height_px) / 96.0 * 25.4;
    let image = pf_core::ImageShape::new(
        import.encoded,
        import.width_px,
        import.height_px,
        width_mm,
        height_mm,
    )
    .map(|mut image| {
        image.set_source_path(Some(path.to_string_lossy().into_owned()));
        image
    });
    match image {
        Ok(image) => {
            create_shape(state, ShapeKind::Image(image), Transform::identity());
            state.raster_texture_keys.clear();
            state.needs_fit = false;
            if let Some(stem) = path.file_stem() {
                state.last_import_stem = Some(stem.to_string_lossy().into_owned());
            }
        }
        Err(error) => state.set_status(StatusLevel::Error, format!("Image import failed: {error}")),
    }
}

fn finish_import(state: &mut AppState, path: &Path, import: SvgImport) {
    let SvgImport {
        document,
        warnings,
        editable_text,
    } = import;
    let file = file_name(path);
    if !warnings.is_empty() {
        state.import_report = Some(ImportReport {
            file: file.clone(),
            warnings,
        });
    }
    if document.shapes().is_empty() {
        state.set_status(
            StatusLevel::Warning,
            format!("{file} contains no shapes that can be imported"),
        );
        return;
    }

    let first_new = state.document.shapes().len();
    let command = Command::ImportDocument(document);
    if let Err(err) = state.history.apply(&mut state.document, command) {
        state.set_status(StatusLevel::Error, format!("Import failed: {err}"));
        return;
    }
    if let Some(stem) = path.file_stem() {
        state.last_import_stem = Some(stem.to_string_lossy().into_owned());
    }
    let added = &state.document.shapes()[first_new..];
    let count = added.len();
    let added_ids = added.iter().map(|s| s.id).collect();
    for text in editable_text {
        if let Some(shape) = added.get(text.shape_index) {
            state.text_objects.insert(
                shape.id,
                crate::state::TextObject {
                    text: text.text,
                    font_family: text.font_family,
                    size_mm: text.size_mm.max(0.1),
                    hspace_percent: 0.0,
                    vspace_percent: 0.0,
                    align: crate::state::TextAlign::Left,
                    align_y: crate::state::TextAlignY::Middle,
                    bold: text.bold,
                    italic: text.italic,
                    uppercase: false,
                    right_to_left: false,
                    auto_weld: false,
                    variable_enabled: false,
                    variable_value: 1,
                    bend_degrees: 0.0,
                    distort: false,
                    path_data: None,
                    path_source: None,
                    imported: true,
                },
            );
        }
    }
    let bounds = added
        .iter()
        .filter_map(Shape::bounds)
        .reduce(|a, b| a.union(&b));
    let outside = bounds.is_some_and(|b| !is_inside_work_area(&state.profile, &b));
    state.selection = added_ids;
    if state.group_imported_shapes && count > 1 {
        group_selection(state);
    }
    if outside {
        state.set_status(
            StatusLevel::Warning,
            format!("Imported {count} shape(s) from {file}; some lie outside the work area"),
        );
    } else {
        state.set_status(
            StatusLevel::Info,
            format!("Imported {count} shape(s) from {file}"),
        );
    }
}

fn file_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.display().to_string(),
    }
}

/// Applies a document edit as a new undo step, reporting failures.
pub fn apply(state: &mut AppState, command: Command) {
    record(state, command, false);
}

/// Like `apply`, but continues the previous step of the same kind until
/// `History::seal` is called.
pub fn apply_merged(state: &mut AppState, command: Command) {
    record(state, command, true);
}

/// Adds a shape to the selected layer, falling back to the first layer. If
/// the document has no layers, history creates the default cut layer too.
pub fn create_shape(state: &mut AppState, kind: ShapeKind, transform: Transform) {
    let layer = state
        .selected_layer
        .filter(|id| state.document.layer(*id).is_some())
        .or_else(|| state.document.layers().first().map(|layer| layer.id));
    let index = state.document.shapes().len();
    if let Err(err) = state.history.apply(
        &mut state.document,
        Command::CreateShape {
            kind,
            transform,
            layer,
        },
    ) {
        state.set_status(StatusLevel::Error, format!("Could not create shape: {err}"));
        return;
    }
    if let Some(shape) = state.document.shapes().get(index) {
        state.selection = vec![shape.id];
        state.selected_layer = Some(shape.layer_id);
        state.set_status(StatusLevel::Info, "Shape created");
    }
}

/// Replaces a shape's geometry as one undoable edit.
pub fn set_shape_geometry(
    state: &mut AppState,
    id: ShapeId,
    kind: ShapeKind,
    transform: Transform,
) {
    apply(
        state,
        Command::SetShapeGeometry {
            id,
            kind,
            transform,
        },
    );
}

/// Converts selected vector primitives and editable text outlines to ordinary paths.
pub fn convert_selection_to_paths(state: &mut AppState) {
    let commands: Vec<_> = state
        .selection
        .iter()
        .filter_map(|id| {
            let shape = state.document.shape(*id)?;
            if matches!(shape.kind, ShapeKind::Image(_)) {
                return None;
            }
            let kind = ShapeKind::Path(shape.kind.to_path());
            let is_text = state.text_objects.contains_key(id);
            (shape.kind != kind || is_text || state.primary_shapes.contains_key(id)).then_some(
                Command::SetShapeGeometry {
                    id: *id,
                    kind,
                    transform: shape.transform,
                },
            )
        })
        .collect();
    if commands.is_empty() {
        state.set_status(StatusLevel::Info, "Selection already consists of paths");
        return;
    }
    let changed: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            Command::SetShapeGeometry { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    let revision = state.history.revision();
    apply(
        state,
        Command::Batch {
            label: "Convert to path",
            commands,
        },
    );
    if state.history.revision() != revision {
        for id in changed {
            state.primary_shapes.remove(&id);
            state.text_objects.remove(&id);
        }
        state.set_status(StatusLevel::Info, "Selection converted to paths");
    }
}

/// Splits each selected path into individual one-segment shapes, preserving layer and transform.
pub fn break_apart_selection(state: &mut AppState) {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let originals: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id) && !matches!(shape.kind, ShapeKind::Image(_)))
        .cloned()
        .collect();
    let mut commands = Vec::new();
    for shape in &originals {
        for subpath in shape.kind.to_path().subpaths() {
            for segment in subpath.segments() {
                let Ok(open) = SubPath::new(vec![*segment], false) else {
                    continue;
                };
                commands.push(Command::CreateShape {
                    kind: ShapeKind::Path(VectorPath::new(vec![open])),
                    transform: shape.transform,
                    layer: Some(shape.layer_id),
                });
            }
        }
    }
    if commands.is_empty() {
        state.set_status(
            StatusLevel::Info,
            "No selected vector segments to break apart",
        );
        return;
    }
    commands.push(Command::DeleteShapes(
        originals.iter().map(|shape| shape.id).collect(),
    ));
    let old_ids: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    let revision = state.history.revision();
    apply(
        state,
        Command::Batch {
            label: "Break apart",
            commands,
        },
    );
    if state.history.revision() == revision {
        return;
    }
    let added: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| !old_ids.contains(&shape.id))
        .map(|shape| shape.id)
        .collect();
    if !added.is_empty() {
        for shape in &originals {
            state.primary_shapes.remove(&shape.id);
            state.text_objects.remove(&shape.id);
            state.raster_textures.remove(&shape.id);
        }
        state.selection = added;
        state.set_status(
            StatusLevel::Info,
            format!("Broke apart into {} segment(s)", state.selection.len()),
        );
    }
}

/// Closes open selected subpaths whose endpoint gap is within the given millimeter tolerance.
pub fn close_selection_paths(state: &mut AppState, tolerance_mm: f64, move_ends_together: bool) {
    let tolerance_mm = tolerance_mm.max(0.0);
    let mut commands = Vec::new();
    let mut closed_count = 0usize;
    for id in &state.selection {
        let Some(shape) = state.document.shape(*id) else {
            continue;
        };
        if matches!(shape.kind, ShapeKind::Image(_)) {
            continue;
        }
        let path = shape.kind.to_path();
        let mut changed = false;
        let subpaths: Vec<_> = path
            .subpaths()
            .iter()
            .map(|subpath| {
                if subpath.is_closed() {
                    return subpath.clone();
                }
                let start = subpath.start();
                let end = subpath.end();
                let gap = shape
                    .transform
                    .apply_point(start)
                    .distance(shape.transform.apply_point(end));
                if gap > tolerance_mm {
                    return subpath.clone();
                }
                let mut segments = subpath.segments().to_vec();
                if move_ends_together && gap > pf_core::CONTINUITY_TOL {
                    let last = segments.len() - 1;
                    segments[last] = match segments[last] {
                        Segment::Line { from, .. } => Segment::Line { from, to: start },
                        Segment::QuadBezier { from, ctrl, .. } => Segment::QuadBezier {
                            from,
                            ctrl,
                            to: start,
                        },
                        Segment::CubicBezier {
                            from, ctrl1, ctrl2, ..
                        } => Segment::CubicBezier {
                            from,
                            ctrl1,
                            ctrl2,
                            to: start,
                        },
                        arc @ Segment::Arc { .. } => {
                            // Preserve exact elliptical geometry; join arcs with a short line instead.
                            segments.push(Segment::Line {
                                from: arc.end(),
                                to: start,
                            });
                            arc
                        }
                    };
                } else if gap > pf_core::CONTINUITY_TOL {
                    segments.push(Segment::Line {
                        from: end,
                        to: start,
                    });
                }
                if let Ok(closed) = SubPath::new(segments, true) {
                    changed = true;
                    closed_count += 1;
                    closed
                } else {
                    subpath.clone()
                }
            })
            .collect();
        if changed {
            commands.push(Command::SetShapeGeometry {
                id: *id,
                kind: ShapeKind::Path(VectorPath::new(subpaths)),
                transform: shape.transform,
            });
        }
    }
    if commands.is_empty() {
        state.set_status(
            StatusLevel::Info,
            format!("No open paths found within {tolerance_mm:.2} mm tolerance"),
        );
        return;
    }
    let changed_ids: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            Command::SetShapeGeometry { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    let revision = state.history.revision();
    apply(
        state,
        Command::Batch {
            label: "Close paths",
            commands,
        },
    );
    if state.history.revision() != revision {
        for id in changed_ids {
            state.primary_shapes.remove(&id);
            state.text_objects.remove(&id);
        }
        state.set_status(StatusLevel::Info, format!("Closed {closed_count} path(s)"));
    }
}

/// Connects selected open paths when their endpoints are within tolerance.
/// Geometry is transformed to document coordinates and kept on its source layer.
pub fn auto_join_selection(state: &mut AppState, tolerance_mm: f64) {
    let tolerance_mm = if tolerance_mm.is_finite() {
        tolerance_mm.max(0.0)
    } else {
        0.05
    };
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let originals: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id) && !matches!(shape.kind, ShapeKind::Image(_)))
        .cloned()
        .collect();
    if originals.is_empty() {
        state.set_status(StatusLevel::Info, "Select vector paths to auto-join");
        return;
    }

    let mut by_layer: HashMap<LayerId, Vec<SubPath>> = HashMap::new();
    for shape in &originals {
        let layer_paths = by_layer.entry(shape.layer_id).or_default();
        layer_paths.extend(
            shape
                .kind
                .to_path()
                .transform(&shape.transform)
                .subpaths()
                .iter()
                .cloned(),
        );
    }

    let mut joined_pairs = 0usize;
    let mut output_paths: HashMap<LayerId, VectorPath> = HashMap::new();
    for (layer, mut paths) in by_layer {
        let mut index = 0;
        while index < paths.len() {
            if paths[index].is_closed() {
                index += 1;
                continue;
            }
            let mut match_pair = None;
            'find: for other in index + 1..paths.len() {
                if paths[other].is_closed() {
                    continue;
                }
                if let Some(merged) = join_open_subpaths(&paths[index], &paths[other], tolerance_mm)
                {
                    match_pair = Some((other, merged));
                    break 'find;
                }
            }
            if let Some((other, merged)) = match_pair {
                paths[index] = merged;
                paths.remove(other);
                joined_pairs += 1;
                // Recheck this chain; it may now meet another selected chain.
            } else {
                index += 1;
            }
        }
        // Auto-join also closes a chain whose two remaining endpoints are near.
        for path in &mut paths {
            if !path.is_closed() && path.start().distance(path.end()) <= tolerance_mm {
                let mut segments = path.segments().to_vec();
                if path.end().distance(path.start()) > pf_core::CONTINUITY_TOL {
                    segments.push(Segment::Line {
                        from: path.end(),
                        to: path.start(),
                    });
                }
                if let Ok(closed) = SubPath::new(segments, true) {
                    *path = closed;
                    joined_pairs += 1;
                }
            }
        }
        output_paths.insert(layer, VectorPath::new(paths));
    }

    if joined_pairs == 0 {
        state.set_status(
            StatusLevel::Info,
            format!("No path endpoints found within {tolerance_mm:.3} mm"),
        );
        return;
    }

    let mut commands: Vec<_> = output_paths
        .into_iter()
        .map(|(layer, path)| Command::CreateShape {
            kind: ShapeKind::Path(path),
            transform: Transform::identity(),
            layer: Some(layer),
        })
        .collect();
    commands.push(Command::DeleteShapes(
        originals.iter().map(|shape| shape.id).collect(),
    ));
    let retained_images: Vec<_> = state
        .selection
        .iter()
        .copied()
        .filter(|id| {
            state
                .document
                .shape(*id)
                .is_some_and(|shape| matches!(shape.kind, ShapeKind::Image(_)))
        })
        .collect();
    let old_ids: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    let revision = state.history.revision();
    apply(
        state,
        Command::Batch {
            label: "Auto-join paths",
            commands,
        },
    );
    if state.history.revision() == revision {
        return;
    }
    for shape in &originals {
        state.primary_shapes.remove(&shape.id);
        state.text_objects.remove(&shape.id);
        state.raster_textures.remove(&shape.id);
    }
    let new_ids = state
        .document
        .shapes()
        .iter()
        .filter(|shape| !old_ids.contains(&shape.id))
        .map(|shape| shape.id);
    state.selection = retained_images.into_iter().chain(new_ids).collect();
    state.set_status(
        StatusLevel::Info,
        format!("Joined {joined_pairs} endpoint pair(s)"),
    );
}

/// Remove duplicate vector outlines from the whole document. Geometry is
/// compared in world coordinates and per layer so intentionally different cut
/// assignments are retained. Group members and images are left alone.
pub fn delete_duplicate_shapes(state: &mut AppState) {
    let mut seen: Vec<(LayerId, pf_core::Rect, VectorPath)> = Vec::new();
    let mut duplicates = Vec::new();
    for shape in state.document.shapes() {
        if matches!(shape.kind, ShapeKind::Image(_)) || state.document.is_grouped_shape(shape.id) {
            continue;
        }
        let path = shape.world_path();
        let Some(bounds) = path.bounds() else {
            continue;
        };
        if seen.iter().any(|(layer, existing_bounds, existing)| {
            *layer == shape.layer_id
                && bounds_near(*existing_bounds, bounds, 0.02)
                && paths_are_duplicate(existing, &path)
        }) {
            duplicates.push(shape.id);
        } else {
            seen.push((shape.layer_id, bounds, path));
        }
    }
    if duplicates.is_empty() {
        state.set_status(StatusLevel::Info, "No duplicate vector shapes found");
        return;
    }
    apply(state, Command::DeleteShapes(duplicates.clone()));
    for id in &duplicates {
        state.primary_shapes.remove(id);
        state.text_objects.remove(id);
        state.raster_textures.remove(id);
    }
    state.selection.retain(|id| !duplicates.contains(id));
    state.set_status(
        StatusLevel::Info,
        format!("Deleted {} duplicate shape(s)", duplicates.len()),
    );
}

fn bounds_near(a: pf_core::Rect, b: pf_core::Rect, tolerance: f64) -> bool {
    a.min.distance(b.min) <= tolerance && a.max.distance(b.max) <= tolerance
}

fn paths_are_duplicate(a: &VectorPath, b: &VectorPath) -> bool {
    const FLATTEN_TOLERANCE_MM: f64 = 0.005;
    const MATCH_TOLERANCE_MM: f64 = 0.02;
    let (Ok(a), Ok(b)) = (
        pf_core::flatten_path(a, FLATTEN_TOLERANCE_MM),
        pf_core::flatten_path(b, FLATTEN_TOLERANCE_MM),
    ) else {
        return false;
    };
    if a.len() != b.len() {
        return false;
    }
    let mut matched = vec![false; b.len()];
    for first in &a {
        let Some(index) = b.iter().enumerate().position(|(index, second)| {
            !matched[index]
                && first.closed == second.closed
                && first.points.len() >= 2
                && second.points.len() >= 2
                && polylines_within_tolerance(first, second, MATCH_TOLERANCE_MM)
        }) else {
            return false;
        };
        matched[index] = true;
    }
    true
}

fn polylines_within_tolerance(
    a: &pf_core::Polyline,
    b: &pf_core::Polyline,
    tolerance: f64,
) -> bool {
    fn directed_distance(
        source: &[pf_core::Point],
        target: &pf_core::Polyline,
        tolerance: f64,
    ) -> bool {
        source.iter().all(|point| {
            target
                .points
                .windows(2)
                .map(|pair| pf_core::distance_to_segment(*point, pair[0], pair[1]))
                .chain(target.closed.then(|| {
                    pf_core::distance_to_segment(
                        *point,
                        *target.points.last().unwrap_or(&target.points[0]),
                        target.points[0],
                    )
                }))
                .fold(f64::INFINITY, f64::min)
                <= tolerance
        })
    }
    directed_distance(&a.points, b, tolerance) && directed_distance(&b.points, a, tolerance)
}

/// Return how many selected vector segments the current cleanup tolerance
/// would remove, without changing the document.
pub fn optimize_shapes_preview(state: &AppState, tolerance_mm: f64) -> (usize, usize, usize) {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let mut shapes = 0;
    let mut before = 0;
    let mut after = 0;
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id))
    {
        if state.document.is_grouped_shape(shape.id) || matches!(shape.kind, ShapeKind::Image(_)) {
            continue;
        }
        let path = shape.world_path();
        let optimized = optimize_polylines(&path, tolerance_mm);
        before += path_segment_count(&path);
        after += path_segment_count(&optimized);
        shapes += 1;
    }
    (shapes, before, after)
}

pub fn optimized_shape_path(
    state: &AppState,
    id: ShapeId,
    tolerance_mm: f64,
) -> Option<VectorPath> {
    let shape = state.document.shape(id)?;
    if state.document.is_grouped_shape(id) || matches!(shape.kind, ShapeKind::Image(_)) {
        return None;
    }
    Some(optimize_polylines(&shape.world_path(), tolerance_mm))
}

pub fn optimize_selected_shapes(state: &mut AppState, tolerance_mm: f64) {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let commands: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| {
            selected.contains(&shape.id)
                && !state.document.is_grouped_shape(shape.id)
                && !matches!(shape.kind, ShapeKind::Image(_))
        })
        .filter_map(|shape| {
            let path = optimize_polylines(&shape.world_path(), tolerance_mm);
            (path != shape.world_path()).then_some(Command::SetShapeGeometry {
                id: shape.id,
                kind: ShapeKind::Path(path),
                transform: Transform::identity(),
            })
        })
        .collect();
    if commands.is_empty() {
        state.set_status(
            StatusLevel::Info,
            "No selected geometry can be simplified at this tolerance",
        );
        return;
    }
    let changed = commands.len();
    apply(
        state,
        Command::Batch {
            label: "Optimize selected shapes",
            commands,
        },
    );
    for id in &state.selection {
        state.primary_shapes.remove(id);
        state.text_objects.remove(id);
    }
    state.set_status(
        StatusLevel::Info,
        format!("Optimized {changed} selected shape(s)"),
    );
}

fn path_segment_count(path: &VectorPath) -> usize {
    path.subpaths()
        .iter()
        .map(|subpath| subpath.segments().len())
        .sum()
}

/// Simplify line contours and fit circular arcs, bounded by a maximum radial
/// or line deviation. Existing curves and arcs are preserved exactly.
fn optimize_polylines(path: &VectorPath, tolerance_mm: f64) -> VectorPath {
    let subpaths = path
        .subpaths()
        .iter()
        .map(|subpath| {
            let segments = subpath.segments();
            if segments
                .iter()
                .any(|segment| !matches!(segment, Segment::Line { .. }))
            {
                return subpath.clone();
            }
            let mut points: Vec<_> = segments.iter().map(Segment::start).collect();
            points.push(subpath.end());
            let fitted = if subpath.is_closed() {
                fit_closed_polyline(&points, tolerance_mm)
            } else {
                fit_open_polyline(&points, tolerance_mm)
            };
            if fitted.len() < if subpath.is_closed() { 3 } else { 1 } {
                return subpath.clone();
            }
            SubPath::new(fitted, subpath.is_closed()).unwrap_or_else(|_| subpath.clone())
        })
        .collect();
    VectorPath::new(subpaths)
}

fn fit_closed_polyline(points: &[pf_core::Point], tolerance: f64) -> Vec<Segment> {
    let ring = &points[..points.len().saturating_sub(1)];
    if ring.len() < 3 {
        return points
            .windows(2)
            .map(|pair| Segment::Line {
                from: pair[0],
                to: pair[1],
            })
            .collect();
    }
    let pivot = (1..ring.len())
        .max_by(|a, b| {
            ring[0]
                .distance(ring[*a])
                .total_cmp(&ring[0].distance(ring[*b]))
        })
        .unwrap_or(1);
    let mut first = fit_open_polyline(&ring[..=pivot], tolerance);
    let mut second_input = ring[pivot..].to_vec();
    second_input.push(ring[0]);
    first.extend(fit_open_polyline(&second_input, tolerance));
    first
}

fn fit_open_polyline(points: &[pf_core::Point], tolerance: f64) -> Vec<Segment> {
    if points.len() < 2 {
        return Vec::new();
    }
    if points.len() == 2 {
        return vec![Segment::Line {
            from: points[0],
            to: points[1],
        }];
    }
    let first = points[0];
    let last = *points.last().unwrap_or(&first);
    let (split_index, line_error) = (1..points.len() - 1)
        .map(|index| (index, point_line_distance(points[index], first, last)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((1, 0.0));
    if line_error <= tolerance {
        return vec![Segment::Line {
            from: first,
            to: last,
        }];
    }
    if let Some(arc) = fit_arc(points, tolerance) {
        return vec![arc];
    }
    let mut result = fit_open_polyline(&points[..=split_index], tolerance);
    result.extend(fit_open_polyline(&points[split_index..], tolerance));
    result
}

fn fit_arc(points: &[pf_core::Point], tolerance: f64) -> Option<Segment> {
    use std::f64::consts::TAU;
    let first = *points.first()?;
    let middle = *points.get(points.len() / 2)?;
    let last = *points.last()?;
    let determinant = 2.0
        * (first.x * (middle.y - last.y)
            + middle.x * (last.y - first.y)
            + last.x * (first.y - middle.y));
    if determinant.abs() < 1e-10 {
        return None;
    }
    let first_sq = first.x * first.x + first.y * first.y;
    let middle_sq = middle.x * middle.x + middle.y * middle.y;
    let last_sq = last.x * last.x + last.y * last.y;
    let center = pf_core::Point::new(
        (first_sq * (middle.y - last.y)
            + middle_sq * (last.y - first.y)
            + last_sq * (first.y - middle.y))
            / determinant,
        (first_sq * (last.x - middle.x)
            + middle_sq * (first.x - last.x)
            + last_sq * (middle.x - first.x))
            / determinant,
    );
    let radius = center.distance(first);
    if !radius.is_finite() || radius <= 1e-8 {
        return None;
    }
    if points
        .iter()
        .any(|point| (center.distance(*point) - radius).abs() > tolerance)
    {
        return None;
    }
    let start = (first.y - center.y).atan2(first.x - center.x);
    let mid = (middle.y - center.y).atan2(middle.x - center.x);
    let end = (last.y - center.y).atan2(last.x - center.x);
    let ccw = (end - start).rem_euclid(TAU);
    let mid_ccw = (mid - start).rem_euclid(TAU);
    let (sweep, midpoint_progress) = if mid_ccw <= ccw + 1e-8 {
        (ccw, mid_ccw)
    } else {
        (ccw - TAU, mid_ccw - TAU)
    };
    if sweep.abs() < 1e-8 || sweep.abs() >= TAU - 1e-8 {
        return None;
    }
    let mut previous = 0.0;
    for point in points {
        let angle = (point.y - center.y).atan2(point.x - center.x);
        let progress = if sweep > 0.0 {
            (angle - start).rem_euclid(TAU)
        } else {
            -((start - angle).rem_euclid(TAU))
        };
        if (sweep > 0.0 && (progress + 1e-6 < previous || progress > sweep + 1e-6))
            || (sweep < 0.0 && (progress - 1e-6 > previous || progress < sweep - 1e-6))
        {
            return None;
        }
        previous = progress;
    }
    if (sweep > 0.0 && midpoint_progress < -1e-6) || (sweep < 0.0 && midpoint_progress > 1e-6) {
        return None;
    }
    Some(Segment::Arc {
        center,
        radii: pf_core::Vec2::new(radius, radius),
        x_rotation: 0.0,
        start_angle: start,
        sweep_angle: sweep,
    })
}

fn point_line_distance(point: pf_core::Point, start: pf_core::Point, end: pf_core::Point) -> f64 {
    let line = end - start;
    let length_squared = line.dot(line);
    if length_squared <= 1e-24 {
        return point.distance(start);
    }
    let offset = point - start;
    let projection = (offset.dot(line) / length_squared).clamp(0.0, 1.0);
    point.distance(start + line * projection)
}

pub fn rubber_band_outline_preview(state: &AppState, margin_mm: f64) -> Option<VectorPath> {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let mut points = Vec::new();
    for shape in state
        .document
        .shapes()
        .iter()
        .filter(|shape| selected.contains(&shape.id))
    {
        let flattened = pf_core::flatten_path(&shape.world_path(), 0.15).ok()?;
        for polyline in flattened {
            points.extend(polyline.points);
        }
    }
    if points.len() < 3 {
        return None;
    }
    let mut unique = HashSet::new();
    points.retain(|point| {
        unique.insert((
            (point.x / 0.04).round() as i64,
            (point.y / 0.04).round() as i64,
        ))
    });
    if points.len() > 1200 {
        let source = points;
        points = (0..1200)
            .map(|index| source[index * (source.len() - 1) / 1199])
            .collect();
    }
    let mut outline = convex_hull(&points);
    if outline.len() < 3 {
        return None;
    }
    // Pull hull edges inward where the sampled artwork provides a concave
    // boundary, while requiring the proposed contour to continue enclosing
    // every sampled point and remain a simple polygon.
    for _ in 0..96 {
        let mut best: Option<(usize, pf_core::Point, f64)> = None;
        for edge in 0..outline.len() {
            let a = outline[edge];
            let b = outline[(edge + 1) % outline.len()];
            let candidates = points
                .iter()
                .copied()
                .filter_map(|point| {
                    let edge_vec = b - a;
                    let length_sq = edge_vec.dot(edge_vec);
                    if length_sq <= 1e-18 {
                        return None;
                    }
                    let t = (point - a).dot(edge_vec) / length_sq;
                    if !(0.04..=0.96).contains(&t) {
                        return None;
                    }
                    let distance = pf_core::distance_to_segment(point, a, b);
                    (distance > 0.25).then_some((point, distance))
                })
                .collect::<Vec<_>>();
            let mut candidates = candidates;
            candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (candidate, distance) in candidates {
                let mut proposed = outline.clone();
                proposed.insert(edge + 1, candidate);
                if simple_polygon(&proposed)
                    && points
                        .iter()
                        .all(|point| point_in_polygon(*point, &proposed, 0.03))
                    && best
                        .as_ref()
                        .is_none_or(|(_, _, current)| distance > *current)
                {
                    best = Some((edge, candidate, distance));
                    break;
                }
            }
        }
        let Some((edge, point, _)) = best else {
            break;
        };
        outline.insert(edge + 1, point);
    }
    let margin = margin_mm.max(0.0);
    if margin > 0.0 {
        let center = pf_core::Point::new(
            outline.iter().map(|point| point.x).sum::<f64>() / outline.len() as f64,
            outline.iter().map(|point| point.y).sum::<f64>() / outline.len() as f64,
        );
        let min_radius = outline
            .iter()
            .map(|point| point.distance(center))
            .fold(f64::INFINITY, f64::min);
        if min_radius.is_finite() && min_radius > 1e-8 {
            let factor = (min_radius + margin) / min_radius;
            outline = outline
                .iter()
                .map(|point| {
                    pf_core::Point::new(
                        center.x + (point.x - center.x) * factor,
                        center.y + (point.y - center.y) * factor,
                    )
                })
                .collect();
        }
    }
    if !simple_polygon(&outline)
        || !points
            .iter()
            .all(|point| point_in_polygon(*point, &outline, 0.03))
    {
        outline = convex_hull(&points);
        if margin > 0.0 {
            let center = pf_core::Point::new(
                outline.iter().map(|point| point.x).sum::<f64>() / outline.len() as f64,
                outline.iter().map(|point| point.y).sum::<f64>() / outline.len() as f64,
            );
            let min_radius = outline
                .iter()
                .map(|point| point.distance(center))
                .fold(f64::INFINITY, f64::min);
            if min_radius > 1e-8 {
                let factor = (min_radius + margin) / min_radius;
                outline = outline
                    .iter()
                    .map(|point| {
                        pf_core::Point::new(
                            center.x + (point.x - center.x) * factor,
                            center.y + (point.y - center.y) * factor,
                        )
                    })
                    .collect();
            }
        }
    }
    if !simple_polygon(&outline) {
        return None;
    }
    let segments = (0..outline.len())
        .map(|index| Segment::Line {
            from: outline[index],
            to: outline[(index + 1) % outline.len()],
        })
        .collect();
    Some(VectorPath::new(vec![SubPath::new(segments, true).ok()?]))
}

pub fn create_rubber_band_outline(state: &mut AppState, margin_mm: f64) {
    let Some(path) = rubber_band_outline_preview(state, margin_mm) else {
        state.set_status(
            StatusLevel::Warning,
            "Select at least one object to outline",
        );
        return;
    };
    let layer = state
        .selected_layer
        .filter(|id| state.document.layer(*id).is_some())
        .or_else(|| state.document.layers().last().map(|layer| layer.id));
    let old_ids: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    apply(
        state,
        Command::CreateShape {
            kind: ShapeKind::Path(path),
            transform: Transform::identity(),
            layer,
        },
    );
    if let Some(created) = state
        .document
        .shapes()
        .iter()
        .find(|shape| !old_ids.contains(&shape.id))
    {
        state.selection = vec![created.id];
        state.selected_layer = Some(created.layer_id);
        state.set_status(
            StatusLevel::Info,
            "Rubber-band outline created on the active layer",
        );
    }
}

/// Materializes the currently supported machine cut geometry for the vector
/// shapes in the selection. Generated paths are put on a disabled line layer
/// so they cannot accidentally run a second time alongside their sources.
pub fn can_generate_path_from_cut(state: &AppState) -> bool {
    state.selection.iter().any(|id| {
        state.document.shape(*id).is_some_and(|shape| {
            !matches!(shape.kind, ShapeKind::Image(_))
                && state.document.layer(shape.layer_id).is_some_and(|layer| {
                    layer.mode == LayerMode::Line && layer.output_enabled && layer.passes > 0
                })
        })
    })
}

pub fn generate_path_from_cut(state: &mut AppState) {
    let tolerance = state.job_options.flatten_tolerance;
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let skipped = state
        .selection
        .iter()
        .filter(|id| {
            !state.document.shape(**id).is_some_and(|shape| {
                !matches!(shape.kind, ShapeKind::Image(_))
                    && state.document.layer(shape.layer_id).is_some_and(|layer| {
                        layer.mode == LayerMode::Line && layer.output_enabled && layer.passes > 0
                    })
            })
        })
        .count();
    // Run the same planner and ordering pass used by machine preview/export,
    // against a temporary document containing only the selected objects.
    let mut planning_doc = state.document.clone();
    let unselected: Vec<_> = planning_doc
        .shapes()
        .iter()
        .filter(|shape| !selected.contains(&shape.id))
        .map(|shape| shape.id)
        .collect();
    for id in unselected {
        let _ = planning_doc.remove_shape(id);
    }
    let planned = match pf_gcode::plan_toolpaths(&planning_doc, tolerance) {
        Ok(paths) => pf_gcode::order_toolpaths(paths, pf_core::Point::ORIGIN),
        Err(error) => {
            state.set_status(
                StatusLevel::Error,
                format!("Could not plan cut geometry: {error}"),
            );
            return;
        }
    };
    let paths: Vec<_> = planned
        .into_iter()
        .filter_map(|toolpath| {
            if toolpath.points.len() < 2 {
                return None;
            }
            let segments = toolpath
                .points
                .windows(2)
                .map(|pair| Segment::Line {
                    from: pair[0],
                    to: pair[1],
                })
                .collect();
            SubPath::new(segments, toolpath.closed).ok()
        })
        .collect();
    if paths.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "No selected objects have enabled Line-layer cut paths to generate",
        );
        return;
    }

    let layer = LayerId(state.document.next_layer_id());
    let old_shapes: HashSet<_> = state
        .document
        .shapes()
        .iter()
        .map(|shape| shape.id)
        .collect();
    let mut commands = vec![
        Command::AddLayerWithMode {
            name: "Generated Cut Paths".to_owned(),
            color: state.draft_layer_color,
            mode: LayerMode::Line,
        },
        Command::SetLayerOutput {
            id: layer,
            enabled: false,
        },
    ];
    commands.extend(paths.into_iter().map(|path| Command::CreateShape {
        kind: ShapeKind::Path(VectorPath::new(vec![path])),
        transform: Transform::identity(),
        layer: Some(layer),
    }));
    apply(
        state,
        Command::Batch {
            label: "Generate path from cut",
            commands,
        },
    );

    let generated: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| !old_shapes.contains(&shape.id) && shape.layer_id == layer)
        .map(|shape| shape.id)
        .collect();
    if generated.is_empty() {
        return;
    }
    state.selection = generated;
    state.selected_layer = Some(layer);
    state.set_status(
        StatusLevel::Info,
        if skipped == 0 {
            format!("Generated editable cut paths on a disabled layer ({} path(s)); review the new paths before enabling output", state.selection.len())
        } else {
            format!("Generated {} editable cut path(s); skipped {skipped} unsupported or disabled object(s). The new layer is disabled to prevent double cutting", state.selection.len())
        },
    );
}

pub fn begin_warp_deform(state: &mut AppState, mode: crate::state::WarpMode) {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    let skipped = state.document.shapes().iter().any(|shape| {
        selected.contains(&shape.id)
            && (state.document.is_grouped_shape(shape.id)
                || matches!(shape.kind, ShapeKind::Image(_)))
    });
    let supported: Vec<_> = state
        .document
        .shapes()
        .iter()
        .filter(|shape| {
            selected.contains(&shape.id)
                && !state.document.is_grouped_shape(shape.id)
                && !matches!(shape.kind, ShapeKind::Image(_))
        })
        .collect();
    if supported.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "Select an ungrouped vector object to warp or deform",
        );
        return;
    }
    let bounds = supported
        .iter()
        .filter_map(|shape| shape.bounds())
        .reduce(|left, right| left.union(&right));
    let Some(bounds) = bounds.filter(|bounds| bounds.width() > 1e-8 && bounds.height() > 1e-8)
    else {
        state.set_status(
            StatusLevel::Warning,
            "The selection is too small to warp or deform",
        );
        return;
    };
    state.warp_mode = mode;
    state.warp_bounds = Some(bounds);
    state.warp_handles = default_warp_handles(bounds, mode);
    state.warp_drag_start = None;
    state.warp_drag_original_handles.clear();
    state.canvas_tool = CanvasTool::WarpDeform;
    state.interaction = crate::state::Interaction::Idle;
    state.set_status(StatusLevel::Info, match mode {
        crate::state::WarpMode::Perspective => "Drag corners to warp; Shift moves the opposite corner symmetrically, Alt constrains axis. Enter applies; Esc cancels",
        crate::state::WarpMode::Mesh => "Drag mesh points; Shift moves the opposite point symmetrically, Alt constrains axis. Enter applies; Esc cancels",
    });
    if skipped {
        state.set_status(StatusLevel::Warning, "Raster images and grouped objects are left unchanged; supported vector objects can still be warped");
    }
}

fn default_warp_handles(
    bounds: pf_core::Rect,
    mode: crate::state::WarpMode,
) -> Vec<pf_core::Point> {
    match mode {
        crate::state::WarpMode::Perspective => vec![
            bounds.min,
            pf_core::Point::new(bounds.max.x, bounds.min.y),
            bounds.max,
            pf_core::Point::new(bounds.min.x, bounds.max.y),
        ],
        crate::state::WarpMode::Mesh => (0..4)
            .flat_map(|row| {
                (0..4).map(move |column| {
                    pf_core::Point::new(
                        bounds.min.x + bounds.width() * f64::from(column) / 3.0,
                        bounds.min.y + bounds.height() * f64::from(row) / 3.0,
                    )
                })
            })
            .collect(),
    }
}

pub fn reset_warp_deform(state: &mut AppState) {
    if let Some(bounds) = state.warp_bounds {
        state.warp_handles = default_warp_handles(bounds, state.warp_mode);
        state.warp_drag_start = None;
        state.warp_drag_original_handles.clear();
        state.interaction = crate::state::Interaction::Idle;
        state.set_status(StatusLevel::Info, "Warp / deform handles reset");
    }
}

pub fn warp_handles_valid(mode: crate::state::WarpMode, handles: &[pf_core::Point]) -> bool {
    let cross = |a: pf_core::Point, b: pf_core::Point, c: pf_core::Point| (b - a).cross(c - b);
    match mode {
        crate::state::WarpMode::Perspective if handles.len() == 4 => (0..4).all(|index| {
            cross(
                handles[index],
                handles[(index + 1) % 4],
                handles[(index + 2) % 4],
            ) > 1e-8
        }),
        crate::state::WarpMode::Mesh if handles.len() == 16 => (0..3).all(|row| {
            (0..3).all(|column| {
                let index = row * 4 + column;
                let cell = [
                    handles[index],
                    handles[index + 1],
                    handles[index + 5],
                    handles[index + 4],
                ];
                (0..4).all(|corner| {
                    cross(cell[corner], cell[(corner + 1) % 4], cell[(corner + 2) % 4]) > 1e-8
                })
            })
        }),
        _ => false,
    }
}

pub fn cancel_warp_deform(state: &mut AppState) {
    state.warp_bounds = None;
    state.warp_handles.clear();
    state.warp_drag_start = None;
    state.warp_drag_original_handles.clear();
    if state.canvas_tool == CanvasTool::WarpDeform {
        state.canvas_tool = CanvasTool::Select;
    }
    state.interaction = crate::state::Interaction::Idle;
}

pub fn warped_selection_path(state: &AppState, id: ShapeId) -> Option<VectorPath> {
    let shape = state.document.shape(id)?;
    if state.document.is_grouped_shape(id) || matches!(shape.kind, ShapeKind::Image(_)) {
        return None;
    }
    let bounds = state.warp_bounds?;
    if !warp_handles_valid(state.warp_mode, &state.warp_handles) {
        return None;
    }
    let polylines = pf_core::flatten_path(&shape.world_path(), 0.12).ok()?;
    let mut subpaths = Vec::new();
    for polyline in polylines {
        let mapped: Option<Vec<_>> = polyline
            .points
            .iter()
            .map(|point| map_warp_point(state.warp_mode, bounds, &state.warp_handles, *point))
            .collect();
        let mapped = mapped?;
        let segments = mapped
            .windows(2)
            .map(|pair| Segment::Line {
                from: pair[0],
                to: pair[1],
            })
            .collect();
        if let Ok(subpath) = SubPath::new(segments, polyline.closed) {
            subpaths.push(subpath);
        }
    }
    Some(VectorPath::new(subpaths))
}

pub fn apply_warp_deform_selection(state: &mut AppState) {
    if !warp_handles_valid(state.warp_mode, &state.warp_handles) {
        state.set_status(
            StatusLevel::Warning,
            "The warp grid is folded or self-crossing; adjust handles before applying",
        );
        return;
    }
    let commands: Vec<_> = state
        .selection
        .iter()
        .filter_map(|id| {
            let path = warped_selection_path(state, *id)?;
            Some(Command::SetShapeGeometry {
                id: *id,
                kind: ShapeKind::Path(path),
                transform: Transform::identity(),
            })
        })
        .collect();
    if commands.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "No supported vector objects were transformed",
        );
        cancel_warp_deform(state);
        return;
    }
    let ids: Vec<_> = commands
        .iter()
        .filter_map(|command| match command {
            Command::SetShapeGeometry { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    apply(
        state,
        Command::Batch {
            label: "Warp / deform selection",
            commands,
        },
    );
    for id in ids {
        state.primary_shapes.remove(&id);
        state.text_objects.remove(&id);
    }
    state.warp_bounds = None;
    state.warp_handles.clear();
    state.warp_drag_start = None;
    state.warp_drag_original_handles.clear();
    state.canvas_tool = CanvasTool::Select;
    state.interaction = crate::state::Interaction::Idle;
    state.set_status(StatusLevel::Info, "Warp / deform applied");
}

fn map_warp_point(
    mode: crate::state::WarpMode,
    bounds: pf_core::Rect,
    handles: &[pf_core::Point],
    point: pf_core::Point,
) -> Option<pf_core::Point> {
    let u = ((point.x - bounds.min.x) / bounds.width()).clamp(0.0, 1.0);
    let v = ((point.y - bounds.min.y) / bounds.height()).clamp(0.0, 1.0);
    let mapped = match mode {
        crate::state::WarpMode::Perspective => {
            if handles.len() != 4 {
                return None;
            }
            let p0 = handles[0];
            let p1 = handles[1];
            let p2 = handles[2];
            let p3 = handles[3];
            let dx1 = p1.x - p2.x;
            let dx2 = p3.x - p2.x;
            let dx3 = p0.x - p1.x + p2.x - p3.x;
            let dy1 = p1.y - p2.y;
            let dy2 = p3.y - p2.y;
            let dy3 = p0.y - p1.y + p2.y - p3.y;
            let (g, h) = if dx3.abs() + dy3.abs() <= 1e-12 {
                (0.0, 0.0)
            } else {
                let denominator = dx1 * dy2 - dx2 * dy1;
                if denominator.abs() <= 1e-12 {
                    return None;
                }
                (
                    (dx3 * dy2 - dx2 * dy3) / denominator,
                    (dx1 * dy3 - dx3 * dy1) / denominator,
                )
            };
            let denominator = 1.0 + g * u + h * v;
            if denominator.abs() <= 1e-8 {
                return None;
            }
            pf_core::Point::new(
                (p0.x + (p1.x - p0.x + g * p1.x) * u + (p3.x - p0.x + h * p3.x) * v) / denominator,
                (p0.y + (p1.y - p0.y + g * p1.y) * u + (p3.y - p0.y + h * p3.y) * v) / denominator,
            )
        }
        crate::state::WarpMode::Mesh => {
            if handles.len() != 16 {
                return None;
            }
            let grid_x = u * 3.0;
            let grid_y = v * 3.0;
            let cell_x = (grid_x.floor() as usize).min(2);
            let cell_y = (grid_y.floor() as usize).min(2);
            let local_x = (grid_x - cell_x as f64).clamp(0.0, 1.0);
            let local_y = (grid_y - cell_y as f64).clamp(0.0, 1.0);
            let p00 = handles[cell_y * 4 + cell_x];
            let p10 = handles[cell_y * 4 + cell_x + 1];
            let p01 = handles[(cell_y + 1) * 4 + cell_x];
            let p11 = handles[(cell_y + 1) * 4 + cell_x + 1];
            p00.lerp(p10, local_x).lerp(p01.lerp(p11, local_x), local_y)
        }
    };
    (mapped.x.is_finite() && mapped.y.is_finite()).then_some(mapped)
}

fn convex_hull(points: &[pf_core::Point]) -> Vec<pf_core::Point> {
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
    sorted.dedup_by(|a, b| a.distance(*b) <= 1e-8);
    if sorted.len() < 3 {
        return sorted;
    }
    let cross = |o: pf_core::Point, a: pf_core::Point, b: pf_core::Point| (a - o).cross(b - o);
    let mut lower = Vec::new();
    for point in sorted.iter().copied() {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], point) <= 0.0
        {
            lower.pop();
        }
        lower.push(point);
    }
    let mut upper = Vec::new();
    for point in sorted.iter().copied().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], point) <= 0.0
        {
            upper.pop();
        }
        upper.push(point);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn point_in_polygon(point: pf_core::Point, polygon: &[pf_core::Point], tolerance: f64) -> bool {
    let mut inside = false;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        if pf_core::distance_to_segment(point, a, b) <= tolerance {
            return true;
        }
        if (a.y > point.y) != (b.y > point.y)
            && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
        {
            inside = !inside;
        }
    }
    inside
}

fn simple_polygon(polygon: &[pf_core::Point]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    for first in 0..polygon.len() {
        let a = polygon[first];
        let b = polygon[(first + 1) % polygon.len()];
        for second in first + 1..polygon.len() {
            if second == first
                || second == (first + 1) % polygon.len()
                || (second + 1) % polygon.len() == first
            {
                continue;
            }
            let c = polygon[second];
            let d = polygon[(second + 1) % polygon.len()];
            if segments_properly_intersect(a, b, c, d) {
                return false;
            }
        }
    }
    true
}

fn segments_properly_intersect(
    a: pf_core::Point,
    b: pf_core::Point,
    c: pf_core::Point,
    d: pf_core::Point,
) -> bool {
    let ab = b - a;
    let ac = c - a;
    let ad = d - a;
    let cd = d - c;
    let ca = a - c;
    let cb = b - c;
    ab.cross(ac) * ab.cross(ad) < -1e-12 && cd.cross(ca) * cd.cross(cb) < -1e-12
}

fn join_open_subpaths(a: &SubPath, b: &SubPath, tolerance: f64) -> Option<SubPath> {
    let (mut left, mut right) = (a.segments().to_vec(), b.segments().to_vec());
    let candidates = [
        (a.end().distance(b.start()), false, false),
        (a.end().distance(b.end()), false, true),
        (a.start().distance(b.end()), true, false),
        (a.start().distance(b.start()), true, true),
    ];
    let (gap, reverse_left, reverse_right) =
        *candidates.iter().min_by(|x, y| x.0.total_cmp(&y.0))?;
    if gap > tolerance {
        return None;
    }
    if reverse_left {
        left = reverse_segments(left);
    }
    if reverse_right {
        right = reverse_segments(right);
    }
    let from = left.last()?.end();
    let to = right.first()?.start();
    if gap > pf_core::CONTINUITY_TOL {
        left.push(Segment::Line { from, to });
    }
    left.extend(right);
    SubPath::new(left, false).ok()
}

fn reverse_segments(segments: Vec<Segment>) -> Vec<Segment> {
    segments
        .into_iter()
        .rev()
        .map(|segment| match segment {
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

fn record(state: &mut AppState, command: Command, merged: bool) {
    let label = command.label();
    let result = if merged {
        state.history.apply_merged(&mut state.document, command)
    } else {
        state.history.apply(&mut state.document, command)
    };
    if let Err(err) = result {
        state.set_status(StatusLevel::Error, format!("{label} failed: {err}"));
    }
}

/// Applies `delta` on top of every selected shape's transform.
pub fn transform_selection(state: &mut AppState, delta: Transform, merged: bool) {
    if state.selection.is_empty() || delta.is_identity() {
        return;
    }
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let items = state
        .document
        .shapes()
        .iter()
        .filter(|s| selected.contains(&s.id) && !s.locked)
        .map(|s| (s.id, s.transform.then(delta)))
        .collect();
    record(state, Command::SetTransforms(items), merged);
}

pub fn delete_selection(state: &mut AppState) {
    if state.selection.is_empty() {
        return;
    }
    let ids = state
        .selection
        .iter()
        .copied()
        .filter(|id| state.document.shape(*id).is_some_and(|shape| !shape.locked))
        .collect::<Vec<_>>();
    if ids.is_empty() {
        state.set_status(StatusLevel::Warning, "The selected shapes are locked.");
        return;
    }
    state.selection.retain(|id| !ids.contains(id));
    apply(state, Command::DeleteShapes(ids));
}

pub fn set_selection_locked(state: &mut AppState, locked: bool) {
    let ids = state
        .selection
        .iter()
        .copied()
        .filter(|id| {
            state
                .document
                .shape(*id)
                .is_some_and(|shape| shape.locked != locked)
        })
        .collect::<Vec<_>>();
    if !ids.is_empty() {
        apply(state, Command::SetShapesLocked { ids, locked });
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DrawOrderMove {
    Forward,
    Backward,
    Front,
    Back,
}

pub fn move_selection_in_draw_order(state: &mut AppState, movement: DrawOrderMove) {
    let selected: HashSet<_> = state.selection.iter().copied().collect();
    if selected.is_empty() {
        return;
    }
    let mut order = state.document.draw_order().to_vec();
    if order.len() != state.document.shapes().len() {
        order = state
            .document
            .shapes()
            .iter()
            .map(|shape| shape.id)
            .collect();
    }
    match movement {
        DrawOrderMove::Forward => {
            for index in (0..order.len().saturating_sub(1)).rev() {
                if selected.contains(&order[index]) && !selected.contains(&order[index + 1]) {
                    order.swap(index, index + 1);
                }
            }
        }
        DrawOrderMove::Backward => {
            for index in 0..order.len().saturating_sub(1) {
                if selected.contains(&order[index + 1]) && !selected.contains(&order[index]) {
                    order.swap(index, index + 1);
                }
            }
        }
        DrawOrderMove::Front => {
            let (mut selected_order, mut other): (Vec<_>, Vec<_>) =
                order.into_iter().partition(|id| selected.contains(id));
            other.append(&mut selected_order);
            order = other;
        }
        DrawOrderMove::Back => {
            let (mut selected_order, mut other): (Vec<_>, Vec<_>) =
                order.into_iter().partition(|id| selected.contains(id));
            selected_order.append(&mut other);
            order = selected_order;
        }
    }
    if order != state.document.draw_order() {
        apply(state, Command::SetDrawOrder(order));
    }
}

pub fn delete_shape(state: &mut AppState, id: ShapeId) {
    if state.document.shape(id).is_none_or(|shape| shape.locked) {
        return;
    }
    apply(state, Command::DeleteShapes(vec![id]));
    state.selection.retain(|selected| *selected != id);
}

pub fn copy_selection(state: &mut AppState) {
    let items = clipboard_items_for_selection(state);
    if items.is_empty() {
        return;
    }
    state.shape_clipboard = Some(items);
    state.set_status(StatusLevel::Info, "Selection copied");
}

pub fn cut_selection(state: &mut AppState) {
    copy_selection(state);
    if state.shape_clipboard.is_some() {
        delete_selection(state);
    }
}

pub fn paste_selection(state: &mut AppState) {
    let Some(items) = state.shape_clipboard.clone() else {
        return;
    };
    insert_clipboard_shapes(state, items, "Paste");
}

pub fn duplicate_selection(state: &mut AppState) {
    let items = clipboard_items_for_selection(state);
    if !items.is_empty() {
        insert_clipboard_shapes(state, items, "Duplicate");
    }
}

fn clipboard_items_for_selection(state: &AppState) -> Vec<ClipboardShape> {
    state
        .selection
        .iter()
        .filter_map(|id| {
            let shape = state.document.shape(*id)?;
            Some(ClipboardShape {
                kind: shape.kind.clone(),
                transform: shape.transform,
                layer_id: shape.layer_id,
                text: state.text_objects.get(id).cloned(),
            })
        })
        .collect()
}

fn insert_clipboard_shapes(state: &mut AppState, items: Vec<ClipboardShape>, label: &'static str) {
    if items.is_empty() {
        return;
    }
    let first_new_index = state.document.shapes().len();
    let commands = items
        .iter()
        .map(|item| {
            let layer = state
                .document
                .layer(item.layer_id)
                .map(|layer| layer.id)
                .or_else(|| {
                    state
                        .selected_layer
                        .filter(|id| state.document.layer(*id).is_some())
                })
                .or_else(|| state.document.layers().first().map(|layer| layer.id));
            Command::CreateShape {
                kind: item.kind.clone(),
                transform: item.transform.then(Transform::translate(5.0, -5.0)),
                layer,
            }
        })
        .collect();
    apply(state, Command::Batch { label, commands });
    let new_shapes = state
        .document
        .shapes()
        .get(first_new_index..)
        .unwrap_or_default();
    if new_shapes.len() != items.len() {
        return;
    }
    let new_ids: Vec<_> = new_shapes.iter().map(|shape| shape.id).collect();
    for (item, shape) in items.into_iter().zip(new_shapes) {
        if let Some(text) = item.text {
            state.text_objects.insert(shape.id, text);
        }
    }
    state.selection.clone_from(&new_ids);
    state.selected_layer = new_shapes.last().map(|shape| shape.layer_id);
    state.selected_node = None;
    state.selected_nodes.clear();
    state.selected_segment = None;
    state.selected_segment_point = None;
    let verb = if label == "Duplicate" {
        "Duplicated"
    } else {
        "Pasted"
    };
    state.set_status(
        StatusLevel::Info,
        format!("{verb} {} object(s)", new_ids.len()),
    );
}

/// Refreshes the port list and keeps the chosen port, or picks the first.
pub fn refresh_ports(state: &mut AppState) {
    match list_ports() {
        Ok(ports) => {
            let device = &mut state.device;
            let known = ports.iter().any(|p| p.name == device.port);
            if !known && let Some(first) = ports.first() {
                device.port = first.name.clone();
            }
            device.ports = ports;
        }
        Err(err) => state.set_status(StatusLevel::Error, err.to_string()),
    }
}

/// Opens the chosen port on a background thread. Connecting only reads:
/// it never moves the machine or turns on the laser.
pub fn connect_device(state: &mut AppState) {
    let device = &mut state.device;
    if device.connection.is_some() {
        return;
    }
    let result = match device.connection_method {
        ConnectionMethod::Serial if !device.port.is_empty() => {
            let options = ConnectOptions {
                serial: SerialSettings {
                    port: device.port.clone(),
                    baud: device.baud,
                    dtr: device.dtr,
                },
                poll_hz: device.poll_hz,
            };
            let note = format!(
                "Connecting to {} at {} baud, DTR {}.",
                device.port,
                device.baud,
                if device.dtr { "on" } else { "off" }
            );
            (pf_device::connect(options), note)
        }
        ConnectionMethod::Network
            if !device.network_host.trim().is_empty() && device.network_port != 0 =>
        {
            let address = format!("{}:{}", device.network_host.trim(), device.network_port);
            (
                pf_device::connect_tcp(
                    pf_device::TcpSettings::new(device.network_host.trim(), device.network_port),
                    device.poll_hz,
                ),
                format!("Connecting to GRBL over TCP at {address}."),
            )
        }
        _ => return,
    };
    match result.0 {
        Ok(connection) => {
            device.connection = Some(connection);
            device.console.note(result.1);
        }
        Err(err) => state.set_status(StatusLevel::Error, err.to_string()),
    }
}

pub fn disconnect_device(state: &mut AppState) {
    // Dropping the connection stops its thread, which closes the port.
    if state.device.connection.take().is_some() {
        handle_device_events(
            state,
            vec![DeviceEvent::Disconnected {
                reason: String::from("Disconnected by the user."),
            }],
        );
    }
}

pub fn device_request(state: &mut AppState, request: ReadOnlyRequest) {
    if let Some(connection) = &state.device.connection {
        connection.request(request);
    }
}

/// Hands a control request to the connection. Refusals come back as
/// events; without a connection nothing happens.
pub fn device_control(state: &mut AppState, control: ControlRequest) {
    if let Some(connection) = &state.device.connection {
        connection.control(control);
    }
}

/// Laser power for framing: the profile's frame power when the user asked
/// for the laser on, else 0 (laser off).
pub fn frame_power(state: &AppState) -> f64 {
    if state.device.frame_laser {
        state.profile.frame_power_percent()
    } else {
        0.0
    }
}

pub fn refresh_frame(state: &mut AppState) {
    let power_percent = frame_power(state);
    state.device.frame_gcode.sync(
        &state.document,
        state.history.revision(),
        &state.profile,
        &state.job_options,
        GcodeTarget::Frame { power_percent },
    );
}

pub fn refresh_job(state: &mut AppState) {
    state.device.job_gcode.sync(
        &state.document,
        state.history.revision(),
        &state.profile,
        &state.job_options,
        GcodeTarget::Job,
    );
}

/// The frame's lines if it may start now, or every reason it may not. The
/// connection checks again before sending anything.
pub fn frame_plan(state: &AppState) -> Result<Vec<String>, Vec<String>> {
    plan(state.device.frame_gcode.result(), JobKind::Frame, state)
}

/// Like `frame_plan`, for the job itself.
pub fn job_plan(state: &AppState) -> Result<Vec<String>, Vec<String>> {
    plan(state.device.job_gcode.result(), JobKind::Job, state)
}

fn plan(
    gcode: Option<&Result<Vec<String>, String>>,
    kind: JobKind,
    state: &AppState,
) -> Result<Vec<String>, Vec<String>> {
    let lines = match gcode {
        None => return Err(vec![String::from("the G-code is not prepared yet")]),
        Some(Err(reason)) => return Err(vec![reason.clone()]),
        Some(Ok(lines)) => lines.clone(),
    };
    if state.device.snapshot.job.is_active() {
        return Err(vec![String::from("a job is running")]);
    }
    let summary = pf_device::scan_job(&lines).map_err(|err| vec![err.to_string()])?;
    pf_device::preflight(&state.device.snapshot, &summary, kind, &state.profile)
        .map_err(|errors| errors.iter().map(ToString::to_string).collect::<Vec<_>>())?;
    Ok(lines)
}

pub fn start_frame(state: &mut AppState) {
    refresh_frame(state);
    let planned = frame_plan(state);
    start(state, JobKind::Frame, planned);
}

/// Starts the job. The GUI asks for confirmation before calling this.
pub fn start_job(state: &mut AppState) {
    refresh_job(state);
    let planned = job_plan(state);
    start(state, JobKind::Job, planned);
}

fn start(state: &mut AppState, kind: JobKind, planned: Result<Vec<String>, Vec<String>>) {
    match planned {
        Ok(lines) => {
            let job = JobRequest {
                kind,
                lines,
                profile: state.profile.clone(),
                mode: StreamMode::CharacterCounting,
            };
            state.device.running_kind = Some(kind);
            device_control(state, ControlRequest::Start(job));
        }
        Err(reasons) => {
            let what = match kind {
                JobKind::Job => "Job",
                JobKind::Frame => "Frame",
            };
            state.set_status(
                StatusLevel::Warning,
                format!("{what} refused: {}", reasons.join("; ")),
            );
        }
    }
}

/// Picks up what the connection reported since the last frame.
pub fn poll_device(state: &mut AppState) {
    let events = match &state.device.connection {
        Some(connection) => connection.poll_events(),
        None => return,
    };
    handle_device_events(state, events);
}

fn handle_device_events(state: &mut AppState, events: Vec<DeviceEvent>) {
    for event in events {
        let was_active = state.device.snapshot.job.is_active();
        state.device.console.record(&event);
        state.device.snapshot.apply(&event);
        if let DeviceEvent::JobStateChanged(job) = &event {
            let now = Instant::now();
            if job.is_active() && !was_active {
                state.device.job_started = Some(now);
                state.device.job_ended = None;
            } else if !job.is_active() && was_active {
                state.device.job_ended = Some(now);
            }
        }
        match &event {
            DeviceEvent::Disconnected { reason } => {
                state.device.connection = None;
                state.set_status(StatusLevel::Warning, reason.clone());
            }
            DeviceEvent::ConnectionChanged(pf_device::ConnectionState::Ready { version }) => {
                state.set_status(StatusLevel::Info, format!("Connected to GRBL {version}"));
            }
            DeviceEvent::Alarm(code) => state.set_status(
                StatusLevel::Error,
                crate::panels::console::describe_alarm(*code),
            ),
            DeviceEvent::ControlRejected { control, reasons } => state.set_status(
                StatusLevel::Warning,
                format!("{control} refused: {}", reasons.join("; ")),
            ),
            DeviceEvent::ControlFailed { control, reason } => {
                state.set_status(StatusLevel::Error, format!("{control} failed: {reason}"));
            }
            DeviceEvent::ControlCompleted { control } => {
                state.set_status(StatusLevel::Info, format!("{control} done"));
            }
            _ => {}
        }
    }
}

/// Replaces the machine profile with the draft if it passes validation;
/// otherwise keeps the current profile and records why.
pub fn apply_profile_draft(state: &mut AppState) {
    match state.profile_draft.build() {
        Ok(profile) => {
            if profile.work_area() != state.profile.work_area() {
                state.needs_fit = true;
            }
            state.profile = profile;
            state.profile_error = None;
            state.set_status(StatusLevel::Info, "Machine profile updated");
        }
        Err(err) => state.profile_error = Some(err.to_string()),
    }
}

/// Moves the selected shapes onto `layer`.
pub fn assign_selection(state: &mut AppState, layer: LayerId) {
    if state.selection.is_empty() {
        return;
    }
    if state.selection.iter().all(|id| {
        state
            .document
            .shape(*id)
            .is_some_and(|shape| shape.layer_id == layer)
    }) {
        return;
    }
    let ids = state.selection.clone();
    apply(state, Command::AssignShapes { ids, layer });
}

fn layer_matches_graphic_family(document: &Document, layer: LayerId, raster: bool) -> bool {
    let mut shapes = document.shapes_in_layer(layer).peekable();
    match shapes.peek() {
        Some(_) => shapes.all(|shape| matches!(shape.kind, ShapeKind::Image(_)) == raster),
        None => document
            .layer(layer)
            .is_some_and(|layer| (layer.mode == LayerMode::Image) == raster),
    }
}

fn layer_contains_graphic_family(document: &Document, layer: LayerId, raster: bool) -> bool {
    let mut shapes = document.shapes_in_layer(layer).peekable();
    match shapes.peek() {
        Some(_) => shapes.any(|shape| matches!(shape.kind, ShapeKind::Image(_)) == raster),
        None => document
            .layer(layer)
            .is_some_and(|layer| (layer.mode == LayerMode::Image) == raster),
    }
}

/// Creates a new layer as one undoable document edit and selects it.
pub fn add_layer(state: &mut AppState, name: String, color: [u8; 3]) {
    let before = state.document.layers().len();
    apply(state, Command::AddLayer { name, color });
    if state.document.layers().len() > before
        && let Some(layer) = state.document.layers().last()
    {
        state.selected_layer = Some(layer.id);
        state.draft_layer_color = color;
        state.set_status(StatusLevel::Info, format!("Layer {} selected", layer.name));
    }
}

/// Resolves palette colors by color and graphic family (vector or raster).
/// Vector operation mode is a layer setting, so selected vector shapes of
/// different source modes can be consolidated onto one color layer.
pub fn select_or_add_palette_layer(state: &mut AppState, index: usize, color: [u8; 3]) {
    if state.selection.is_empty() {
        let active_layer = state.selected_layer.and_then(|id| state.document.layer(id));
        let active_mode = active_layer.map_or(LayerMode::Line, |layer| layer.mode);
        if let Some(id) = active_layer
            .filter(|layer| {
                layer.color == color
                    && layer_matches_graphic_family(
                        &state.document,
                        layer.id,
                        active_mode == LayerMode::Image,
                    )
            })
            .map(|layer| layer.id)
            .or_else(|| {
                state
                    .document
                    .layers()
                    .iter()
                    .find(|layer| {
                        layer.color == color
                            && layer_matches_graphic_family(
                                &state.document,
                                layer.id,
                                active_mode == LayerMode::Image,
                            )
                    })
                    .map(|layer| layer.id)
            })
        {
            state.selected_layer = Some(id);
            state.draft_layer_color = color;
            state.set_status(StatusLevel::Info, format!("Layer {index:02} selected"));
        } else {
            apply(
                state,
                Command::AddLayerWithMode {
                    name: format!("{index:02}"),
                    color,
                    mode: active_mode,
                },
            );
            if let Some(layer) = state.document.layers().last() {
                state.selected_layer = Some(layer.id);
                state.draft_layer_color = color;
                state.set_status(StatusLevel::Info, format!("Layer {index:02} created"));
            }
        }
        return;
    }

    let mut selected_per_layer = HashMap::<LayerId, usize>::new();
    let mut source_layers = Vec::new();
    let mut ids_by_family: Vec<(bool, Vec<ShapeId>)> = Vec::new();
    for id in &state.selection {
        let Some(shape) = state.document.shape(*id) else {
            state.set_status(StatusLevel::Warning, "A selected shape no longer exists");
            return;
        };
        if state.document.layer(shape.layer_id).is_none() {
            state.set_status(StatusLevel::Warning, "A selected shape has no layer");
            return;
        }
        let is_raster = matches!(shape.kind, ShapeKind::Image(_));
        if !selected_per_layer.contains_key(&shape.layer_id) {
            source_layers.push(shape.layer_id);
        }
        *selected_per_layer.entry(shape.layer_id).or_default() += 1;
        if let Some((_, ids)) = ids_by_family
            .iter_mut()
            .find(|(raster, _)| *raster == is_raster)
        {
            ids.push(*id);
        } else {
            ids_by_family.push((is_raster, vec![*id]));
        }
    }

    let mut commands = Vec::new();
    let mut retained_layers = HashSet::new();
    let mut removal_candidates = HashSet::new();
    for (is_raster, ids) in &ids_by_family {
        let matching_source = source_layers.iter().find_map(|id| {
            state
                .document
                .layer(*id)
                .filter(|layer| {
                    layer.color == color
                        && layer_matches_graphic_family(&state.document, layer.id, *is_raster)
                })
                .map(|layer| layer.id)
        });
        if let Some(target_id) = matching_source.or_else(|| {
            state
                .document
                .layers()
                .iter()
                .find(|layer| {
                    layer.color == color
                        && layer_matches_graphic_family(&state.document, layer.id, *is_raster)
                })
                .map(|layer| layer.id)
        }) {
            retained_layers.insert(target_id);
            commands.push(Command::AssignShapes {
                ids: ids.clone(),
                layer: target_id,
            });
        } else {
            let sources: Vec<LayerId> = source_layers
                .iter()
                .copied()
                .filter(|id| layer_contains_graphic_family(&state.document, *id, *is_raster))
                .collect();
            let covers_sources = sources.iter().all(|source| {
                selected_per_layer.get(source).copied().unwrap_or_default()
                    == state.document.shapes_in_layer(*source).count()
            });

            if covers_sources && !sources.is_empty() {
                let active_source = state
                    .selected_layer
                    .filter(|id| sources.contains(id))
                    .unwrap_or(sources[0]);
                let mode = if *is_raster {
                    LayerMode::Image
                } else {
                    state
                        .document
                        .layer(active_source)
                        .filter(|layer| layer.mode != LayerMode::Image)
                        .or_else(|| {
                            sources
                                .iter()
                                .filter_map(|id| state.document.layer(*id))
                                .find(|layer| layer.mode != LayerMode::Image)
                        })
                        .map_or(LayerMode::Line, |layer| layer.mode)
                };
                commands.push(Command::SetLayerColor {
                    id: active_source,
                    color,
                });
                if state
                    .document
                    .layer(active_source)
                    .is_some_and(|layer| layer.mode != mode)
                {
                    commands.push(Command::SetLayerMode {
                        id: active_source,
                        mode,
                    });
                }
                commands.push(Command::AssignShapes {
                    ids: ids.clone(),
                    layer: active_source,
                });
                retained_layers.insert(active_source);
                removal_candidates.extend(sources.into_iter().filter(|id| *id != active_source));
            } else {
                let mode = if *is_raster {
                    LayerMode::Image
                } else {
                    state
                        .selected_layer
                        .and_then(|id| state.document.layer(id))
                        .filter(|layer| layer.mode != LayerMode::Image)
                        .map_or_else(
                            || {
                                sources
                                    .first()
                                    .and_then(|id| state.document.layer(*id))
                                    .map_or(LayerMode::Line, |layer| layer.mode)
                            },
                            |layer| layer.mode,
                        )
                };
                commands.push(Command::AddLayerAndAssign {
                    name: format!("{index:02}"),
                    color,
                    mode,
                    ids: ids.clone(),
                });
            }
        }
    }

    removal_candidates.extend(source_layers.iter().copied().filter(|id| {
        !retained_layers.contains(id)
            && selected_per_layer.get(id).copied().unwrap_or_default()
                == state.document.shapes_in_layer(*id).count()
    }));
    if !removal_candidates.is_empty() {
        commands.push(Command::RemoveEmptyLayers {
            ids: removal_candidates.into_iter().collect(),
        });
    }

    apply(
        state,
        Command::Batch {
            label: "Assign selected shapes to color",
            commands,
        },
    );
    let preferred_family = ids_by_family.first().map(|(raster, _)| *raster);
    state.selected_layer = preferred_family.and_then(|is_raster| {
        state
            .document
            .layers()
            .iter()
            .find(|layer| {
                layer.color == color
                    && layer_matches_graphic_family(&state.document, layer.id, is_raster)
            })
            .map(|layer| layer.id)
    });
    state.draft_layer_color = color;
    state.set_status(
        StatusLevel::Info,
        format!("Selected shapes assigned to layer {index:02}"),
    );
}

pub fn select_all(state: &mut AppState) {
    state.selection = state.document.shapes().iter().map(|s| s.id).collect();
}

pub fn group_selection(state: &mut AppState) {
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let mut members = Vec::new();
    for shape_id in &state.selection {
        if let Some(group_id) = state.document.root_group_for_shape(*shape_id) {
            let group_shapes = state.document.shapes_in_group(group_id);
            if group_shapes.iter().all(|id| selected.contains(id))
                && !members.contains(&GroupMember::Group(group_id))
            {
                members.push(GroupMember::Group(group_id));
            }
        } else if !members.contains(&GroupMember::Shape(*shape_id)) {
            members.push(GroupMember::Shape(*shape_id));
        }
    }
    if members.len() < 2 {
        state.set_status(
            StatusLevel::Warning,
            "Select at least two separate objects or groups to group them",
        );
        return;
    }
    let mut groups = state.document.groups().to_vec();
    groups.push(Group {
        id: state.document.next_group_id(),
        members,
    });
    let revision = state.history.revision();
    apply(
        state,
        Command::SetGroups {
            label: "Group",
            groups,
        },
    );
    if state.history.revision() != revision {
        state.canvas_tool = CanvasTool::Select;
        state.selected_node = None;
        state.selected_nodes.clear();
        state.set_status(StatusLevel::Info, "Objects grouped");
    }
}

pub fn ungroup_selection(state: &mut AppState) {
    let selected: HashSet<ShapeId> = state.selection.iter().copied().collect();
    let group_ids: HashSet<GroupId> = state
        .selection
        .iter()
        .filter_map(|shape_id| state.document.root_group_for_shape(*shape_id))
        .filter(|group_id| {
            state
                .document
                .shapes_in_group(*group_id)
                .iter()
                .all(|id| selected.contains(id))
        })
        .collect();
    if group_ids.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "Select a grouped object to ungroup it",
        );
        return;
    }
    let groups = state
        .document
        .groups()
        .iter()
        .filter(|group| !group_ids.contains(&group.id))
        .cloned()
        .collect();
    let revision = state.history.revision();
    apply(
        state,
        Command::SetGroups {
            label: "Ungroup",
            groups,
        },
    );
    if state.history.revision() != revision {
        state.set_status(StatusLevel::Info, "Objects ungrouped");
    }
}

pub fn auto_group_selection(state: &mut AppState) {
    let candidates: Vec<(ShapeId, pf_core::Rect)> = state
        .selection
        .iter()
        .filter(|id| !state.document.is_grouped_shape(**id))
        .filter_map(|id| Some((*id, state.document.shape(*id)?.bounds()?)))
        .collect();
    let mut contained_by: HashMap<ShapeId, ShapeId> = HashMap::new();
    for &(inner_id, inner_bounds) in &candidates {
        let outer = candidates
            .iter()
            .filter(|(outer_id, outer_bounds)| {
                *outer_id != inner_id
                    && rect_contains_strict(*outer_bounds, inner_bounds)
                    && state
                        .document
                        .shape(*outer_id)
                        .zip(state.document.shape(inner_id))
                        .is_some_and(|(outer, inner)| {
                            crate::modifiers::shape_fully_contains(outer, inner)
                        })
            })
            .max_by(|(_, a), (_, b)| (a.width() * a.height()).total_cmp(&(b.width() * b.height())));
        if let Some((outer_id, _)) = outer {
            contained_by.insert(inner_id, *outer_id);
        }
    }
    let mut clusters: Vec<(ShapeId, Vec<ShapeId>)> = Vec::new();
    for (shape_id, _) in &candidates {
        let Some(outer) = contained_by.get(shape_id).copied() else {
            continue;
        };
        if let Some((_, children)) = clusters.iter_mut().find(|(id, _)| *id == outer) {
            children.push(*shape_id);
        } else {
            clusters.push((outer, vec![*shape_id]));
        }
    }
    if clusters.is_empty() {
        state.set_status(
            StatusLevel::Warning,
            "No selected ungrouped shapes are fully inside another selected shape",
        );
        return;
    }
    let mut groups = state.document.groups().to_vec();
    let mut next_id = state.document.next_group_id().0;
    for (outer, children) in clusters {
        let mut members = vec![GroupMember::Shape(outer)];
        members.extend(children.into_iter().map(GroupMember::Shape));
        groups.push(Group {
            id: GroupId(next_id),
            members,
        });
        next_id += 1;
    }
    let revision = state.history.revision();
    apply(
        state,
        Command::SetGroups {
            label: "Auto-group",
            groups,
        },
    );
    if state.history.revision() != revision {
        state.canvas_tool = CanvasTool::Select;
        state.selected_node = None;
        state.selected_nodes.clear();
        state.set_status(StatusLevel::Info, "Contained shapes grouped");
    }
}

fn rect_contains_strict(outer: pf_core::Rect, inner: pf_core::Rect) -> bool {
    let epsilon = 1e-6;
    outer.min.x <= inner.min.x + epsilon
        && outer.min.y <= inner.min.y + epsilon
        && outer.max.x >= inner.max.x - epsilon
        && outer.max.y >= inner.max.y - epsilon
        && (outer.width() > inner.width() + epsilon || outer.height() > inner.height() + epsilon)
}

/// Drops selected IDs that are no longer in the document.
fn prune_selection(state: &mut AppState) {
    let existing: HashSet<ShapeId> = state.document.shapes().iter().map(|s| s.id).collect();
    state.selection.retain(|id| existing.contains(id));
}

pub fn undo(state: &mut AppState) {
    let result = state.history.undo(&mut state.document);
    prune_selection(state);
    if matches!(result, Ok(Some(_))) {
        for text in state
            .text_objects
            .values_mut()
            .filter(|text| text.path_source.is_some())
        {
            text.path_data = None;
        }
    }
    match result {
        Ok(Some(label)) => state.set_status(StatusLevel::Info, format!("Undid: {label}")),
        Ok(None) => {}
        Err(err) => state.set_status(StatusLevel::Error, format!("Undo failed: {err}")),
    }
}

pub fn redo(state: &mut AppState) {
    let result = state.history.redo(&mut state.document);
    prune_selection(state);
    if matches!(result, Ok(Some(_))) {
        for text in state
            .text_objects
            .values_mut()
            .filter(|text| text.path_source.is_some())
        {
            text.path_data = None;
        }
    }
    match result {
        Ok(Some(label)) => state.set_status(StatusLevel::Info, format!("Redid: {label}")),
        Ok(None) => {}
        Err(err) => state.set_status(StatusLevel::Error, format!("Redo failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use pf_io::ImportWarning;

    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50">
        <rect x="10" y="10" width="20" height="10" fill="none" stroke="red"/>
        <rect x="40" y="10" width="20" height="10" fill="none" stroke="blue"/>
        <text x="5" y="45">label</text>
    </svg>"#;

    fn parsed(svg: &str) -> SvgImport {
        pf_io::import_svg(svg.as_bytes(), &SvgImportOptions::default()).unwrap()
    }

    /// A state whose pending job has already produced `result`.
    fn state_with_result(result: Result<SvgImport, IoError>) -> AppState {
        let mut state = AppState::new();
        queue_result(&mut state, "dir/logo.svg", result);
        state
    }

    fn queue_result(state: &mut AppState, path: &str, result: Result<SvgImport, IoError>) {
        let (sender, receiver) = mpsc::channel();
        sender.send(result).unwrap();
        state.job = Some(BackgroundJob::Import {
            path: PathBuf::from(path),
            result: receiver,
        });
    }

    fn level(state: &AppState) -> StatusLevel {
        state.status.as_ref().unwrap().level
    }

    fn imported_state() -> AppState {
        let mut state = state_with_result(Ok(parsed(SVG)));
        poll_jobs(&mut state);
        state
    }

    fn translation(state: &AppState, id: ShapeId) -> (f64, f64) {
        let t = state.document.shape(id).unwrap().transform;
        (t.e, t.f)
    }

    #[test]
    fn import_selects_the_new_shapes_and_undo_prunes_them() {
        let mut state = imported_state();
        let ids: Vec<ShapeId> = state.document.shapes().iter().map(|s| s.id).collect();
        assert_eq!(state.selection, ids);
        undo(&mut state);
        assert!(state.selection.is_empty());
    }

    #[test]
    fn transform_selection_moves_only_selected_shapes() {
        let mut state = imported_state();
        let (first, second) = (state.selection[0], state.selection[1]);
        state.selection = vec![second];
        transform_selection(&mut state, Transform::translate(5.0, -2.0), false);
        assert_eq!(translation(&state, first), (0.0, 0.0));
        assert_eq!(translation(&state, second), (5.0, -2.0));
        assert_eq!(state.history.undo_label(), Some("Transform"));
        // The identity is not worth an undo step.
        transform_selection(&mut state, Transform::identity(), false);
        undo(&mut state);
        assert_eq!(translation(&state, second), (0.0, 0.0));
    }

    #[test]
    fn merged_nudges_are_one_undo_step_until_sealed() {
        let mut state = imported_state();
        let id = state.selection[0];
        for _ in 0..3 {
            transform_selection(&mut state, Transform::translate(1.0, 0.0), true);
        }
        state.history.seal();
        transform_selection(&mut state, Transform::translate(0.0, 1.0), true);
        undo(&mut state);
        assert_eq!(translation(&state, id), (3.0, 0.0));
        undo(&mut state);
        assert_eq!(translation(&state, id), (0.0, 0.0));
    }

    #[test]
    fn delete_selection_removes_and_clears() {
        let mut state = imported_state();
        delete_selection(&mut state);
        assert!(state.document.shapes().is_empty());
        assert!(state.selection.is_empty());
        undo(&mut state);
        assert_eq!(state.document.shapes().len(), 2);
        // Deleting with nothing selected adds no step.
        delete_selection(&mut state);
        assert_eq!(state.history.undo_label(), Some("Import"));
    }

    #[test]
    fn select_all_selects_in_document_order() {
        let mut state = imported_state();
        state.selection.clear();
        select_all(&mut state);
        let ids: Vec<ShapeId> = state.document.shapes().iter().map(|s| s.id).collect();
        assert_eq!(state.selection, ids);
    }

    #[test]
    fn failed_edits_are_reported() {
        let mut state = AppState::new();
        apply(&mut state, Command::DeleteShapes(vec![ShapeId(42)]));
        let status = state.status.unwrap();
        assert_eq!(status.level, StatusLevel::Error);
        assert!(status.text.starts_with("Delete failed"));
    }

    #[test]
    fn finished_import_is_one_undoable_step_with_a_report() {
        let mut state = state_with_result(Ok(parsed(SVG)));
        poll_jobs(&mut state);

        assert!(state.job.is_none());
        assert_eq!(state.document.shapes().len(), 2);
        assert_eq!(state.document.layers().len(), 2);
        assert_eq!(state.history.undo_label(), Some("Import"));
        assert_eq!(level(&state), StatusLevel::Info);
        assert_eq!(
            state.status.as_ref().unwrap().text,
            "Imported 2 shape(s) from logo.svg"
        );
        let report = state.import_report.clone().unwrap();
        assert_eq!(report.file, "logo.svg");
        assert!(matches!(
            report.warnings[..],
            [ImportWarning::SkippedText { .. }]
        ));

        undo(&mut state);
        assert!(state.document.shapes().is_empty());
    }

    #[test]
    fn second_import_reuses_layers_by_color() {
        let mut state = state_with_result(Ok(parsed(SVG)));
        poll_jobs(&mut state);
        queue_result(&mut state, "again.svg", Ok(parsed(SVG)));
        poll_jobs(&mut state);
        assert_eq!(state.document.shapes().len(), 4);
        assert_eq!(state.document.layers().len(), 2);
    }

    #[test]
    fn shapes_outside_the_work_area_give_a_warning() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="500mm" height="50mm" viewBox="0 0 500 50">
            <rect x="400" y="10" width="20" height="10" fill="none" stroke="red"/>
        </svg>"#;
        let mut state = state_with_result(Ok(parsed(svg)));
        poll_jobs(&mut state);
        assert_eq!(state.document.shapes().len(), 1);
        assert_eq!(level(&state), StatusLevel::Warning);
        assert_eq!(state.import_report, None);
    }

    #[test]
    fn file_without_shapes_adds_no_undo_step() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm"><text>only text</text></svg>"#;
        let mut state = state_with_result(Ok(parsed(svg)));
        poll_jobs(&mut state);
        assert!(!state.history.can_undo());
        assert_eq!(level(&state), StatusLevel::Warning);
        assert!(state.import_report.is_some());
    }

    #[test]
    fn import_errors_are_reported() {
        let mut state = state_with_result(Err(IoError::Parse("broken".into())));
        poll_jobs(&mut state);
        assert!(state.job.is_none());
        assert_eq!(level(&state), StatusLevel::Error);
        assert!(state.document.shapes().is_empty());
    }

    #[test]
    fn pending_job_is_kept_and_a_dead_worker_is_reported() {
        let (sender, receiver) = mpsc::channel::<Result<SvgImport, IoError>>();
        let mut state = AppState::new();
        state.job = Some(BackgroundJob::Import {
            path: PathBuf::from("slow.svg"),
            result: receiver,
        });
        poll_jobs(&mut state);
        assert!(state.job.is_some());
        assert_eq!(state.status, None);

        drop(sender);
        poll_jobs(&mut state);
        assert!(state.job.is_none());
        assert_eq!(level(&state), StatusLevel::Error);
    }

    #[test]
    fn missing_file_fails_on_the_worker_thread() {
        let mut state = AppState::new();
        start_import(&mut state, PathBuf::from("does/not/exist.svg"));
        assert_eq!(level(&state), StatusLevel::Info);
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.job.is_some() && Instant::now() < deadline {
            poll_jobs(&mut state);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(state.job.is_none());
        assert_eq!(level(&state), StatusLevel::Error);
        assert!(state.status.unwrap().text.contains("exist.svg"));
    }

    fn state_with_one_step() -> (AppState, LayerId) {
        let mut state = AppState::new();
        let layer = state.document.add_layer("Cut", [0, 0, 0]).unwrap();
        let command = Command::SetLayerPasses {
            id: layer,
            passes: 4,
        };
        state.history.apply(&mut state.document, command).unwrap();
        (state, layer)
    }

    #[test]
    fn undo_and_redo_report_their_step() {
        let (mut state, layer) = state_with_one_step();

        undo(&mut state);
        assert_eq!(state.document.layer(layer).unwrap().passes, 1);
        let status = state.status.clone().unwrap();
        assert_eq!(status.level, StatusLevel::Info);
        assert_eq!(status.text, "Undid: Change passes");

        redo(&mut state);
        assert_eq!(state.document.layer(layer).unwrap().passes, 4);
        assert_eq!(state.status.unwrap().text, "Redid: Change passes");
    }

    #[test]
    fn nothing_to_undo_leaves_the_status_alone() {
        let mut state = AppState::new();
        undo(&mut state);
        redo(&mut state);
        assert_eq!(state.status, None);
    }

    #[test]
    fn failed_undo_is_reported_as_an_error() {
        let (mut state, _) = state_with_one_step();
        state.document = Document::new();
        undo(&mut state);
        assert_eq!(state.status.unwrap().level, StatusLevel::Error);
    }

    #[test]
    fn valid_profile_draft_is_applied_and_refits_the_view() {
        let mut state = AppState::new();
        state.needs_fit = false;
        state.profile_draft.width_mm = 400.0;
        state.profile_draft.max_power_percent = 60.0;
        apply_profile_draft(&mut state);
        assert_eq!(state.profile.work_area().width(), 400.0);
        assert_eq!(state.profile.max_power_percent(), 60.0);
        assert!(state.needs_fit);
        assert_eq!(state.profile_error, None);
        assert_eq!(level(&state), StatusLevel::Info);
    }

    #[test]
    fn invalid_profile_draft_keeps_the_current_profile() {
        let mut state = AppState::new();
        let before = state.profile.clone();
        state.profile_draft.max_power_percent = 150.0;
        apply_profile_draft(&mut state);
        assert_eq!(state.profile, before);
        assert!(state.profile_error.as_deref().unwrap().contains("150"));
        assert_eq!(state.status, None);
    }

    /// Polls until the background job finishes or 10 s pass.
    fn wait_for_job(state: &mut AppState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.job.is_some() && Instant::now() < deadline {
            poll_jobs(state);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(state.job.is_none(), "job did not finish");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pf-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn import_remembers_the_file_stem() {
        let state = imported_state();
        assert_eq!(state.last_import_stem.as_deref(), Some("logo"));
    }

    #[test]
    fn export_writes_exactly_what_generate_produces() {
        let mut state = imported_state();
        let dir = temp_dir("export");
        let path = dir.join("logo.gcode");
        std::fs::write(&path, "old contents").unwrap();

        start_export(&mut state, path.clone());
        wait_for_job(&mut state);

        let expected =
            pf_gcode::generate(&state.document, &state.profile, &state.job_options).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        let status = state.status.clone().unwrap();
        assert_eq!(status.level, StatusLevel::Info);
        assert_eq!(
            status.text,
            format!(
                "Saved {} lines of G-code to logo.gcode",
                expected.lines().count()
            )
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_errors_use_layer_names_and_write_nothing() {
        let mut state = imported_state();
        let red = state.document.layers()[0].id;
        apply(
            &mut state,
            Command::SetLayerPower {
                id: red,
                power: 150.0,
            },
        );
        let dir = temp_dir("export-error");
        let path = dir.join("bad.gcode");

        start_export(&mut state, path.clone());
        wait_for_job(&mut state);

        let status = state.status.clone().unwrap();
        assert_eq!(status.level, StatusLevel::Error);
        assert!(status.text.starts_with("Could not save bad.gcode: "));
        assert!(status.text.contains("\"#FF0000\""), "{}", status.text);
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refresh_preview_follows_edits() {
        let mut state = imported_state();
        refresh_preview(&mut state);
        let before = state.preview.result().unwrap().clone().unwrap();
        let id = state.selection[0];
        transform_selection(&mut state, Transform::translate(1000.0, 0.0), false);
        refresh_preview(&mut state);
        assert!(state.preview.result().unwrap().is_err());
        undo(&mut state);
        refresh_preview(&mut state);
        assert_eq!(state.preview.result().unwrap().as_ref().unwrap(), &before);
        assert!(state.document.shape(id).is_some());
    }

    #[test]
    fn device_events_update_snapshot_console_and_status() {
        let mut state = AppState::new();
        handle_device_events(
            &mut state,
            vec![
                DeviceEvent::ConnectionChanged(pf_device::ConnectionState::Opening),
                DeviceEvent::ConnectionChanged(pf_device::ConnectionState::Ready {
                    version: "1.1h".into(),
                }),
            ],
        );
        assert!(state.device.snapshot.is_connected());
        assert_eq!(
            state.status.as_ref().unwrap().text,
            "Connected to GRBL 1.1h"
        );
        handle_device_events(&mut state, vec![DeviceEvent::Alarm(1)]);
        assert_eq!(level(&state), StatusLevel::Error);
        assert!(
            state
                .status
                .as_ref()
                .unwrap()
                .text
                .starts_with("ALARM:1 Hard limit")
        );
        handle_device_events(
            &mut state,
            vec![DeviceEvent::Disconnected {
                reason: "Connection lost: broken pipe".into(),
            }],
        );
        assert!(!state.device.snapshot.is_connected());
        assert_eq!(level(&state), StatusLevel::Warning);
        assert!(state.device.console.visible().count() >= 3);
    }

    #[test]
    fn framing_is_prepared_once_and_checked_before_starting() {
        let mut state = AppState::new();
        let layer = state.document.add_layer("Cut", [0, 0, 0]).unwrap();
        let rect = pf_core::ShapeKind::Rect(pf_core::RectShape::new(50.0, 30.0, 0.0).unwrap());
        state
            .document
            .add_shape(rect, Transform::translate(10.0, 10.0), layer)
            .unwrap();
        refresh_frame(&mut state);
        let lines = match state.device.frame_gcode.result() {
            Some(Ok(lines)) => lines.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(lines[2], "M5");
        assert_eq!(lines[3], "G0 X10 Y10");
        // Not connected: refused with the reason, nothing sent.
        assert_eq!(
            frame_plan(&state),
            Err(vec![String::from("not connected to a controller")])
        );
        refresh_job(&mut state);
        assert_eq!(
            job_plan(&state),
            Err(vec![String::from("not connected to a controller")])
        );
        start_job(&mut state);
        assert!(
            state
                .status
                .as_ref()
                .unwrap()
                .text
                .starts_with("Job refused")
        );
        assert_eq!(state.device.running_kind, None);
        // Generated once per change, not once per call.
        refresh_job(&mut state);
        assert_eq!(state.device.job_gcode.builds(), 1);
        state.job_options.flatten_tolerance = 0.02;
        refresh_job(&mut state);
        assert_eq!(state.device.job_gcode.builds(), 2);
        start_frame(&mut state);
        assert_eq!(level(&state), StatusLevel::Warning);
        assert!(
            state
                .status
                .as_ref()
                .unwrap()
                .text
                .starts_with("Frame refused")
        );

        // The laser stays off unless the profile allows a framing power.
        state.device.frame_laser = true;
        assert_eq!(frame_power(&state), 0.0);
    }

    #[test]
    fn job_clock_runs_from_start_to_end() {
        let mut state = AppState::new();
        handle_device_events(
            &mut state,
            vec![DeviceEvent::JobStateChanged(pf_device::JobState::Running)],
        );
        let started = state.device.job_started.unwrap();
        assert_eq!(state.device.job_ended, None);
        handle_device_events(
            &mut state,
            vec![
                DeviceEvent::JobStateChanged(pf_device::JobState::Held),
                DeviceEvent::JobStateChanged(pf_device::JobState::Running),
            ],
        );
        assert_eq!(state.device.job_started, Some(started));
        handle_device_events(
            &mut state,
            vec![DeviceEvent::JobStateChanged(pf_device::JobState::Done)],
        );
        assert!(state.device.job_ended.is_some());
    }

    #[test]
    fn control_results_reach_the_status_bar() {
        let mut state = AppState::new();
        // Without a connection a control does nothing.
        device_control(&mut state, ControlRequest::Home);
        assert_eq!(state.status, None);
        handle_device_events(
            &mut state,
            vec![DeviceEvent::ControlRejected {
                control: "Home",
                reasons: vec!["homing is disabled on the controller ($22=0)".into()],
            }],
        );
        assert_eq!(level(&state), StatusLevel::Warning);
        handle_device_events(
            &mut state,
            vec![DeviceEvent::ControlFailed {
                control: "Home",
                reason: "ALARM:9".into(),
            }],
        );
        assert_eq!(level(&state), StatusLevel::Error);
        assert_eq!(state.status.as_ref().unwrap().text, "Home failed: ALARM:9");
        handle_device_events(
            &mut state,
            vec![DeviceEvent::ControlCompleted { control: "Unlock" }],
        );
        assert_eq!(state.status.as_ref().unwrap().text, "Unlock done");
    }

    #[test]
    fn connecting_to_a_missing_port_ends_cleanly() {
        let mut state = AppState::new();
        state.device.port = String::from(if cfg!(windows) {
            "COM250"
        } else {
            "/dev/pf-no-such-port"
        });
        connect_device(&mut state);
        assert!(state.device.connection.is_some());
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.device.connection.is_some() && Instant::now() < deadline {
            poll_device(&mut state);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(state.device.connection.is_none());
        let status = state.status.clone().unwrap();
        assert_eq!(status.level, StatusLevel::Warning);
        assert!(status.text.starts_with("could not open"), "{}", status.text);
        assert!(!state.device.snapshot.is_connected());
    }

    #[test]
    fn connect_needs_a_port_and_disconnect_is_harmless_when_idle() {
        let mut state = AppState::new();
        connect_device(&mut state);
        assert!(state.device.connection.is_none());
        disconnect_device(&mut state);
        assert_eq!(state.status, None);
        device_request(&mut state, ReadOnlyRequest::ViewSettings);
    }

    #[test]
    fn refreshing_ports_works_without_hardware() {
        let mut state = AppState::new();
        refresh_ports(&mut state);
        let names: Vec<&str> = state.device.ports.iter().map(|p| p.name.as_str()).collect();
        if let Some(first) = names.first() {
            assert_eq!(state.device.port, *first);
        } else {
            assert!(state.device.port.is_empty());
        }
    }
}
