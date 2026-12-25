//! Results kept between frames: flattened shape outlines, so the canvas only
//! maps points to the screen, and the job preview and frame G-code, so
//! toolpaths are planned once per change instead of once per frame.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use pf_core::{
    Document, GrayImage, MachineProfile, Path, Polyline, Rect, ShapeId, ShapeKind, flatten_path,
    prepare_for_engraving,
};
use pf_gcode::{DEFAULT_FLATTEN_TOLERANCE, GcodeError, JobOptions, JobPreview, RasterScan};

/// Same tolerance as the G-code output, so the canvas shows what gets cut.
const DISPLAY_TOLERANCE_MM: f64 = DEFAULT_FLATTEN_TOLERANCE;

#[derive(Debug, Clone, PartialEq)]
pub struct CachedShape {
    pub id: ShapeId,
    pub color: [u8; 3],
    pub path: Path,               // world-coordinate geometry, retained for snapping
    pub polylines: Vec<Polyline>, // mm, world coordinates
    pub bounds: Rect,
}

#[derive(Debug, Default)]
pub struct DisplayCache {
    revision: Option<u64>,
    shapes: Vec<CachedShape>,
}

impl DisplayCache {
    /// Rebuilds the cache when `revision` differs from the one it was built for.
    pub fn sync(&mut self, doc: &Document, revision: u64) {
        if self.revision == Some(revision) {
            return;
        }
        self.shapes = build(doc);
        self.revision = Some(revision);
    }

    pub fn shapes(&self) -> &[CachedShape] {
        &self.shapes
    }
}

/// The job preview for one document revision, machine profile and job
/// options. It runs the same planning as G-code generation.
#[derive(Debug, Default)]
pub struct PreviewCache {
    key: Option<(u64, MachineProfile, JobOptions)>,
    result: Option<Result<JobPreview, GcodeError>>,
    raster_cache: HashMap<ShapeId, CachedRaster>,
}

impl PreviewCache {
    pub fn sync(
        &mut self,
        doc: &Document,
        revision: u64,
        profile: &MachineProfile,
        options: &JobOptions,
    ) {
        let key = (revision, profile.clone(), options.clone());
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.result = Some(
            prepare_rasters_cached(doc, revision, &mut self.raster_cache)
                .map_err(GcodeError::RasterProcessing)
                .and_then(|prepared| {
                    let scans = raster_scan_refs(&prepared, options.origin);
                    let toolpaths = match pf_gcode::prepare_job(doc, profile, options) {
                        Ok(toolpaths) => toolpaths,
                        Err(GcodeError::NothingToOutput) if !scans.is_empty() => Vec::new(),
                        Err(error) => return Err(error),
                    };
                    for scan in &scans {
                        pf_gcode::validate_raster_scan(scan, profile)?;
                    }
                    Ok(pf_gcode::preview_with_rasters(&toolpaths, &scans, profile))
                }),
        );
        self.key = Some(key);
    }

    /// `None` until the first `sync`.
    pub fn result(&self) -> Option<&Result<JobPreview, GcodeError>> {
        self.result.as_ref()
    }
}

/// What a `GcodeCache` holds: the job, or its frame at a laser power.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GcodeTarget {
    Job,
    Frame { power_percent: f64 },
}

struct PreparedRaster {
    layer_id: pf_core::LayerId,
    layer_name: String,
    image: Arc<GrayImage>,
    bounds: Rect,
    speed_mm_min: f64,
    power_percent: f64,
    passes: u32,
    power_mode: pf_core::PowerMode,
    bidirectional: bool,
    overscan_mm: f64,
    scan_angle_deg: f64,
    ramp_length_mm: f64,
    fill_grouping: pf_core::FillGrouping,
    dot_width_correction_mm: f64,
    skip_blank_runs: bool,
}

#[derive(Debug, Clone)]
struct CachedRaster {
    key: u64,
    image: Arc<GrayImage>,
}

/// G-code for one document revision, profile, job options and target, as
/// lines ready to stream, or why there is none.
#[derive(Debug, Default)]
pub struct GcodeCache {
    key: Option<(u64, MachineProfile, JobOptions, Option<u64>)>,
    result: Option<Result<Vec<String>, String>>,
    builds: u32,
    raster_cache: HashMap<ShapeId, CachedRaster>,
}

