use geo::algorithm::bool_ops::{BooleanOps, FillRule as GeoFillRule, OpType};
use geo::{Buffer, Contains, Coord, LineString, MultiPolygon, Polygon};
use pf_core::{
    Document, GeometryError, LayerId, LayerMode, Point, PowerMode, ShapeKind, TabSettings,
    flatten_path, hatch_contours,
};

/// One continuous laser-on polyline with the settings of its layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Toolpath {
    pub layer_id: LayerId,
    /// mm. For a closed toolpath the last point repeats the first.
    pub points: Vec<Point>,
    pub closed: bool,
    pub speed: f64, // mm/min
    pub power: f64, // % of the machine maximum
    pub passes: u32,
    pub power_mode: PowerMode,
    pub tabs: TabSettings,
}

impl Toolpath {
    pub fn length(&self) -> f64 {
        self.points.windows(2).map(|w| w[0].distance(w[1])).sum()
    }
}

/// Toolpaths for enabled Line and Fill layers, grouped by layer in cut order.
pub fn plan_toolpaths(doc: &Document, tolerance: f64) -> Result<Vec<Toolpath>, GeometryError> {
    let mut toolpaths = Vec::new();
    for layer in doc.layers() {
        if !matches!(layer.mode, LayerMode::Line | LayerMode::Fill)
            || !layer.output_enabled
            || layer.passes == 0
        {
            continue;
        }
        if layer.mode == LayerMode::Fill {
            for shape_ids in doc.fill_shape_groups(layer.id, layer.fill_settings.grouping) {
                let mut contours = Vec::new();
                for shape_id in shape_ids {
                    let Some(shape) = doc.shape(shape_id) else {
                        continue;
                    };
                    if matches!(shape.kind, ShapeKind::Image(_)) {
                        continue;
                    }
                    contours.extend(flatten_path(&shape.world_path(), tolerance)?);
                }
                for hatch in hatch_contours(&contours, layer.fill_settings)? {
                    if hatch.points.len() < 2 {
                        continue;
                    }
                    toolpaths.push(Toolpath {
                        layer_id: layer.id,
                        points: hatch.points,
                        closed: false,
                        speed: layer.speed_mm_min,
                        power: layer.power_percent,
                        passes: layer.passes,
                        power_mode: layer.power_mode,
                        tabs: TabSettings::default(),
                    });
                }
            }
            continue;
        }
        let shapes: Vec<_> = doc
            .shapes_in_layer(layer.id)
            .filter(|shape| !matches!(shape.kind, ShapeKind::Image(_)))
            .map(|shape| flatten_path(&shape.world_path(), tolerance))
            .collect::<Result<_, _>>()?;
        let regions: Vec<_> = shapes
            .iter()
            .map(|paths| closed_contours_region(paths))
            .collect();
        for (index, mut paths) in shapes.into_iter().enumerate() {
            if layer.kerf_offset_mm != 0.0 {
                let nesting_depth = regions
                    .iter()
                    .enumerate()
                    .filter(|(other_index, other)| {
                        *other_index != index
                            && !regions[index].0.is_empty()
                            && other.contains(&regions[index])
                    })
                    .count();
                let distance = if nesting_depth % 2 == 1 {
                    -layer.kerf_offset_mm
                } else {
                    layer.kerf_offset_mm
                };
                paths = offset_closed_contours(&paths, distance);
            }
            for polyline in paths {
                if polyline.points.len() < 2 {
                    continue;
                }
                toolpaths.push(Toolpath {
                    layer_id: layer.id,
                    points: polyline.points,
                    closed: polyline.closed,
                    speed: layer.speed_mm_min,
                    power: layer.power_percent,
                    passes: layer.passes,
                    power_mode: layer.power_mode,
                    tabs: layer.tab_settings,
                });
            }
        }
    }
    Ok(toolpaths)
}

fn closed_contours_region(paths: &[pf_core::Polyline]) -> MultiPolygon<f64> {
    let polygons = paths
        .iter()
        .filter(|path| path.closed && path.points.len() >= 4)
        .map(|path| {
            Polygon::new(
                LineString::new(
                    path.points
                        .iter()
                        .map(|point| Coord {
                            x: point.x,
                            y: point.y,
                        })
                        .collect(),
                ),
                Vec::new(),
            )
        })
        .collect();
    MultiPolygon(polygons).boolean_op_with_fill_rule(
        &MultiPolygon(Vec::new()),
        OpType::Union,
        GeoFillRule::EvenOdd,
    )
}

