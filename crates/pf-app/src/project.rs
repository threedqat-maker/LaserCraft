//! Versioned native project format and validation.

use std::path::Path;

use anyhow::{Context, bail};
use pf_core::{
    Document, EllipseShape, ImageShape, MachineProfile, Origin, Path as CorePath, Point, Rect,
    ShapeId, ShapeKind, Transform,
};
use pf_gcode::JobOptions;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::{AppState, CanvasGuide, DocumentPage, PrimaryShapeParams, TextObject};

const PROJECT_VERSION: u32 = 9;

#[derive(Debug, Serialize, Deserialize)]
struct ProjectFile {
    format: String,
    version: u32,
    document: Document,
    machine: MachineSettings,
    job_options: JobOptions,
    text_objects: Vec<TextEntry>,
    primary_shapes: Vec<PrimaryShapeEntry>,
    #[serde(default)]
    pages: Vec<DocumentPage>,
    #[serde(default)]
    active_page: usize,
    #[serde(default)]
    guides: Vec<CanvasGuide>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MachineSettings {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    origin: Origin,
    max_s_value: u32,
    max_feed_mm_min: f64,
    max_power_percent: f64,
    frame_power_percent: f64,
}

#[derive(Debug, Serialize, Deserialize)]
struct TextEntry {
    shape_id: ShapeId,
    object: TextObject,
}

#[derive(Debug, Serialize, Deserialize)]
struct PrimaryShapeEntry {
    shape_id: ShapeId,
    params: PrimaryShapeParams,
}

impl From<&MachineProfile> for MachineSettings {
    fn from(profile: &MachineProfile) -> Self {
        let area = profile.work_area();
        Self {
            min_x: area.min.x,
            min_y: area.min.y,
            max_x: area.max.x,
            max_y: area.max.y,
            origin: profile.origin(),
            max_s_value: profile.max_s_value(),
            max_feed_mm_min: profile.max_feed_mm_min(),
            max_power_percent: profile.max_power_percent(),
            frame_power_percent: profile.frame_power_percent(),
        }
    }
}

impl MachineSettings {
    fn build(self) -> anyhow::Result<MachineProfile> {
        MachineProfile::new(
            Rect::new(
                Point::new(self.min_x, self.min_y),
                Point::new(self.max_x, self.max_y),
            ),
            self.origin,
            self.max_s_value,
            self.max_feed_mm_min,
            self.max_power_percent,
            self.frame_power_percent,
        )
        .context("invalid machine profile in project")
    }
}

pub fn save(state: &AppState, path: &Path) -> anyhow::Result<()> {
    let file = ProjectFile {
        format: "LaserCraft".into(),
        version: PROJECT_VERSION,
        document: state.document.clone(),
        machine: MachineSettings::from(&state.profile),
        job_options: state.job_options.clone(),
        text_objects: state
            .text_objects
            .iter()
            .map(|(&shape_id, object)| TextEntry {
                shape_id,
                object: object.clone(),
            })
            .collect(),
        primary_shapes: state
            .primary_shapes
            .iter()
            .map(|(&shape_id, &params)| PrimaryShapeEntry { shape_id, params })
            .collect(),
        pages: {
            let mut pages = state.pages.clone();
            if pages.is_empty() {
                pages.push(DocumentPage {
                    name: "Page 1".into(),
                    document: state.document.clone(),
                    text_objects: state.text_objects.clone(),
                    primary_shapes: state.primary_shapes.clone(),
                });
            } else if let Some(page) = pages.get_mut(state.active_page) {
                page.document = state.document.clone();
                page.text_objects = state.text_objects.clone();
                page.primary_shapes = state.primary_shapes.clone();
            }
            pages
        },
        active_page: state.active_page,
        guides: state.guides.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&file).context("could not encode project")?;
    std::fs::write(path, bytes).with_context(|| format!("could not write {}", path.display()))
}

pub fn load(path: &Path) -> anyhow::Result<ProjectFileData> {
    let bytes =
        std::fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let mut value: Value =
        serde_json::from_slice(&bytes).context("project file is not valid JSON")?;
    let format = value
        .get("format")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("project file has no format identifier"))?;
    if format != "LaserCraft" {
        bail!("this file is not a LaserCraft project");
    }
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow::anyhow!("project file has no valid version"))?;
    match version {
        1 => {
            migrate_v1_to_v2(&mut value)?;
            migrate_v2_to_v3(&mut value)?;
            migrate_v3_to_v4(&mut value)?;
            migrate_v4_to_v5(&mut value)?;
            migrate_v5_to_v6(&mut value)?;
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        2 => {
            migrate_v2_to_v3(&mut value)?;
            migrate_v3_to_v4(&mut value)?;
            migrate_v4_to_v5(&mut value)?;
            migrate_v5_to_v6(&mut value)?;
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        3 => {
            migrate_v3_to_v4(&mut value)?;
            migrate_v4_to_v5(&mut value)?;
            migrate_v5_to_v6(&mut value)?;
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        4 => {
            migrate_v4_to_v5(&mut value)?;
            migrate_v5_to_v6(&mut value)?;
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        5 => {
            migrate_v5_to_v6(&mut value)?;
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        6 => {
            migrate_v6_to_v7(&mut value)?;
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        7 => {
            migrate_v7_to_v8(&mut value)?;
            migrate_v8_to_v9(&mut value)?;
        }
        8 => migrate_v8_to_v9(&mut value)?,
        version if version == u64::from(PROJECT_VERSION) => {}
        version => bail!("project version {version} is not supported by this app"),
    }
    let mut file: ProjectFile =
        serde_json::from_value(value).context("project file contents are invalid")?;
    file.document.normalize_draw_order();
    file.document
        .validate()
        .map_err(|error| anyhow::anyhow!("invalid document: {error}"))?;
    validate_geometry(&file.document)?;
    for page in &mut file.pages {
        page.document.normalize_draw_order();
        page.document.validate().map_err(|error| {
            anyhow::anyhow!("invalid document on page '{}': {error}", page.name)
        })?;
        validate_geometry(&page.document)
            .with_context(|| format!("invalid geometry on page '{}':", page.name))?;
    }
    let profile = file.machine.build()?;
    for entry in &file.text_objects {
        if file.document.shape(entry.shape_id).is_none() {
            bail!("text metadata refers to a missing shape");
        }
    }
    for entry in &file.primary_shapes {
        if file.document.shape(entry.shape_id).is_none() {
            bail!("shape metadata refers to a missing shape");
        }
    }
    let mut pages = file.pages;
    if pages.is_empty() {
        pages.push(DocumentPage {
            name: "Page 1".into(),
            document: file.document.clone(),
            text_objects: file
                .text_objects
                .iter()
                .map(|entry| (entry.shape_id, entry.object.clone()))
                .collect(),
            primary_shapes: file
                .primary_shapes
                .iter()
                .map(|entry| (entry.shape_id, entry.params))
                .collect(),
        });
    }
    let active_page = file.active_page.min(pages.len() - 1);
    Ok(ProjectFileData {
        document: file.document,
        profile,
        job_options: file.job_options,
        text_objects: file
            .text_objects
            .into_iter()
            .map(|entry| (entry.shape_id, entry.object))
            .collect(),
        primary_shapes: file
            .primary_shapes
            .into_iter()
            .map(|entry| (entry.shape_id, entry.params))
            .collect(),
        pages,
        active_page,
        guides: file.guides,
    })
}

pub struct ProjectFileData {
    pub document: Document,
    pub profile: MachineProfile,
    pub job_options: JobOptions,
    pub text_objects: std::collections::HashMap<ShapeId, TextObject>,
    pub primary_shapes: std::collections::HashMap<ShapeId, PrimaryShapeParams>,
    pub pages: Vec<DocumentPage>,
    pub active_page: usize,
    pub guides: Vec<CanvasGuide>,
}

fn validate_geometry(document: &Document) -> anyhow::Result<()> {
    for shape in document.shapes() {
        let Transform { a, b, c, d, e, f } = shape.transform;
        if [a, b, c, d, e, f].iter().any(|value| !value.is_finite()) {
            bail!("shape has a non-finite transform");
        }
        match &shape.kind {
            ShapeKind::Rect(rect) => {
                pf_core::RectShape::new(rect.width(), rect.height(), rect.corner_radius())
                    .context("invalid rectangle geometry")?;
            }
            ShapeKind::Ellipse(ellipse) => {
                EllipseShape::new(ellipse.rx(), ellipse.ry())
                    .context("invalid ellipse geometry")?;
            }
            ShapeKind::Polygon(polygon) => {
                pf_core::PolygonShape::new(polygon.points().to_vec(), polygon.is_closed())
                    .context("invalid polygon geometry")?;
            }
            ShapeKind::Path(path) => validate_path(path)?,
            ShapeKind::Image(image) => {
                ImageShape::new(
                    image.encoded().to_vec(),
                    image.width_px(),
                    image.height_px(),
                    image.width_mm(),
                    image.height_mm(),
                )
                .context("invalid raster image metadata")?;
                let decoded =
                    pf_io::inspect_raster(image.encoded()).context("invalid raster image data")?;
                if decoded.width_px != image.width_px() || decoded.height_px != image.height_px() {
                    bail!("raster image dimensions do not match its stored metadata");
                }
            }
        }
    }
    Ok(())
}

fn migrate_v1_to_v2(value: &mut Value) -> anyhow::Result<()> {
    let default_settings = serde_json::to_value(pf_core::RasterSettings::default())
        .context("could not construct raster defaults for project migration")?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_images(root.get_mut("document"), &default_settings)?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_images(page.get_mut("document"), &default_settings)?;
        }
    }
    root.insert("version".into(), json!(2));
    Ok(())
}

fn migrate_v2_to_v3(value: &mut Value) -> anyhow::Result<()> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_layer_image_settings(root.get_mut("document"))?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_layer_image_settings(page.get_mut("document"))?;
        }
    }
    root.insert("version".into(), json!(3));
    Ok(())
}

