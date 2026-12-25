//! Vector fill geometry shared by laser planning and previews.

use crate::flatten::Polyline;
use crate::geometry::{GeometryError, Point};
use crate::layer::{FillRule, FillSettings};

/// Maximum generated scanlines for one fill layer. Keeps pathological job
/// settings from allocating an unbounded number of toolpaths.
const MAX_FILL_LINES: usize = 200_000;

/// Generates scanline hatching for a set of closed contours.
///
/// Contours are combined according to the selected fill rule, matching the
/// canvas Fill display. Open contours are ignored.
pub fn hatch_contours(
    contours: &[Polyline],
    settings: FillSettings,
) -> Result<Vec<Polyline>, GeometryError> {
    settings
        .validate()
        .map_err(GeometryError::InvalidFillSettings)?;
    let mut output = hatch_at_angle(contours, settings, settings.angle_deg)?;
    if settings.cross_hatch {
        output.extend(hatch_at_angle(
            contours,
            settings,
            settings.angle_deg + 90.0,
        )?);
    }
    Ok(output)
}

fn hatch_at_angle(
    contours: &[Polyline],
    settings: FillSettings,
    angle_deg: f64,
) -> Result<Vec<Polyline>, GeometryError> {
    let radians = angle_deg.to_radians();
    let (sin, cos) = radians.sin_cos();
    // Rotate coordinates so hatches are horizontal; v is normal to the hatch.
    let project = |p: Point| (cos * p.x + sin * p.y, -sin * p.x + cos * p.y);
    let unproject = |u: f64, v: f64| Point::new(cos * u - sin * v, sin * u + cos * v);

    let mut bounds: Option<(f64, f64)> = None;
    for contour in contours.iter().filter(|contour| contour.closed) {
        for &point in &contour.points {
            let (_, v) = project(point);
            bounds = Some(match bounds {
                Some((min, max)) => (min.min(v), max.max(v)),
                None => (v, v),
            });
        }
    }
    let Some((min_v, max_v)) = bounds else {
        return Ok(Vec::new());
    };
    if !min_v.is_finite() || !max_v.is_finite() {
        return Err(GeometryError::NonFinite);
    }

    let spacing = settings.line_interval_mm;
    let first_index = (min_v / spacing).floor();
    let last_index = (max_v / spacing).ceil();
    let rows = (last_index - first_index + 1.0).max(0.0);
    if !rows.is_finite() || rows > MAX_FILL_LINES as f64 {
        return Err(GeometryError::InvalidFillSettings(format!(
            "fill would require more than {MAX_FILL_LINES} scanlines"
        )));
    }

    let mut output = Vec::new();
    for row in 0..rows as usize {
        let v = (first_index + row as f64) * spacing;
        let mut crossings = Vec::new();
        for contour in contours.iter().filter(|contour| contour.closed) {
            if contour.points.len() < 4 {
                continue;
            }
            for edge in contour.points.windows(2) {
                let (u1, v1) = project(edge[0]);
                let (u2, v2) = project(edge[1]);
                // Half-open edge convention avoids counting a shared vertex twice.
                if (v1 > v) != (v2 > v) {
                    let t = (v - v1) / (v2 - v1);
                    let winding_delta = if v2 > v1 { -1_i32 } else { 1_i32 };
                    crossings.push((u1 + t * (u2 - u1), winding_delta));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let spans = match settings.rule {
            FillRule::EvenOdd => crossings
                .chunks_exact(2)
                .map(|pair| (pair[0].0, pair[1].0))
                .collect::<Vec<_>>(),
            FillRule::NonZero => {
                let mut spans = Vec::new();
                let mut winding = 0_i32;
                let mut start = None;
                for (u, delta) in crossings {
                    let was_inside = winding != 0;
                    winding += delta;
                    let is_inside = winding != 0;
                    if !was_inside && is_inside {
                        start = Some(u);
                    } else if was_inside && !is_inside {
                        if let Some(left) = start.take() {
                            spans.push((left, u));
                        }
                    }
                }
                spans
            }
        };
        for (mut left, mut right) in spans {
            if right - left <= f64::EPSILON {
                continue;
            }
            // Serpentine traversal cuts adjacent rows in alternating directions.
            if row % 2 == 1 {
                std::mem::swap(&mut left, &mut right);
            }
            output.push(Polyline {
                points: vec![unproject(left, v), unproject(right, v)],
                closed: false,
            });
        }
    }
    Ok(output)
}