impl GcodeCache {
    pub fn sync(
        &mut self,
        doc: &Document,
        revision: u64,
        profile: &MachineProfile,
        options: &JobOptions,
        target: GcodeTarget,
    ) {
        let power_bits = match target {
            GcodeTarget::Job => None,
            GcodeTarget::Frame { power_percent } => Some(power_percent.to_bits()),
        };
        let key = (revision, profile.clone(), options.clone(), power_bits);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        let gcode = match target {
            GcodeTarget::Job => generate_document_gcode_cached(
                doc,
                profile,
                options,
                revision,
                &mut self.raster_cache,
            ),
            GcodeTarget::Frame { power_percent } => generate_frame_gcode_cached(
                doc,
                profile,
                options,
                power_percent,
                revision,
                &mut self.raster_cache,
            ),
        };
        self.result = Some(gcode.map(|gcode| gcode.lines().map(str::to_owned).collect()));
        self.key = Some(key);
        self.builds += 1;
    }

    /// `None` until the first `sync`.
    pub fn result(&self) -> Option<&Result<Vec<String>, String>> {
        self.result.as_ref()
    }

    /// How many times the G-code was generated, for tests.
    #[cfg(test)]
    pub fn builds(&self) -> u32 {
        self.builds
    }
}

pub fn generate_document_gcode(
    doc: &Document,
    profile: &MachineProfile,
    options: &JobOptions,
) -> Result<String, String> {
    generate_document_gcode_cached(doc, profile, options, 0, &mut HashMap::new())
}

fn generate_document_gcode_cached(
    doc: &Document,
    profile: &MachineProfile,
    options: &JobOptions,
    revision: u64,
    cache: &mut HashMap<ShapeId, CachedRaster>,
) -> Result<String, String> {
    let prepared = prepare_rasters_cached(doc, revision, cache)?;
    let scans = raster_scan_refs(&prepared, options.origin);
    pf_gcode::generate_with_rasters(doc, profile, options, &scans)
        .map_err(|error| crate::panels::preview::describe_gcode_error(&error, doc))
}

fn generate_frame_gcode_cached(
    doc: &Document,
    profile: &MachineProfile,
    options: &JobOptions,
    power_percent: f64,
    revision: u64,
    cache: &mut HashMap<ShapeId, CachedRaster>,
) -> Result<String, String> {
    let prepared = prepare_rasters_cached(doc, revision, cache)?;
    let scans = raster_scan_refs(&prepared, options.origin);
    pf_gcode::generate_frame_with_rasters(doc, profile, options, power_percent, &scans)
        .map_err(|error| crate::panels::preview::describe_gcode_error(&error, doc))
}

fn raster_scan_refs(
    prepared: &[PreparedRaster],
    origin: pf_gcode::JobOrigin,
) -> Vec<RasterScan<'_>> {
    prepared
        .iter()
        .map(|raster| RasterScan {
            layer_id: raster.layer_id,
            layer_name: &raster.layer_name,
            image: raster.image.as_ref(),
            bounds: raster.bounds,
            speed_mm_min: raster.speed_mm_min,
            power_percent: raster.power_percent,
            passes: raster.passes,
            power_mode: raster.power_mode,
            bidirectional: raster.bidirectional,
            overscan_mm: raster.overscan_mm,
            scan_angle_deg: raster.scan_angle_deg,
            ramp_length_mm: raster.ramp_length_mm,
            fill_grouping: raster.fill_grouping,
            dot_width_correction_mm: raster.dot_width_correction_mm,
            skip_blank_runs: raster.skip_blank_runs,
            job_origin: origin,
        })
        .collect()
}