fn migrate_v3_to_v4(value: &mut Value) -> anyhow::Result<()> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_overscan(root.get_mut("document"))?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_overscan(page.get_mut("document"))?;
        }
    }
    root.insert("version".into(), json!(4));
    Ok(())
}

fn migrate_v4_to_v5(value: &mut Value) -> anyhow::Result<()> {
    let default_settings = serde_json::to_value(pf_core::FillSettings::default())
        .context("could not construct vector-fill defaults for project migration")?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_fill_settings(root.get_mut("document"), &default_settings)?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_fill_settings(page.get_mut("document"), &default_settings)?;
        }
    }
    root.insert("version".into(), json!(5));
    Ok(())
}

fn migrate_v5_to_v6(value: &mut Value) -> anyhow::Result<()> {
    let default_rule = serde_json::to_value(pf_core::FillRule::default())
        .context("could not construct vector-fill rule default for project migration")?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_fill_rule(root.get_mut("document"), &default_rule)?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_fill_rule(page.get_mut("document"), &default_rule)?;
        }
    }
    root.insert("version".into(), json!(6));
    Ok(())
}

fn migrate_v6_to_v7(value: &mut Value) -> anyhow::Result<()> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_kerf_offset(root.get_mut("document"))?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_kerf_offset(page.get_mut("document"))?;
        }
    }
    root.insert("version".into(), json!(7));
    Ok(())
}

