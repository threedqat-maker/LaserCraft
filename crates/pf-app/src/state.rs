//! Everything the GUI shows and edits. Panels read and change it; the logic
//! behind every change lives in the library crates.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Instant;

use pf_core::{
    Document, Handle, History, LayerId, MachineError, MachineProfile, Origin, Path, Point, Rect,
    ShapeId, Transform, Vec2, Viewport,
};
use pf_device::{Connection, DEFAULT_BAUD, DEFAULT_POLL_HZ, DeviceSnapshot, JobKind, PortInfo};
use pf_gcode::JobOptions;
use pf_io::{ImportWarning, IoError, SvgImport};
use serde::{Deserialize, Serialize};

use crate::display::{DisplayCache, GcodeCache, PreviewCache};
use crate::panels::console::Console;

/// Which editor the right-hand side panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SideTab {
    #[default]
    Layers,
    Pages,
    Machine,
    Preview,
    Device,
}

/// The physical link used to reach the GRBL controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionMethod {
    #[default]
    Serial,
    Network,
}

/// The active canvas tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CanvasTool {
    #[default]
    Select,
    Rectangle,
    Ellipse,
    Triangle,
    Pentagon,
    Polygon,
    Octagon,
    Star,
    DualStar,
    Line,
    Text,
    EditNodes,
    Trim,
    RoundCorners,
    Measure,
    TwoPointTransform,
    WarpDeform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WarpMode {
    #[default]
    Perspective,
    Mesh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OffsetDirection {
    #[default]
    Outward,
    Inward,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OffsetCornerStyle {
    #[default]
    Rounded,
    Bevel,
    Corner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BooleanOperation {
    #[default]
    Union,
    Subtract,
    Intersect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArrayDialogKind {
    #[default]
    Grid,
    Circular,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArraySpacingMode {
    CenterToCenter,
    #[default]
    EdgePadding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CopyPathSpacingMode {
    #[default]
    CopyCount,
    Distance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeRef {
    pub shape_id: ShapeId,
    pub subpath: usize,
    pub anchor: usize,
}

/// A path segment currently targeted by a node-edit command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentRef {
    pub shape_id: ShapeId,
    pub subpath: usize,
    pub segment: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrimPreview {
    Segment {
        reference: SegmentRef,
        start_t: f64,
        end_t: f64,
        removed: pf_core::Segment,
    },
    DeleteSegment {
        reference: SegmentRef,
        removed: pf_core::Segment,
    },
    DeleteShape(ShapeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeHandleSide {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeHandleRef {
    pub node: NodeRef,
    pub side: NodeHandleSide,
}

/// A vertex being placed with the Draw Lines tool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineNode {
    pub point: Point,
    pub smooth: bool,
    /// Explicit outgoing tangent from a click-and-drag placement.
    pub tangent: Option<Vec2>,
    /// Whether this node was placed at an object point with auto-join enabled.
    pub join_allowed: bool,
}

/// Live dimensions for the line segment currently being placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineMeasurement {
    pub dx: f64,
    pub dy: f64,
    pub length: f64,
    /// Angle in degrees, measured from the positive X axis.
    pub angle_degrees: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatusMessage {
    pub level: StatusLevel,
    pub text: String,
}

/// What a primary-button drag on the canvas is doing. Positions are in mm.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Interaction {
    #[default]
    Idle,
    Marquee {
        start: Point,
    },
    NodeMarquee {
        start: Point,
        additive: bool,
    },
    Move {
        start: Point,
    },
    MoveGuide {
        index: usize,
        start: Point,
    },
    Scale {
        handle: Handle,
        start: Point,
        bounds: Rect,
    },
    Rotate {
        start: Point,
        center: Point,
    },
    TwoPointTransform {
        pivot: Point,
        start: Point,
    },
    WarpHandle {
        index: usize,
    },
    DrawShape {
        tool: CanvasTool,
        start: Point,
        from_center: bool,
    },
    DrawLineHandle {
        start: Point,
        join_allowed: bool,
    },
    MoveNode {
        node: NodeRef,
        start: Point,
    },
    MoveNodeHandle {
        handle: NodeHandleRef,
        pointer_offset: Vec2,
        opposite_length: Option<f64>,
        smooth: bool,
    },
}

/// Machine profile values being edited. Only `MachineProfile::new` decides
/// whether they are valid, so the active profile always passes validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileDraft {
    pub width_mm: f64,
    pub height_mm: f64,
    pub origin: Origin,
    pub max_s_value: u32,
    pub max_feed_mm_min: f64,
    pub max_power_percent: f64,
    pub frame_power_percent: f64,
}

impl ProfileDraft {
    /// Work areas start at machine (0, 0).
    pub fn from_profile(profile: &MachineProfile) -> ProfileDraft {
        let area = profile.work_area();
        ProfileDraft {
            width_mm: area.width(),
            height_mm: area.height(),
            origin: profile.origin(),
            max_s_value: profile.max_s_value(),
            max_feed_mm_min: profile.max_feed_mm_min(),
            max_power_percent: profile.max_power_percent(),
            frame_power_percent: profile.frame_power_percent(),
        }
    }

    pub fn build(&self) -> Result<MachineProfile, MachineError> {
        MachineProfile::new(
            Rect::new(Point::ORIGIN, Point::new(self.width_mm, self.height_mm)),
            self.origin,
            self.max_s_value,
            self.max_feed_mm_min,
            self.max_power_percent,
            self.frame_power_percent,
        )
    }
}

/// The GRBL connection and what the device panel shows. The machine only
/// moves on an explicit control: Home, a confirmed Unlock, or Stop.
#[derive(Debug)]
pub struct DeviceUi {
    pub connection_method: ConnectionMethod,
    pub ports: Vec<PortInfo>,
    /// The port to connect to; may name a port not in `ports`.
    pub port: String,
    pub baud: u32,
    pub poll_hz: u8,
    pub dtr: bool,
    /// IP address or hostname for a GRBL TCP bridge.
    pub network_host: String,
    pub network_port: u16,
    /// Present while connected or connecting. Dropping it closes the port.
    pub connection: Option<Connection>,
    pub snapshot: DeviceSnapshot,
    pub console: Console,
    pub show_console: bool,
    /// The unlock confirmation dialog is open.
    pub confirm_unlock: bool,
    pub jog: JogUi,
    /// Frame with the laser at the profile's frame power instead of off.
    pub frame_laser: bool,
    pub frame_gcode: GcodeCache,
    pub job_gcode: GcodeCache,
    /// The start confirmation dialog is open.
    pub confirm_start: bool,
    /// What was started last, for the remaining-time estimate.
    pub running_kind: Option<JobKind>,
    /// When the current or last job started and ended.
    pub job_started: Option<Instant>,
    pub job_ended: Option<Instant>,
}

/// Jog pad settings, and the direction of a continuous jog being held.
#[derive(Debug, Clone, PartialEq)]
pub struct JogUi {
    pub step_mm: f64,
    pub feed_mm_min: f64,
    pub continuous: bool,
    pub held: Option<[i8; 2]>,
}

impl Default for JogUi {
    fn default() -> Self {
        JogUi {
            step_mm: 1.0,
            feed_mm_min: 1000.0,
            continuous: false,
            held: None,
        }
    }
}

impl Default for DeviceUi {
    fn default() -> Self {
        DeviceUi {
            connection_method: ConnectionMethod::Serial,
            ports: Vec::new(),
            port: String::new(),
            baud: DEFAULT_BAUD,
            poll_hz: DEFAULT_POLL_HZ,
            dtr: false,
            network_host: String::new(),
            network_port: 23,
            connection: None,
            snapshot: DeviceSnapshot::default(),
            console: Console::default(),
            show_console: false,
            confirm_unlock: false,
            jog: JogUi::default(),
            frame_laser: false,
            frame_gcode: GcodeCache::default(),
            job_gcode: GcodeCache::default(),
            confirm_start: false,
            running_kind: None,
            job_started: None,
            job_ended: None,
        }
    }
}

/// Work running on a background thread so file I/O never blocks a frame.
#[derive(Debug)]
pub enum BackgroundJob {
    Import {
        path: PathBuf,
        result: Receiver<Result<SvgImport, IoError>>,
    },
    /// Generates G-code and writes it; reports the number of lines.
    Export {
        path: PathBuf,
        result: Receiver<anyhow::Result<usize>>,
    },
    /// Decodes and validates a raster image without blocking the UI.
    RasterImport {
        path: PathBuf,
        result: Receiver<Result<pf_io::RasterImport, IoError>>,
    },
}

pub struct NestingWorker {
    pub receiver: Receiver<NestingWorkerEvent>,
    pub cancel: Arc<AtomicBool>,
    pub completed: usize,
    pub total: usize,
}

pub enum NestingWorkerEvent {
    Progress(usize, usize),
    Finished {
        transforms: Vec<(ShapeId, Transform)>,
        placed: usize,
        total: usize,
        skipped: usize,
        cancelled: bool,
    },
}

/// Warnings from the last import, shown until the user dismisses them.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportReport {
    pub file: String,
    pub warnings: Vec<ImportWarning>,
}

pub struct AppState {
    pub document: Document,
    /// Independent artwork documents shown as pages in the same project.
    pub pages: Vec<DocumentPage>,
    pub active_page: usize,
    pub page_revision: u64,
    pub saved_page_revision: u64,
    pub last_shared_layer_settings: Vec<pf_core::Layer>,
    pub guides: Vec<CanvasGuide>,
    pub raster_textures: std::collections::HashMap<ShapeId, egui::TextureHandle>,
    pub raster_texture_keys: std::collections::HashMap<ShapeId, u64>,
    pub adjust_image_dialog: Option<crate::image_tools::AdjustImageDialog>,
    pub convert_bitmap_dialog: Option<crate::image_tools::ConvertBitmapDialog>,
    pub image_presets: Vec<crate::image_tools::ImagePreset>,
    pub trace_dialog: Option<crate::image_trace::TraceDialog>,
    /// Temporary drag measurement in document coordinates.
    pub measure_drag: Option<(Point, Point)>,
    pub measurement: Option<crate::measure::Measurement>,
    pub show_measurement: bool,
    pub measurement_inches: bool,
    /// User-chosen pivot for the two-point rotate/scale tool.
    pub two_point_pivot: Option<Point>,
    /// Interactive non-affine edit state, in document coordinates.
    pub warp_mode: WarpMode,
    pub warp_bounds: Option<Rect>,
    pub warp_handles: Vec<Point>,
    pub warp_drag_start: Option<Point>,
    pub warp_drag_original_handles: Vec<Point>,
    /// Native project path and last saved state for File → Save.
    pub project_path: Option<PathBuf>,
    pub pending_project_open: Option<PathBuf>,
    pub saved_history_revision: u64,
    pub saved_profile: MachineProfile,
    /// The only way the document is edited, so undo covers every change.
    pub history: History,
    pub profile: MachineProfile,
    pub profile_draft: ProfileDraft,
    /// Why the last attempt to apply the draft was refused.
    pub profile_error: Option<String>,
    pub viewport: Viewport,
    pub display: DisplayCache,
    /// Selected shapes, in the order they were selected.
    pub selection: Vec<ShapeId>,
    /// Settings for Edit → Close Selected Paths with Tolerance.
    pub close_paths_dialog_open: bool,
    pub close_paths_tolerance_mm: f64,
    pub close_paths_move_ends: bool,
    /// Settings for Edit → Auto-Join Selected Paths.
    pub auto_join_dialog_open: bool,
    pub auto_join_tolerance_mm: f64,
    /// Settings for Edit → Optimize Selected Shapes.
    pub optimize_shapes_dialog_open: bool,
    pub optimize_shapes_tolerance_mm: f64,
    /// Settings for Edit → Create Rubber-Band Outline.
    pub rubber_band_dialog_open: bool,
    pub rubber_band_margin_mm: f64,
    pub rubber_band_preview_path: Option<pf_core::Path>,
    /// In-memory shape buffer for context-menu copy, paste, and duplicate.
    pub shape_clipboard: Option<Vec<ClipboardShape>>,
    /// Match LightBurn's default behavior for newly imported artwork.
    pub group_imported_shapes: bool,
    /// The layer shown in the layer editor.
    pub selected_layer: Option<LayerId>,
    pub interaction: Interaction,
    pub canvas_tool: CanvasTool,
    pub canvas_context_menu_point: Option<Point>,
    pub canvas_context_menu_target: Option<ShapeId>,
    pub last_shape_tool: CanvasTool,
    pub polygon_sides: u32,
    pub star_points: u32,
    pub star_ratio: f64,
    pub star_ratio2: f64,
    pub star_bulge: f64,
    pub shape_corner_radius_mm: f64,
    pub primary_shapes: std::collections::HashMap<ShapeId, PrimaryShapeParams>,
    pub toolbar_origin: u8,
    pub lock_aspect_ratio: bool,
    pub toolbar_scale_x_percent: f64,
    pub toolbar_scale_y_percent: f64,
    pub toolbar_selection_ids: Vec<ShapeId>,
    pub toolbar_text_selection_id: Option<ShapeId>,
    pub toolbar_base_size: Option<(f64, f64)>,
    pub text_font_family: String,
    pub text_font_families: Vec<String>,
    pub text_font_filter: String,
    pub text_font_favorites: Vec<String>,
    pub text_show_favorites_only: bool,
    pub text_size_mm: f64,
    pub text_hspace_percent: f64,
    pub text_vspace_percent: f64,
    pub text_align: TextAlign,
    pub text_align_y: TextAlignY,
    pub text_bold: bool,
    pub text_italic: bool,
    pub text_uppercase: bool,
    pub text_right_to_left: bool,
    pub text_auto_weld: bool,
    /// Optional variable-text substitution: `{SERIAL}` is expanded at render time.
    pub text_variable_enabled: bool,
    pub text_variable_value: i64,
    pub text_bend_degrees: f64,
    pub text_distort: bool,
    /// SVG path data retained for editable text-on-path objects.
    pub text_path_data: Option<String>,
    pub text_editor: Option<TextEditor>,
    pub text_objects: std::collections::HashMap<ShapeId, TextObject>,
    /// Vertices and curve settings accumulated by Draw Lines.
    pub line_nodes: Vec<LineNode>,
    /// Whether new Draw Lines vertices are automatically smoothed.
    pub line_auto_smooth: bool,
    /// Whether Draw Lines snaps to points on existing objects.
    pub object_snapping_enabled: bool,
    /// Object snap capture distance in screen pixels.
    pub snap_distance_px: f64,
    /// Whether Draw Lines snaps to the configured document grid.
    pub grid_snapping_enabled: bool,
    /// Grid snap spacing in document millimeters, independent of visual grid spacing.
    pub grid_snap_spacing_mm: f64,
    /// Dimensions of the active Draw Lines preview segment, if any.
    pub line_measurement: Option<LineMeasurement>,
    pub selected_node: Option<NodeRef>,
    /// Additional nodes selected with Shift while editing a path.
    pub selected_nodes: Vec<NodeRef>,
    /// Corners chosen in the click-to-round tool.
    pub rounding_nodes: Vec<NodeRef>,
    pub selected_segment: Option<SegmentRef>,
    pub selected_segment_point: Option<Point>,
    pub trim_preview: Option<TrimPreview>,
    /// An arrow-key nudge is in progress; its steps merge into one undo step.
    pub nudging: bool,
    /// Fit the work area into the canvas on the next frame.
    pub needs_fit: bool,
    pub cursor_mm: Option<Point>,
    pub show_frame_time: bool,
    pub side_tab: SideTab,
    /// Layer whose full settings dialog is open, if any.
    pub layer_control_dialog: Option<LayerId>,
    pub device: DeviceUi,
    pub status: Option<StatusMessage>,
    /// At most one job runs at a time.
    pub job: Option<BackgroundJob>,
    pub import_report: Option<ImportReport>,
    /// File stem of the last import, used to name the G-code file.
    pub last_import_stem: Option<String>,
    pub job_options: JobOptions,
    pub preview: PreviewCache,
    /// Draw the planned toolpaths over the canvas.
    pub show_preview: bool,
    pub show_travels: bool,
    /// Modifier menu parameters, in millimeters unless stated otherwise.
    pub modifier_offset_mm: f64,
    pub modifier_offset_direction: OffsetDirection,
    pub modifier_offset_corner_style: OffsetCornerStyle,
    pub modifier_offset_dialog_open: bool,
    pub modifier_offset_outer_only: bool,
    pub modifier_offset_select_results: bool,
    pub modifier_offset_delete_originals: bool,
    pub modifier_offset_simplify: bool,
    pub modifier_offset_simplify_tolerance_mm: f64,
    pub offset_preview_paths: Vec<Path>,
    pub boolean_dialog_open: bool,
    pub boolean_operation: BooleanOperation,
    pub boolean_preview_enabled: bool,
    pub boolean_preview_paths: Vec<Path>,
    pub modifier_corner_radius_mm: f64,
    pub modifier_array_columns: u32,
    pub modifier_array_rows: u32,
    pub modifier_array_spacing_x_mm: f64,
    pub modifier_array_spacing_y_mm: f64,
    pub array_dialog_kind: Option<ArrayDialogKind>,
    pub array_preview_paths: Vec<Path>,
    pub modifier_array_spacing_mode: ArraySpacingMode,
    pub modifier_array_total_width_mm: f64,
    pub modifier_array_total_height_mm: f64,
    pub modifier_array_use_total_size: bool,
    pub modifier_array_column_shift_mm: f64,
    pub modifier_array_row_shift_mm: f64,
    pub modifier_array_shift_half_columns: bool,
    pub modifier_array_shift_half_rows: bool,
    pub modifier_array_reverse_x: bool,
    pub modifier_array_reverse_y: bool,
    pub modifier_array_mirror_columns_x: bool,
    pub modifier_array_mirror_columns_y: bool,
    pub modifier_array_mirror_rows_x: bool,
    pub modifier_array_mirror_rows_y: bool,
    pub modifier_array_random_orientation: bool,
    pub modifier_array_random_seed: u64,
    pub modifier_array_group_results: bool,
    pub modifier_array_select_results: bool,
    pub modifier_array_increment_variable_text: bool,
    pub modifier_array_variable_increment: i64,
    pub modifier_circular_count: u32,
    pub modifier_circular_center_x_mm: f64,
    pub modifier_circular_center_y_mm: f64,
    pub modifier_circular_use_last_selected_center: bool,
    pub modifier_circular_start_degrees: f64,
    pub modifier_circular_end_degrees: f64,
    pub modifier_circular_step_degrees: f64,
    pub modifier_circular_rotate_copies: bool,
    pub copy_path_dialog_open: bool,
    pub copy_path_preview_paths: Vec<Path>,
    pub copy_path_spacing_mode: CopyPathSpacingMode,
    pub copy_path_count: u32,
    pub copy_path_spacing_mm: f64,
    pub copy_path_rotate_copies: bool,
    pub copy_path_scale_copies: bool,
    pub copy_path_final_scale_percent: f64,
    pub copy_path_select_results: bool,
    pub copy_path_increment_variable_text: bool,
    pub copy_path_variable_increment: i64,
    pub resize_slots_dialog_open: bool,
    pub resize_slots_preview_paths: Vec<Path>,
    pub resize_slots_old_mm: f64,
    pub resize_slots_new_mm: f64,
    pub resize_slots_tolerance_mm: f64,
    pub resize_slots_depth: bool,
    pub resize_slots_width: bool,
    pub resize_tabs_height: bool,
    /// Treat selected objects as one rigid unit during docking.
    pub dock_move_as_group: bool,
    /// Keep selected objects inside another selected object attached during docking.
    pub dock_lock_inner_objects: bool,
    /// Clearance from docked objects to obstacles or work-area edges.
    pub dock_padding_mm: f64,
    /// True while the nesting options window is open.
    pub nesting_dialog_open: bool,
    pub nesting_notice: Option<String>,
    /// Whether nesting uses bounding boxes or actual closed contours.
    pub nesting_true_mode: bool,
    pub nesting_padding_mm: f64,
    pub nesting_edge_buffer_mm: f64,
    pub nesting_lock_inner: bool,
    pub nesting_lock_rotation: bool,
    pub nesting_allow_multiple_pages: bool,
    pub nesting_rotation_step_degrees: f64,
    pub nesting_optimization_seconds: f64,
    pub nesting_worker: Option<NestingWorker>,
    /// Color preselected by the Add Layer control.
    pub draft_layer_color: [u8; 3],
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CanvasGuide {
    pub vertical: bool,
    pub position_mm: f64,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentPage {
    pub name: String,
    pub document: Document,
    #[serde(default)]
    pub text_objects: std::collections::HashMap<ShapeId, TextObject>,
    #[serde(default)]
    pub primary_shapes: std::collections::HashMap<ShapeId, PrimaryShapeParams>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextAlignY {
    Bottom,
    #[default]
    Middle,
    Top,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextObject {
    pub text: String,
    pub font_family: String,
    pub size_mm: f64,
    pub hspace_percent: f64,
    pub vspace_percent: f64,
    pub align: TextAlign,
    pub align_y: TextAlignY,
    pub bold: bool,
    pub italic: bool,
    pub uppercase: bool,
    pub right_to_left: bool,
    pub auto_weld: bool,
    pub variable_enabled: bool,
    pub variable_value: i64,
    pub bend_degrees: f64,
    pub distort: bool,
    pub path_data: Option<String>,
    #[serde(default)]
    pub path_source: Option<ShapeId>,
    pub imported: bool,
}

#[derive(Debug, Clone)]
pub struct ClipboardShape {
    pub kind: pf_core::ShapeKind,
    pub transform: pf_core::Transform,
    pub layer_id: LayerId,
    pub text: Option<TextObject>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PrimaryShapeParams {
    pub tool: CanvasTool,
    pub local_bounds: Rect,
    pub sides: u32,
    pub points: u32,
    pub ratio: f64,
    pub ratio2: f64,
    pub bulge: f64,
    pub corner_radius_mm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextEditor {
    pub position: Point,
    pub shape_id: Option<ShapeId>,
    pub text: String,
    pub style: TextObject,
    pub autofocus: bool,
    pub preview_path: Option<Path>,
    pub preview_key: Option<(String, TextObject)>,
}

impl AppState {
    pub fn new() -> AppState {
        AppState {
            document: Document::new(),
            pages: vec![DocumentPage {
                name: "Page 1".into(),
                document: Document::new(),
                text_objects: std::collections::HashMap::new(),
                primary_shapes: std::collections::HashMap::new(),
            }],
            active_page: 0,
            page_revision: 0,
            saved_page_revision: 0,
            last_shared_layer_settings: Vec::new(),
            guides: Vec::new(),
            raster_textures: std::collections::HashMap::new(),
            raster_texture_keys: std::collections::HashMap::new(),
            adjust_image_dialog: None,
            convert_bitmap_dialog: None,
            image_presets: crate::image_tools::load_presets(),
            trace_dialog: None,
            measure_drag: None,
            measurement: None,
            show_measurement: false,
            measurement_inches: false,
            two_point_pivot: None,
            warp_mode: WarpMode::Perspective,
            warp_bounds: None,
            warp_handles: Vec::new(),
            warp_drag_start: None,
            warp_drag_original_handles: Vec::new(),
            project_path: None,
            pending_project_open: None,
            saved_history_revision: 0,
            saved_profile: MachineProfile::default(),
            history: History::new(),
            profile: MachineProfile::default(),
            profile_draft: ProfileDraft::from_profile(&MachineProfile::default()),
            profile_error: None,
            viewport: Viewport::default(),
            display: DisplayCache::default(),
            selection: Vec::new(),
            close_paths_dialog_open: false,
            close_paths_tolerance_mm: 1.0,
            close_paths_move_ends: false,
            auto_join_dialog_open: false,
            auto_join_tolerance_mm: 0.05,
            optimize_shapes_dialog_open: false,
            optimize_shapes_tolerance_mm: 0.05,
            rubber_band_dialog_open: false,
            rubber_band_margin_mm: 2.0,
            rubber_band_preview_path: None,
            shape_clipboard: None,
            group_imported_shapes: true,
            selected_layer: None,
            interaction: Interaction::Idle,
            canvas_tool: CanvasTool::Select,
            canvas_context_menu_point: None,
            canvas_context_menu_target: None,
            last_shape_tool: CanvasTool::Star,
            polygon_sides: 6,
            star_points: 5,
            star_ratio: 0.5,
            star_ratio2: 0.5,
            star_bulge: 0.0,
            shape_corner_radius_mm: 0.0,
            primary_shapes: std::collections::HashMap::new(),
            toolbar_origin: 0,
            lock_aspect_ratio: true,
            toolbar_scale_x_percent: 100.0,
            toolbar_scale_y_percent: 100.0,
            toolbar_selection_ids: Vec::new(),
            toolbar_text_selection_id: None,
            toolbar_base_size: None,
            text_font_family: String::from("Arial"),
            text_font_families: Vec::new(),
            text_font_filter: String::new(),
            text_font_favorites: Vec::new(),
            text_show_favorites_only: false,
            text_size_mm: 25.0,
            text_hspace_percent: 0.0,
            text_vspace_percent: 0.0,
            text_align: TextAlign::Left,
            text_align_y: TextAlignY::Middle,
            text_bold: false,
            text_italic: false,
            text_uppercase: false,
            text_right_to_left: false,
            text_auto_weld: false,
            text_variable_enabled: false,
            text_variable_value: 1,
            text_bend_degrees: 0.0,
            text_distort: false,
            text_path_data: None,
            text_editor: None,
            text_objects: std::collections::HashMap::new(),
            line_nodes: Vec::new(),
            line_auto_smooth: false,
            object_snapping_enabled: true,
            snap_distance_px: 10.0,
            grid_snapping_enabled: false,
            grid_snap_spacing_mm: 1.0,
            line_measurement: None,
            selected_node: None,
            selected_nodes: Vec::new(),
            rounding_nodes: Vec::new(),
            selected_segment: None,
            selected_segment_point: None,
            trim_preview: None,
            nudging: false,
            needs_fit: true,
            cursor_mm: None,
            show_frame_time: false,
            side_tab: SideTab::default(),
            layer_control_dialog: None,
            device: DeviceUi::default(),
            status: None,
            job: None,
            import_report: None,
            last_import_stem: None,
            job_options: JobOptions::default(),
            preview: PreviewCache::default(),
            show_preview: false,
            show_travels: true,
            modifier_offset_mm: 2.0,
            modifier_offset_direction: OffsetDirection::Outward,
            modifier_offset_corner_style: OffsetCornerStyle::Rounded,
            modifier_offset_dialog_open: false,
            modifier_offset_outer_only: false,
            modifier_offset_select_results: true,
            modifier_offset_delete_originals: false,
            modifier_offset_simplify: false,
            modifier_offset_simplify_tolerance_mm: 0.1,
            offset_preview_paths: Vec::new(),
            boolean_dialog_open: false,
            boolean_operation: BooleanOperation::Union,
            boolean_preview_enabled: false,
            boolean_preview_paths: Vec::new(),
            modifier_corner_radius_mm: 2.0,
            modifier_array_columns: 3,
            modifier_array_rows: 2,
            modifier_array_spacing_x_mm: 10.0,
            modifier_array_spacing_y_mm: 10.0,
            array_dialog_kind: None,
            array_preview_paths: Vec::new(),
            modifier_array_spacing_mode: ArraySpacingMode::EdgePadding,
            modifier_array_total_width_mm: 30.0,
            modifier_array_total_height_mm: 20.0,
            modifier_array_use_total_size: false,
            modifier_array_column_shift_mm: 0.0,
            modifier_array_row_shift_mm: 0.0,
            modifier_array_shift_half_columns: false,
            modifier_array_shift_half_rows: false,
            modifier_array_reverse_x: false,
            modifier_array_reverse_y: false,
            modifier_array_mirror_columns_x: false,
            modifier_array_mirror_columns_y: false,
            modifier_array_mirror_rows_x: false,
            modifier_array_mirror_rows_y: false,
            modifier_array_random_orientation: false,
            modifier_array_random_seed: 1,
            modifier_array_group_results: false,
            modifier_array_select_results: true,
            modifier_array_increment_variable_text: false,
            modifier_array_variable_increment: 1,
            modifier_circular_count: 6,
            modifier_circular_center_x_mm: 150.0,
            modifier_circular_center_y_mm: 100.0,
            modifier_circular_use_last_selected_center: false,
            modifier_circular_start_degrees: 0.0,
            modifier_circular_end_degrees: 360.0,
            modifier_circular_step_degrees: 60.0,
            modifier_circular_rotate_copies: true,
            copy_path_dialog_open: false,
            copy_path_preview_paths: Vec::new(),
            copy_path_spacing_mode: CopyPathSpacingMode::CopyCount,
            copy_path_count: 6,
            copy_path_spacing_mm: 20.0,
            copy_path_rotate_copies: true,
            copy_path_scale_copies: false,
            copy_path_final_scale_percent: 100.0,
            copy_path_select_results: true,
            copy_path_increment_variable_text: false,
            copy_path_variable_increment: 1,
            resize_slots_dialog_open: false,
            resize_slots_preview_paths: Vec::new(),
            resize_slots_old_mm: 3.0,
            resize_slots_new_mm: 3.0,
            resize_slots_tolerance_mm: 0.15,
            resize_slots_depth: true,
            resize_slots_width: false,
            resize_tabs_height: false,
            dock_move_as_group: false,
            dock_lock_inner_objects: false,
            dock_padding_mm: 0.0,
            nesting_dialog_open: false,
            nesting_notice: None,
            nesting_true_mode: false,
            nesting_padding_mm: 2.0,
            nesting_edge_buffer_mm: 2.0,
            nesting_lock_inner: true,
            nesting_lock_rotation: false,
            nesting_allow_multiple_pages: false,
            nesting_rotation_step_degrees: 15.0,
            nesting_optimization_seconds: 2.0,
            nesting_worker: None,
            draft_layer_color: [255, 0, 0],
        }
    }

    pub fn set_status(&mut self, level: StatusLevel, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            level,
            text: text.into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_state_is_an_empty_document_with_the_default_profile() {
        let state = AppState::new();
        assert!(state.document.layers().is_empty());
        assert!(state.document.shapes().is_empty());
        assert_eq!(state.profile, MachineProfile::default());
        assert!(state.needs_fit);
        assert_eq!(state.profile_draft.build(), Ok(state.profile.clone()));
        assert_eq!(state.side_tab, SideTab::Layers);
        assert!(state.device.connection.is_none());
        assert_eq!(state.device.baud, 115_200);
        assert!(!state.device.dtr);
        assert!(!state.history.can_undo());
        assert_eq!(state.status, None);
        assert!(state.job.is_none());
        assert_eq!(state.import_report, None);
    }

    #[test]
    fn draft_round_trips_a_valid_profile() {
        let profile = MachineProfile::new(
            Rect::new(Point::ORIGIN, Point::new(400.0, 400.0)),
            Origin::BottomLeft,
            255,
            3000.0,
            80.0,
            1.0,
        )
        .unwrap();
        let draft = ProfileDraft::from_profile(&profile);
        assert_eq!(draft.width_mm, 400.0);
        assert_eq!(draft.max_s_value, 255);
        assert_eq!(draft.build(), Ok(profile));
    }

    #[test]
    fn invalid_drafts_are_refused_by_the_core_rules() {
        let valid = ProfileDraft::from_profile(&MachineProfile::default());
        let too_much_power = ProfileDraft {
            max_power_percent: 120.0,
            ..valid.clone()
        };
        assert!(matches!(
            too_much_power.build(),
            Err(MachineError::InvalidPowerLimit(_))
        ));
        let frame_above_max = ProfileDraft {
            max_power_percent: 40.0,
            frame_power_percent: 50.0,
            ..valid.clone()
        };
        assert!(matches!(
            frame_above_max.build(),
            Err(MachineError::InvalidFramePower { .. })
        ));
        let no_area = ProfileDraft {
            width_mm: 0.0,
            ..valid
        };
        assert!(matches!(
            no_area.build(),
            Err(MachineError::InvalidWorkArea { .. })
        ));
    }
}