fn prepare_rasters_cached(
    doc: &Document,
    revision: u64,
    cache: &mut HashMap<ShapeId, CachedRaster>,
) -> Result<Vec<PreparedRaster>, String> {
    let mut prepared = Vec::new();
    for shape in doc.shapes() {
        let ShapeKind::Image(image) = &shape.kind else {
            continue;
        };
        let Some(layer) = doc.layer(shape.layer_id) else {
            continue;
        };
        if layer.mode != pf_core::LayerMode::Image || !layer.output_enabled || layer.passes == 0 {
            continue;
        }
        let transform = shape.transform;
        let epsilon = 1e-9;
        if transform.b.abs() > epsilon || transform.c.abs() > epsilon {
            return Err(format!(
                "Image on layer '{}' is rotated or skewed. Raster output currently supports horizontal and vertical flips, but not rotation.",
                layer.name
            ));
        }
        let bounds = shape
            .bounds()
            .ok_or_else(|| format!("Image on layer '{}' has no valid bounds", layer.name))?;
        let mut settings = layer.image_settings;
        settings.brightness = (settings.brightness + image.brightness()).clamp(-1.0, 1.0);
        settings.contrast = (settings.contrast + image.contrast()).clamp(-100.0, 100.0);
        settings.gamma = (settings.gamma * image.gamma()).clamp(0.1, 4.0);
        let raster_key = raster_processing_key(image, settings, bounds, transform, revision);
        let processed = if let Some(cached) = cache
            .get(&shape.id)
            .filter(|cached| cached.key == raster_key)
        {
            Arc::clone(&cached.image)
        } else {
            let mut source = pf_io::decode_raster_grayscale(image.encoded()).map_err(|error| {
                format!("Could not decode image on layer '{}': {error}", layer.name)
            })?;
            if transform.a < 0.0 || transform.d < 0.0 {
                source = flip_gray_image(source, transform.a < 0.0, transform.d < 0.0)
                    .map_err(|error| error.to_string())?;
            }
            let processed =
                prepare_for_engraving(&source, bounds.width(), bounds.height(), settings).map_err(
                    |error| format!("Invalid raster settings on layer '{}': {error}", layer.name),
                )?;
            let processed =
                apply_raster_masks(processed, image, bounds, settings.scan_angle_deg, doc)?;
            cache.insert(
                shape.id,
                CachedRaster {
                    key: raster_key,
                    image: Arc::new(processed.clone()),
                },
            );
            Arc::new(processed)
        };
        prepared.push(PreparedRaster {
            layer_id: layer.id,
            layer_name: layer.name.clone(),
            image: processed,
            bounds,
            speed_mm_min: layer.speed_mm_min,
            power_percent: layer.power_percent,
            passes: layer.passes,
            power_mode: layer.power_mode,
            bidirectional: settings.bidirectional,
            overscan_mm: layer.speed_mm_min / 60.0 * settings.overscan_percent / 100.0,
            scan_angle_deg: settings.scan_angle_deg,
            ramp_length_mm: if settings.dither == pf_core::DitherMode::Threshold {
                settings.ramp_length_mm
            } else {
                0.0
            },
            fill_grouping: settings.fill_grouping,
            dot_width_correction_mm: settings.dot_width_correction_mm,
            skip_blank_runs: settings.skip_blank_runs,
        });
    }
    cache.retain(|id, _| {
        doc.shape(*id).is_some_and(|shape| {
            doc.layer(shape.layer_id).is_some_and(|layer| {
                layer.mode == pf_core::LayerMode::Image
                    && layer.output_enabled
                    && layer.passes > 0
                    && matches!(shape.kind, ShapeKind::Image(_))
            })
        })
    });
    Ok(prepared)
}