fn migrate_v7_to_v8(value: &mut Value) -> anyhow::Result<()> {
    let default_grouping = serde_json::to_value(pf_core::VectorFillGrouping::default())
        .context("could not construct vector-fill grouping default for project migration")?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_fill_grouping(root.get_mut("document"), &default_grouping)?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_fill_grouping(page.get_mut("document"), &default_grouping)?;
        }
    }
    root.insert("version".into(), json!(8));
    Ok(())
}

fn migrate_document_fill_grouping(
    document: Option<&mut Value>,
    default_grouping: &Value,
) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        if let Some(fill_settings) = layer
            .as_object_mut()
            .and_then(|object| object.get_mut("fill_settings"))
            .and_then(Value::as_object_mut)
        {
            fill_settings
                .entry("grouping")
                .or_insert_with(|| default_grouping.clone());
        }
    }
    Ok(())
}

fn migrate_v8_to_v9(value: &mut Value) -> anyhow::Result<()> {
    let default_tabs = serde_json::to_value(pf_core::TabSettings::default())
        .context("could not construct cut-tab defaults for project migration")?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("project root must be an object"))?;
    migrate_document_tabs(root.get_mut("document"), &default_tabs)?;
    if let Some(pages) = root.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages {
            migrate_document_tabs(page.get_mut("document"), &default_tabs)?;
        }
    }
    root.insert("version".into(), json!(PROJECT_VERSION));
    Ok(())
}

