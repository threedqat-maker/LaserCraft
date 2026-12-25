//! Raster scanline G-code generation. This module only builds output text;
//! it does not connect to or control a laser device.

use pf_core::{
    FillGrouping, GrayImage, LayerId, MachineProfile, Origin, Point, PowerMode, Rect, power_to_s,
};

use crate::GcodeError;
use crate::emit::Writer;
use crate::options::JobOrigin;

pub struct RasterScan<'a> {
    pub layer_id: LayerId,
    pub layer_name: &'a str,
    /// Processed luminance: 0 is full power; 255 is off.
    pub image: &'a GrayImage,
    /// Physical image extent in document coordinates.
    pub bounds: Rect,
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
    pub power_mode: PowerMode,
    pub bidirectional: bool,
    pub overscan_mm: f64,
    pub scan_angle_deg: f64,
    pub ramp_length_mm: f64,
    pub fill_grouping: FillGrouping,
    pub dot_width_correction_mm: f64,
    pub skip_blank_runs: bool,
    pub job_origin: JobOrigin,
}

/// Emits a standalone raster-only G-code program.
pub fn generate_raster(
    scan: &RasterScan<'_>,
    profile: &MachineProfile,
) -> Result<String, GcodeError> {
    validate_scan(scan, profile)?;
    let mut writer = Writer::default();
    writer.comment("LaserCraft raster job");
    writer.line("G21 G90");
    writer.laser_mode(scan.power_mode);
    writer.comment(&format!("Raster layer {}", scan.layer_name));

    for pass in 1..=scan.passes {
        emit_raster_pass(&mut writer, scan, profile, pass, scan.passes);
    }
    writer.line("M5");
    Ok(writer.finish())
}

pub(crate) fn emit_raster_pass(
    writer: &mut Writer,
    scan: &RasterScan<'_>,
    profile: &MachineProfile,
    pass: u32,
    total_passes: u32,
) {
    emit_raster_rows(
        writer,
        scan,
        profile,
        pass,
        total_passes,
        0..scan.image.height() as usize,
    );
}

pub(crate) fn emit_raster_row(
    writer: &mut Writer,
    scan: &RasterScan<'_>,
    profile: &MachineProfile,
    pass: u32,
    total_passes: u32,
    row: usize,
) {
    emit_raster_rows(
        writer,
        scan,
        profile,
        pass,
        total_passes,
        std::iter::once(row),
    );
}

fn emit_raster_rows(
    writer: &mut Writer,
    scan: &RasterScan<'_>,
    profile: &MachineProfile,
    pass: u32,
    total_passes: u32,
    rows: impl IntoIterator<Item = usize>,
) {
    let width = scan.image.width() as usize;
    let height = scan.image.height() as usize;
    let (plane_width, plane_height) = scan_plane_size(scan);
    let pixel_width = plane_width / width as f64;
    let pixel_height = plane_height / height as f64;
    let (sin, cos) = scan.scan_angle_deg.to_radians().sin_cos();
    let center = Point::new(
        (scan.bounds.min.x + scan.bounds.max.x) * 0.5,
        (scan.bounds.min.y + scan.bounds.max.y) * 0.5,
    );
    let speed = scan.speed_mm_min.round() as u32;
    let zero = scan.job_origin.document_zero();
    let map = |point: Point| Point::new(point.x - zero.x, point.y - zero.y);
    writer.comment(&format!(
        "Raster layer {} pass {pass} of {total_passes}",
        scan.layer_name
    ));
    writer.laser_mode(scan.power_mode);
    for row in rows {
        if row >= height {
            continue;
        }
        let powers: Vec<u32> = (0..width)
            .map(|column| {
                let gray = scan.image.pixels()[row * width + column];
                let percent = scan.power_percent * f64::from(255 - gray) / 255.0;
                power_to_s(profile, percent)
            })
            .collect();
        if powers.iter().all(|&power| power == 0) {
            continue;
        }

        let reverse = scan.bidirectional && row % 2 == 1;
        let direction = if reverse { -1.0 } else { 1.0 };
        let v = plane_height * 0.5 - (row as f64 + 0.5) * pixel_height;
        let corrected_min_x = -plane_width * 0.5 + scan.dot_width_correction_mm;
        let corrected_max_x = plane_width * 0.5 - scan.dot_width_correction_mm;
        let row_start_x = if reverse {
            corrected_max_x
        } else {
            corrected_min_x
        };
        let row_end_x = if reverse {
            corrected_min_x
        } else {
            corrected_max_x
        };
        let to_world =
            |u: f64, v: f64| Point::new(center.x + cos * u - sin * v, center.y + sin * u + cos * v);
        let over_start = map(to_world(row_start_x - direction * scan.overscan_mm, v));
        let over_end = map(to_world(row_end_x + direction * scan.overscan_mm, v));
        let scan_start = map(to_world(row_start_x, v));
        writer.rapid(over_start);
        if scan.overscan_mm > 0.0 {
            writer.cut_power(scan_start, speed, 0);
        }

        let mut step = 0;
        while step < width {
            let column = if reverse { width - 1 - step } else { step };
            let power = ramped_power(&powers, column, pixel_width, scan.ramp_length_mm);
            if scan.skip_blank_runs && power == 0 {
                let next_step = (step + 1..width).find(|&candidate| {
                    let next_column = if reverse {
                        width - 1 - candidate
                    } else {
                        candidate
                    };
                    powers[next_column] > 0
                });
                let Some(next_step) = next_step else { break };
                let next_column = if reverse {
                    width - 1 - next_step
                } else {
                    next_step
                };
                let next_start_u = if reverse {
                    -plane_width * 0.5 + (next_column + 1) as f64 * pixel_width
                } else {
                    -plane_width * 0.5 + next_column as f64 * pixel_width
                };
                writer.rapid(map(to_world(next_start_u, v)));
                step = next_step;
                continue;
            }
            let edge_x = if reverse {
                if column == 0 {
                    corrected_min_x
                } else {
                    -plane_width * 0.5 + column as f64 * pixel_width
                }
            } else {
                if column + 1 == width {
                    corrected_max_x
                } else {
                    -plane_width * 0.5 + (column + 1) as f64 * pixel_width
                }
            };
            writer.cut_power(map(to_world(edge_x, v)), speed, power);
            step += 1;
        }
        if scan.overscan_mm > 0.0 {
            writer.cut_power(over_end, speed, 0);
        }
    }
}

