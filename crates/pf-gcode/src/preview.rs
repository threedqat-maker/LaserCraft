use pf_core::{LayerId, MachineProfile, Point, Rect};

use crate::estimate::{JobEstimate, estimate};
use crate::raster::RasterScan;
use crate::toolpath::Toolpath;

/// What a job will do, for drawing: laser-on polylines, laser-off moves
/// between them and the time estimate. Machine coordinates (mm).
#[derive(Debug, Clone, PartialEq)]
pub struct JobPreview {
    /// Laser-on spans in execution order; repeated passes are not repeated here.
    pub cuts: Vec<(LayerId, Vec<Point>)>,
    /// Laser-off feed moves that form tab bridges within closed contours.
    pub bridges: Vec<(LayerId, Vec<Point>)>,
    /// Rapid moves in execution order, passes included. Zero-length moves
    /// are left out.
    pub travels: Vec<(Point, Point)>,
    /// Physical extents of raster engravings, in document coordinates.
    pub raster_bounds: Vec<(LayerId, Rect)>,
    pub estimate: JobEstimate,
}

/// Follows toolpaths from `prepare_job` in the order `emit` writes them,
/// starting at machine (0, 0) like `estimate`.
pub fn preview(toolpaths: &[Toolpath], profile: &MachineProfile) -> JobPreview {
    let mut cuts = Vec::new();
    let mut bridges = Vec::new();
    for toolpath in toolpaths {
        for (cut, points) in
            crate::tabs::split_tabs(&toolpath.points, toolpath.closed, toolpath.tabs)
        {
            if cut {
                cuts.push((toolpath.layer_id, points));
            } else {
                bridges.push((toolpath.layer_id, points));
            }
        }
    }

    let mut travels = Vec::new();
    let mut position = Point::ORIGIN;
    for layer_paths in toolpaths.chunk_by(|a, b| a.layer_id == b.layer_id) {
        let passes = layer_paths.first().map_or(0, |t| t.passes);
        for _ in 0..passes {
            for toolpath in layer_paths {
                let (Some(&start), Some(&end)) = (toolpath.points.first(), toolpath.points.last())
                else {
                    continue;
                };
                if position != start {
                    travels.push((position, start));
                }
                position = end;
            }
        }
    }

    JobPreview {
        cuts,
        bridges,
        travels,
        raster_bounds: Vec::new(),
        estimate: estimate(toolpaths, profile),
    }
}

/// Adds raster image extents and a conservative scan time estimate to the
/// vector preview. The raster preview is represented by its bounds so drawing
/// the preview never creates one GUI primitive per raster pixel.
pub fn preview_with_rasters(
    toolpaths: &[Toolpath],
    scans: &[RasterScan<'_>],
    profile: &MachineProfile,
) -> JobPreview {
    let mut result = preview(toolpaths, profile);
    let mut position = Point::ORIGIN;
    let mut cut_mm = result.estimate.cut_mm;
    let mut travel_mm = result.estimate.travel_mm;
    let mut cut_minutes = result.estimate.seconds / 60.0;
    let mut travel_minutes = 0.0;
    for scan in scans {
        let bounds = crate::raster::scan_swept_bounds(scan, Point::ORIGIN);
        result.raster_bounds.push((scan.layer_id, bounds));
        let (width, height) = crate::raster::scan_plane_size(scan);
        let rows = f64::from(scan.image.height());
        let pixel_height = height / rows;
        let scan_length = width * rows * f64::from(scan.passes);
        let travel_length = (height + scan.overscan_mm * 2.0 * rows) * f64::from(scan.passes);
        cut_mm += scan_length;
        travel_mm += travel_length;
        cut_minutes += scan_length / scan.speed_mm_min;
        travel_minutes += travel_length / profile.max_feed_mm_min();
        let (sin, cos) = scan.scan_angle_deg.to_radians().sin_cos();
        let center = Point::new(
            (scan.bounds.min.x + scan.bounds.max.x) * 0.5 - scan.job_origin.document_zero().x,
            (scan.bounds.min.y + scan.bounds.max.y) * 0.5 - scan.job_origin.document_zero().y,
        );
        let first_row = Point::new(
            center.x - cos * (width * 0.5 + scan.overscan_mm)
                + sin * (height * 0.5 - pixel_height * 0.5),
            center.y
                - sin * (width * 0.5 + scan.overscan_mm)
                - cos * (height * 0.5 - pixel_height * 0.5),
        );
        travel_mm += position.distance(first_row);
        travel_minutes += position.distance(first_row) / profile.max_feed_mm_min();
        position = Point::new(
            scan.bounds.max.x - scan.job_origin.document_zero().x,
            scan.bounds.min.y - scan.job_origin.document_zero().y,
        );
    }
    result.estimate = JobEstimate {
        cut_mm,
        travel_mm,
        seconds: (cut_minutes + travel_minutes) * 60.0,
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_core::PowerMode;

    fn path(layer: u32, points: &[(f64, f64)], passes: u32) -> Toolpath {
        Toolpath {
            layer_id: LayerId(layer),
            points: points.iter().map(|&(x, y)| Point::new(x, y)).collect(),
            closed: false,
            speed: 600.0,
            power: 10.0,
            passes,
            power_mode: PowerMode::M4Dynamic,
            tabs: pf_core::TabSettings::default(),
        }
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }

    #[test]
    fn travels_follow_emit_order_with_passes() {
        // Layer 0: two lines, two passes. Layer 1: one line, one pass.
        let toolpaths = [
            path(0, &[(1.0, 0.0), (2.0, 0.0)], 2),
            path(0, &[(5.0, 0.0), (5.0, 3.0)], 2),
            path(1, &[(5.0, 3.0), (9.0, 3.0)], 1),
        ];
        let result = preview(&toolpaths, &MachineProfile::default());
        assert_eq!(
            result.travels,
            vec![
                (p(0.0, 0.0), p(1.0, 0.0)),
                (p(2.0, 0.0), p(5.0, 0.0)),
                // Second pass returns to the first line.
                (p(5.0, 3.0), p(1.0, 0.0)),
                (p(2.0, 0.0), p(5.0, 0.0)),
                // Layer 1 starts where layer 0 ended: no travel.
            ]
        );
        assert_eq!(result.cuts.len(), 3);
        assert_eq!(result.cuts[2], (LayerId(1), vec![p(5.0, 3.0), p(9.0, 3.0)]));
    }

    #[test]
    fn estimate_matches_the_estimate_function() {
        let toolpaths = [
            path(0, &[(3.0, 4.0), (13.0, 4.0)], 3),
            path(1, &[(20.0, 0.0), (20.0, 10.0)], 1),
        ];
        let profile = MachineProfile::default();
        let result = preview(&toolpaths, &profile);
        assert_eq!(result.estimate, estimate(&toolpaths, &profile));
        // Travel distance equals the sum of the drawn travel moves.
        let drawn: f64 = result.travels.iter().map(|(a, b)| a.distance(*b)).sum();
        assert!((drawn - result.estimate.travel_mm).abs() < 1e-9);
    }

    #[test]
    fn empty_and_zero_pass_toolpaths_add_no_travel() {
        let toolpaths = [path(0, &[], 1), path(1, &[(4.0, 3.0), (5.0, 3.0)], 0)];
        let result = preview(&toolpaths, &MachineProfile::default());
        assert!(result.travels.is_empty());
        assert_eq!(result.cuts.len(), 2);
        assert_eq!(result.estimate.travel_mm, 0.0);
    }
}