fn migrate_document_tabs(document: Option<&mut Value>, default_tabs: &Value) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        if let Some(object) = layer.as_object_mut() {
            object
                .entry("tab_settings")
                .or_insert_with(|| default_tabs.clone());
        }
    }
    Ok(())
}

fn migrate_document_kerf_offset(document: Option<&mut Value>) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        if let Some(object) = layer.as_object_mut() {
            object.entry("kerf_offset_mm").or_insert(json!(0.0));
        }
    }
    Ok(())
}

fn migrate_document_fill_rule(
    document: Option<&mut Value>,
    default_rule: &Value,
) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        if let Some(fill_settings) = layer
            .as_object_mut()
            .and_then(|object| object.get_mut("fill_settings"))
            .and_then(Value::as_object_mut)
        {
            fill_settings
                .entry("rule")
                .or_insert_with(|| default_rule.clone());
        }
    }
    Ok(())
}

fn migrate_document_fill_settings(
    document: Option<&mut Value>,
    default_settings: &Value,
) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        if let Some(object) = layer.as_object_mut() {
            object
                .entry("fill_settings")
                .or_insert_with(|| default_settings.clone());
        }
    }
    Ok(())
}

fn migrate_document_overscan(document: Option<&mut Value>) -> anyhow::Result<()> {
    let Some(layers) = document
        .and_then(|document| document.get_mut("layers"))
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for layer in layers {
        let Some(object) = layer.as_object_mut() else {
            continue;
        };
        let speed = object
            .get("speed_mm_min")
            .and_then(Value::as_f64)
            .unwrap_or(1000.0);
        let Some(settings) = object
            .get_mut("image_settings")
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        let Some(overscan_mm) = settings
            .remove("overscan_mm")
            .and_then(|value| value.as_f64())
        else {
            continue;
        };
        let percent = if speed > 0.0 {
            overscan_mm * 6000.0 / speed
        } else {
            0.0
        };
        settings.insert("overscan_percent".into(), json!(percent.clamp(0.0, 50.0)));
    }
    Ok(())
}

fn migrate_document_layer_image_settings(document: Option<&mut Value>) -> anyhow::Result<()> {
    let Some(document) = document else {
        return Ok(());
    };
    let Some(object) = document.as_object_mut() else {
        bail!("project document must be an object");
    };
    let mut settings_by_layer = std::collections::HashMap::new();
    if let Some(shapes) = object.get("shapes").and_then(Value::as_array) {
        for shape in shapes {
            let Some(layer_id) = shape.get("layer_id").cloned() else {
                continue;
            };
            let Some(settings) = shape
                .get("kind")
                .and_then(|kind| kind.get("Image"))
                .and_then(|image| image.get("raster_settings"))
            else {
                continue;
            };
            settings_by_layer
                .entry(layer_id.to_string())
                .or_insert_with(|| settings.clone());
        }
    }
    if let Some(layers) = object.get_mut("layers").and_then(Value::as_array_mut) {
        for layer in layers {
            let Some(layer_object) = layer.as_object_mut() else {
                continue;
            };
            let key = layer_object
                .get("id")
                .map(ToString::to_string)
                .unwrap_or_default();
            let settings = settings_by_layer
                .get(&key)
                .cloned()
                .unwrap_or(serde_json::to_value(pf_core::RasterSettings::default())?);
            layer_object.entry("image_settings").or_insert(settings);
        }
    }
    Ok(())
}

fn migrate_document_images(document: Option<&mut Value>, defaults: &Value) -> anyhow::Result<()> {
    let Some(document) = document else {
        return Ok(());
    };
    let Some(shapes) = document.get_mut("shapes").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for shape in shapes {
        let Some(image) = shape
            .get_mut("kind")
            .and_then(|kind| kind.get_mut("Image"))
            .and_then(Value::as_object_mut)
        else {
            continue;
        };
        image
            .entry("raster_settings")
            .or_insert_with(|| defaults.clone());
    }
    Ok(())
}

fn validate_path(path: &CorePath) -> anyhow::Result<()> {
    for subpath in path.subpaths() {
        pf_core::SubPath::new(subpath.segments().to_vec(), subpath.is_closed())
            .context("invalid path geometry")?;
    }
    Ok(())
}