fn offset_closed_contours(paths: &[pf_core::Polyline], distance: f64) -> Vec<pf_core::Polyline> {
    let closed: Vec<_> = paths.iter().filter(|path| path.closed).cloned().collect();
    let open: Vec<_> = paths.iter().filter(|path| !path.closed).cloned().collect();
    if closed.is_empty() {
        return open;
    }
    let region = closed_contours_region(&closed).buffer(distance);
    let mut output = open;
    for polygon in &region.0 {
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors()) {
            let points: Vec<Point> = ring
                .coords()
                .map(|coord| Point::new(coord.x, coord.y))
                .collect();
            if points.len() >= 4 {
                output.push(pf_core::Polyline {
                    points,
                    closed: true,
                });
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_core::{EPS, PolygonShape, RectShape, ShapeKind, Transform, approx_eq};

    fn rect(w: f64, h: f64) -> ShapeKind {
        ShapeKind::Rect(RectShape::new(w, h, 0.0).unwrap())
    }

    #[test]
    fn rectangle_becomes_one_closed_toolpath_with_layer_settings() {
        let mut doc = Document::new();
        let layer = doc.add_layer("Cut", [255, 0, 0]).unwrap();
        doc.update_layer(layer, |l| {
            l.speed_mm_min = 1200.0;
            l.power_percent = 50.0;
            l.passes = 2;
            l.power_mode = PowerMode::M3Constant;
        })
        .unwrap();
        doc.add_shape(rect(50.0, 30.0), Transform::translate(10.0, 10.0), layer)
            .unwrap();

        let toolpaths = plan_toolpaths(&doc, 0.01).unwrap();
        assert_eq!(toolpaths.len(), 1);
        let t = &toolpaths[0];
        assert_eq!(t.layer_id, layer);
        assert!(t.closed);
        assert_eq!(t.points.len(), 5);
        assert_eq!(t.points.first(), t.points.last());
        assert!(t.points[0].approx_eq(Point::new(10.0, 10.0), EPS));
        assert!(approx_eq(t.speed, 1200.0, EPS));
        assert!(approx_eq(t.power, 50.0, EPS));
        assert_eq!(t.passes, 2);
        assert_eq!(t.power_mode, PowerMode::M3Constant);
        assert!(approx_eq(t.length(), 160.0, 1e-9));
    }

    #[test]
    fn open_polygon_stays_open() {
        let mut doc = Document::new();
        let layer = doc.add_layer("Score", [0, 0, 0]).unwrap();
        let line =
            PolygonShape::new(vec![Point::new(0.0, 0.0), Point::new(10.0, 0.0)], false).unwrap();
        doc.add_shape(ShapeKind::Polygon(line), Transform::IDENTITY, layer)
            .unwrap();
        let toolpaths = plan_toolpaths(&doc, 0.01).unwrap();
        assert_eq!(toolpaths.len(), 1);
        assert!(!toolpaths[0].closed);
        assert_eq!(toolpaths[0].points.len(), 2);
    }

    #[test]
    fn outputs_fill_and_skips_disabled_or_zero_pass_layers() {
        let mut doc = Document::new();
        let fill = doc.add_layer("Fill", [0, 0, 0]).unwrap();
        let off = doc.add_layer("Off", [0, 0, 0]).unwrap();
        let zero = doc.add_layer("Zero", [0, 0, 0]).unwrap();
        doc.update_layer(fill, |l| l.mode = LayerMode::Fill)
            .unwrap();
        doc.update_layer(off, |l| l.output_enabled = false).unwrap();
        doc.update_layer(zero, |l| l.passes = 0).unwrap();
        for layer in [fill, off, zero] {
            doc.add_shape(rect(5.0, 5.0), Transform::IDENTITY, layer)
                .unwrap();
        }
        let toolpaths = plan_toolpaths(&doc, 0.01).unwrap();
        assert!(!toolpaths.is_empty());
        assert!(toolpaths.iter().all(|toolpath| toolpath.layer_id == fill));
    }

    #[test]
    fn follows_layer_order_not_shape_order() {
        let mut doc = Document::new();
        let first = doc.add_layer("First", [0, 0, 0]).unwrap();
        let second = doc.add_layer("Second", [0, 0, 0]).unwrap();
        doc.add_shape(rect(5.0, 5.0), Transform::IDENTITY, second)
            .unwrap();
        doc.add_shape(rect(5.0, 5.0), Transform::IDENTITY, first)
            .unwrap();
        let layers: Vec<LayerId> = plan_toolpaths(&doc, 0.01)
            .unwrap()
            .iter()
            .map(|t| t.layer_id)
            .collect();
        assert_eq!(layers, vec![first, second]);
    }

    #[test]
    fn invalid_tolerance_is_an_error() {
        let mut doc = Document::new();
        let layer = doc.add_layer("Cut", [0, 0, 0]).unwrap();
        doc.add_shape(rect(5.0, 5.0), Transform::IDENTITY, layer)
            .unwrap();
        assert_eq!(
            plan_toolpaths(&doc, 0.0),
            Err(GeometryError::InvalidTolerance(0.0))
        );
    }
}