/// Processing pixels is expensive; moving an unmasked image changes only its
/// scan coordinates. Include every input that can change those pixels, while
/// excluding translation and unrelated document edits for unmasked images.
fn raster_processing_key(
    image: &pf_core::ImageShape,
    settings: pf_core::RasterSettings,
    bounds: Rect,
    transform: pf_core::Transform,
    revision: u64,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    image.render_generation().hash(&mut hasher);
    image.width_px().hash(&mut hasher);
    image.height_px().hash(&mut hasher);
    bounds.width().to_bits().hash(&mut hasher);
    bounds.height().to_bits().hash(&mut hasher);
    (transform.a < 0.0).hash(&mut hasher);
    (transform.d < 0.0).hash(&mut hasher);
    settings.brightness.to_bits().hash(&mut hasher);
    settings.contrast.to_bits().hash(&mut hasher);
    settings.gamma.to_bits().hash(&mut hasher);
    settings.enhance_radius.to_bits().hash(&mut hasher);
    settings.enhance_amount.to_bits().hash(&mut hasher);
    settings.invert.hash(&mut hasher);
    settings.interval_mm.to_bits().hash(&mut hasher);
    settings.scan_angle_deg.to_bits().hash(&mut hasher);
    settings.pass_through.hash(&mut hasher);
    settings.cells_per_inch.to_bits().hash(&mut hasher);
    settings.halftone_angle_deg.to_bits().hash(&mut hasher);
    settings.dot_width_correction_mm.to_bits().hash(&mut hasher);
    (settings.dither as u8).hash(&mut hasher);
    settings.threshold.hash(&mut hasher);
    image.brightness().to_bits().hash(&mut hasher);
    image.contrast().to_bits().hash(&mut hasher);
    image.gamma().to_bits().hash(&mut hasher);
    image.mask_shape_ids().hash(&mut hasher);
    if !image.mask_shape_ids().is_empty() {
        // Masks depend on world-space object geometry and position.
        revision.hash(&mut hasher);
        transform.a.to_bits().hash(&mut hasher);
        transform.b.to_bits().hash(&mut hasher);
        transform.c.to_bits().hash(&mut hasher);
        transform.d.to_bits().hash(&mut hasher);
        transform.e.to_bits().hash(&mut hasher);
        transform.f.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn flip_gray_image(
    image: GrayImage,
    horizontal: bool,
    vertical: bool,
) -> Result<GrayImage, pf_core::RasterError> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let mut pixels = vec![0; width * height];
    for y in 0..height {
        for x in 0..width {
            let source_x = if horizontal { width - 1 - x } else { x };
            let source_y = if vertical { height - 1 - y } else { y };
            pixels[y * width + x] = image.pixels()[source_y * width + source_x];
        }
    }
    GrayImage::new(width as u32, height as u32, pixels)
}

fn apply_raster_masks(
    mut image: GrayImage,
    source: &pf_core::ImageShape,
    bounds: Rect,
    scan_angle_deg: f64,
    doc: &Document,
) -> Result<GrayImage, String> {
    if source.mask_shape_ids().is_empty() {
        return Ok(image);
    }
    let masks: Vec<_> = source
        .mask_shape_ids()
        .iter()
        .filter_map(|id| doc.shape(*id))
        .map(|shape| flatten_path(&shape.world_path(), 0.2).map_err(|error| error.to_string()))
        .collect::<Result<_, _>>()?;
    if masks.is_empty() {
        return Ok(image);
    }
    let width = image.width() as usize;
    let height = image.height() as usize;
    let pixels = image.pixels().to_vec();
    let angle = scan_angle_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let plane_width = bounds.width() * cos.abs() + bounds.height() * sin.abs();
    let plane_height = bounds.width() * sin.abs() + bounds.height() * cos.abs();
    let center = pf_core::Point::new(
        (bounds.min.x + bounds.max.x) * 0.5,
        (bounds.min.y + bounds.max.y) * 0.5,
    );
    let output = (0..height)
        .flat_map(|y| {
            let masks = &masks;
            let pixels = &pixels;
            (0..width).map(move |x| {
                let u = (x as f64 + 0.5) * plane_width / width as f64 - plane_width * 0.5;
                let v = plane_height * 0.5 - (y as f64 + 0.5) * plane_height / height as f64;
                let world =
                    pf_core::Point::new(center.x + cos * u - sin * v, center.y + sin * u + cos * v);
                if masks.iter().any(|paths| point_in_mask(world, paths)) {
                    pixels[y * width + x]
                } else {
                    255
                }
            })
        })
        .collect();
    image =
        GrayImage::new(width as u32, height as u32, output).map_err(|error| error.to_string())?;
    Ok(image)
}

fn point_in_mask(point: pf_core::Point, paths: &[Polyline]) -> bool {
    paths.iter().any(|path| {
        if !path.closed || path.points.len() < 3 {
            return false;
        }
        let mut inside = false;
        let mut previous = path.points[path.points.len() - 1];
        for current in &path.points {
            if (current.y > point.y) != (previous.y > point.y)
                && point.x
                    < (previous.x - current.x) * (point.y - current.y) / (previous.y - current.y)
                        + current.x
            {
                inside = !inside;
            }
            previous = *current;
        }
        inside
    })
}

fn build(doc: &Document) -> Vec<CachedShape> {
    let mut by_id: std::collections::HashMap<_, _> =
        doc.shapes().iter().map(|shape| (shape.id, shape)).collect();
    let mut ordered = Vec::with_capacity(by_id.len());
    for id in doc.draw_order() {
        if let Some(shape) = by_id.remove(id) {
            ordered.push(shape);
        }
    }
    ordered.extend(by_id.into_values());
    ordered
        .into_iter()
        .filter_map(|shape| {
            let color = doc.layer(shape.layer_id)?.color;
            let path = shape.world_path();
            // Only an invalid tolerance fails, and ours is a valid constant.
            let polylines = flatten_path(&path, DISPLAY_TOLERANCE_MM).ok()?;
            let bounds =
                Rect::from_points(polylines.iter().flat_map(|p| p.points.iter().copied()))?;
            Some(CachedShape {
                id: shape.id,
                color,
                path,
                polylines,
                bounds,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_core::{EPS, Path, Point, RectShape, ShapeKind, Transform};

    fn doc_with_rect() -> Document {
        let mut doc = Document::new();
        let layer = doc.add_layer("Cut", [255, 0, 0]).unwrap();
        let rect = ShapeKind::Rect(RectShape::new(10.0, 5.0, 0.0).unwrap());
        doc.add_shape(rect, Transform::translate(20.0, 30.0), layer)
            .unwrap();
        doc.add_shape(
            ShapeKind::Path(Path::default()),
            Transform::identity(),
            layer,
        )
        .unwrap();
        doc
    }

    #[test]
    fn caches_world_outlines_with_layer_color_and_skips_empty_shapes() {
        let mut cache = DisplayCache::default();
        cache.sync(&doc_with_rect(), 0);
        assert_eq!(cache.shapes().len(), 1);
        let shape = &cache.shapes()[0];
        assert_eq!(shape.color, [255, 0, 0]);
        assert_eq!(shape.polylines.len(), 1);
        assert!(shape.polylines[0].closed);
        let expected = Rect::new(Point::new(20.0, 30.0), Point::new(30.0, 35.0));
        assert!(shape.bounds.approx_eq(&expected, EPS));
    }

    #[test]
    fn rebuilds_only_when_the_revision_changes() {
        let mut cache = DisplayCache::default();
        cache.sync(&doc_with_rect(), 1);
        cache.sync(&Document::new(), 1);
        assert_eq!(cache.shapes().len(), 1);
        cache.sync(&Document::new(), 2);
        assert!(cache.shapes().is_empty());
    }

    #[test]
    fn preview_is_planned_once_per_change() {
        let doc = doc_with_rect();
        let profile = MachineProfile::default();
        let options = JobOptions::default();
        let mut cache = PreviewCache::default();
        assert!(cache.result().is_none());

        cache.sync(&doc, 1, &profile, &options);
        let first = cache.result().unwrap().as_ref().unwrap().clone();
        assert_eq!(first.cuts.len(), 1);

        // Same key: the cached result stays, even for another document.
        cache.sync(&Document::new(), 1, &profile, &options);
        assert!(cache.result().unwrap().is_ok());

        // A new revision replans.
        cache.sync(&Document::new(), 2, &profile, &options);
        assert_eq!(cache.result().unwrap(), &Err(GcodeError::NothingToOutput));

        // So does a changed option.
        let shifted = JobOptions {
            origin: pf_gcode::JobOrigin::UserOrigin(Point::new(25.0, 0.0)),
            ..JobOptions::default()
        };
        cache.sync(&doc, 2, &profile, &shifted);
        assert!(matches!(
            cache.result().unwrap(),
            Err(GcodeError::OutOfBounds { .. })
        ));
    }
}