pub(crate) fn validate_scan(
    scan: &RasterScan<'_>,
    profile: &MachineProfile,
) -> Result<(), GcodeError> {
    if profile.origin() != Origin::BottomLeft {
        return Err(GcodeError::UnsupportedOrigin(profile.origin()));
    }
    if !(scan.speed_mm_min.is_finite()
        && scan.speed_mm_min >= 1.0
        && scan.speed_mm_min <= profile.max_feed_mm_min())
    {
        return Err(GcodeError::InvalidSpeed {
            layer: scan.layer_id,
            speed: scan.speed_mm_min,
            max: profile.max_feed_mm_min(),
        });
    }
    if !scan.power_percent.is_finite() || scan.power_percent < 0.0 {
        return Err(GcodeError::InvalidPower {
            layer: scan.layer_id,
            power: scan.power_percent,
        });
    }
    if scan.power_percent > profile.max_power_percent() {
        return Err(GcodeError::PowerExceedsLimit {
            layer: scan.layer_id,
            power: scan.power_percent,
            max: profile.max_power_percent(),
        });
    }
    if scan.passes == 0
        || !(scan.overscan_mm.is_finite() && scan.overscan_mm >= 0.0)
        || !(scan.scan_angle_deg.is_finite() && (-180.0..=180.0).contains(&scan.scan_angle_deg))
        || !(scan.ramp_length_mm.is_finite() && scan.ramp_length_mm >= 0.0)
        || !(scan.dot_width_correction_mm.is_finite()
            && scan.dot_width_correction_mm >= 0.0
            && scan.dot_width_correction_mm * 2.0 < scan.bounds.width())
        || !(scan.bounds.width().is_finite()
            && scan.bounds.height().is_finite()
            && scan.bounds.width() > 0.0
            && scan.bounds.height() > 0.0)
    {
        return Err(GcodeError::InvalidRasterScan {
            layer: scan.layer_id,
        });
    }

    let zero = scan.job_origin.document_zero();
    let overscan_bounds = scan_swept_bounds(scan, zero);
    if !profile.work_area().contains_rect(&overscan_bounds) {
        return Err(GcodeError::OutOfBounds {
            layer: scan.layer_id,
            bounds: overscan_bounds,
        });
    }
    Ok(())
}

pub(crate) fn scan_plane_size(scan: &RasterScan<'_>) -> (f64, f64) {
    let (sin, cos) = scan.scan_angle_deg.to_radians().sin_cos();
    (
        scan.bounds.width() * cos.abs() + scan.bounds.height() * sin.abs(),
        scan.bounds.width() * sin.abs() + scan.bounds.height() * cos.abs(),
    )
}

pub(crate) fn scan_swept_bounds(scan: &RasterScan<'_>, zero: Point) -> Rect {
    let (width, height) = scan_plane_size(scan);
    let (sin, cos) = scan.scan_angle_deg.to_radians().sin_cos();
    let center = Point::new(
        (scan.bounds.min.x + scan.bounds.max.x) * 0.5 - zero.x,
        (scan.bounds.min.y + scan.bounds.max.y) * 0.5 - zero.y,
    );
    let half_width = width * 0.5 + scan.overscan_mm;
    let half_height = height * 0.5;
    let extent_x = cos.abs() * half_width + sin.abs() * half_height;
    let extent_y = sin.abs() * half_width + cos.abs() * half_height;
    Rect::new(
        Point::new(center.x - extent_x, center.y - extent_y),
        Point::new(center.x + extent_x, center.y + extent_y),
    )
}

fn ramped_power(powers: &[u32], column: usize, pixel_width: f64, ramp_length_mm: f64) -> u32 {
    let power = powers[column];
    if power == 0 || ramp_length_mm <= 0.0 {
        return power;
    }
    let mut start = column;
    while start > 0 && powers[start - 1] > 0 {
        start -= 1;
    }
    let mut end = column + 1;
    while end < powers.len() && powers[end] > 0 {
        end += 1;
    }
    let distance = ((column - start) as f64 + 0.5).min((end - column) as f64 - 0.5) * pixel_width;
    (f64::from(power) * (distance / ramp_length_mm).clamp(0.0, 1.0)).round() as u32
}
