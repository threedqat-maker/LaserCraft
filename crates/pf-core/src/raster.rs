//! Image preparation primitives for raster engraving.
//!
//! This module stays independent of image codecs and the GUI. Decoders provide
//! a `GrayImage`; processing adjusts, resamples, and dithers it for a physical
//! scan interval.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_RASTER_PIXELS: u64 = 20_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl GrayImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, RasterError> {
        let expected = u64::from(width) * u64::from(height);
        if width == 0 || height == 0 || expected > MAX_RASTER_PIXELS {
            return Err(RasterError::InvalidDimensions { width, height });
        }
        if pixels.len() as u64 != expected {
            return Err(RasterError::PixelCount {
                expected,
                actual: pixels.len() as u64,
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    fn pixel(&self, x: u32, y: u32) -> u8 {
        self.pixels[y as usize * self.width as usize + x as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DitherMode {
    Threshold,
    /// Fixed ordered 4×4 threshold matrix. Kept under this name for project
    /// compatibility; the UI calls it Ordered.
    #[default]
    FloydSteinberg,
    JarvisJudiceNinke,
    Stucki,
    Bayer4x4,
    Atkinson,
    Newsprint,
    Halftone,
    Sketch,
    Grayscale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FillGrouping {
    AllAtOnce,
    Grouped,
    #[default]
    Individual,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RasterSettings {
    /// Additive adjustment from -1 (darkest) to 1 (brightest).
    pub brightness: f64,
    /// Contrast adjustment from -100 to 100.
    pub contrast: f64,
    /// Gamma from 0.1 to 4.
    pub gamma: f64,
    /// Unsharp-mask radius in source pixels and strength (0..=5).
    #[serde(default)]
    pub enhance_radius: f64,
    #[serde(default)]
    pub enhance_amount: f64,
    /// Reverse the processed luminance before dithering.
    pub invert: bool,
    /// Physical distance between raster scan lines, in millimeters.
    pub interval_mm: f64,
    pub dither: DitherMode,
    /// Threshold for the simple binary mode, 0 through 255.
    pub threshold: u8,
    /// Halftone dot cells per inch. Used by Halftone mode.
    #[serde(default = "default_cells_per_inch")]
    pub cells_per_inch: f64,
    /// Halftone dot-grid rotation in degrees.
    #[serde(default = "default_halftone_angle")]
    pub halftone_angle_deg: f64,
    /// Direction of the raster scan, in degrees counterclockwise.
    #[serde(default)]
    pub scan_angle_deg: f64,
    /// Shrink each engraved pixel along the scan direction, in mm.
    #[serde(default)]
    pub dot_width_correction_mm: f64,
    /// Scan alternate rows in opposite directions to reduce travel time.
    #[serde(default = "default_true")]
    pub bidirectional: bool,
    /// Laser-off overscan as a percentage of scan speed.
    #[serde(default)]
    pub overscan_percent: f64,
    /// Apply decoded pixels without resampling or image-mode processing.
    #[serde(default)]
    pub pass_through: bool,
    /// Bevel threshold engraving edges over this distance.
    #[serde(default)]
    pub ramp_length_mm: f64,
    #[serde(default)]
    pub fill_grouping: FillGrouping,
    /// Skip white pixel runs with laser-off rapid moves.
    #[serde(default = "default_true")]
    pub skip_blank_runs: bool,
}

fn default_true() -> bool {
    true
}

fn default_cells_per_inch() -> f64 {
    50.0
}

fn default_halftone_angle() -> f64 {
    22.5
}

impl Default for RasterSettings {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            gamma: 1.0,
            enhance_radius: 0.0,
            enhance_amount: 0.0,
            invert: false,
            interval_mm: 0.1,
            dither: DitherMode::FloydSteinberg,
            threshold: 128,
            cells_per_inch: default_cells_per_inch(),
            halftone_angle_deg: default_halftone_angle(),
            scan_angle_deg: 0.0,
            dot_width_correction_mm: 0.0,
            bidirectional: true,
            overscan_percent: 0.0,
            pass_through: false,
            ramp_length_mm: 0.0,
            fill_grouping: FillGrouping::Individual,
            skip_blank_runs: true,
        }
    }
}

impl RasterSettings {
    pub fn validate(self) -> Result<(), RasterError> {
        if !(self.interval_mm.is_finite() && self.interval_mm > 0.0) {
            return Err(RasterError::InvalidInterval);
        }
        if !(self.overscan_percent.is_finite() && (0.0..=50.0).contains(&self.overscan_percent))
            || !(self.scan_angle_deg.is_finite() && (-180.0..=180.0).contains(&self.scan_angle_deg))
            || !(self.ramp_length_mm.is_finite() && self.ramp_length_mm >= 0.0)
        {
            return Err(RasterError::InvalidAdjustments);
        }
        if !(self.cells_per_inch.is_finite() && (1.0..=1000.0).contains(&self.cells_per_inch))
            || !(self.halftone_angle_deg.is_finite()
                && (-180.0..=180.0).contains(&self.halftone_angle_deg))
            || !(self.dot_width_correction_mm.is_finite()
                && self.dot_width_correction_mm >= 0.0
                && self.dot_width_correction_mm < self.interval_mm)
        {
            return Err(RasterError::InvalidAdjustments);
        }
        if !(self.brightness.is_finite()
            && (-1.0..=1.0).contains(&self.brightness)
            && self.contrast.is_finite()
            && (-100.0..=100.0).contains(&self.contrast)
            && self.gamma.is_finite()
            && (0.1..=4.0).contains(&self.gamma)
            && self.enhance_radius.is_finite()
            && (0.0..=20.0).contains(&self.enhance_radius)
            && self.enhance_amount.is_finite()
            && (0.0..=5.0).contains(&self.enhance_amount))
        {
            return Err(RasterError::InvalidAdjustments);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
pub enum RasterError {
    #[error(
        "raster dimensions {width}×{height} are empty or exceed the {MAX_RASTER_PIXELS}-pixel limit"
    )]
    InvalidDimensions { width: u32, height: u32 },
    #[error("raster pixel buffer has {actual} pixels; expected {expected}")]
    PixelCount { expected: u64, actual: u64 },
    #[error("image physical dimensions must be finite and greater than zero")]
    InvalidPhysicalSize,
    #[error("raster scan interval must be finite and greater than zero")]
    InvalidInterval,
    #[error("raster adjustment values are outside supported ranges")]
    InvalidAdjustments,
}

/// Applies image adjustments, resamples to the requested physical scan pitch,
/// and applies the selected dither. Black pixels represent full engraving
/// power; white pixels represent no engraving.
pub fn prepare_for_engraving(
    source: &GrayImage,
    width_mm: f64,
    height_mm: f64,
    settings: RasterSettings,
) -> Result<GrayImage, RasterError> {
    if !(width_mm.is_finite() && width_mm > 0.0 && height_mm.is_finite() && height_mm > 0.0) {
        return Err(RasterError::InvalidPhysicalSize);
    }
    settings.validate()?;
    if settings.pass_through && settings.scan_angle_deg.abs() < 1e-9 {
        return Ok(source.clone());
    }

    let scan_interval = if settings.pass_through {
        width_mm / f64::from(source.width)
    } else {
        settings.interval_mm
    };
    let angle = settings.scan_angle_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let plane_width = width_mm * cos.abs() + height_mm * sin.abs();
    let plane_height = width_mm * sin.abs() + height_mm * cos.abs();
    let width = (plane_width / scan_interval).ceil().max(1.0) as u32;
    let height = (plane_height / scan_interval).ceil().max(1.0) as u32;
    let count = u64::from(width) * u64::from(height);
    if count > MAX_RASTER_PIXELS {
        return Err(RasterError::InvalidDimensions { width, height });
    }
    let lookup = if settings.pass_through {
        std::array::from_fn(|value| value as u8)
    } else {
        adjustment_lookup(settings)
    };
    let mut pixels = Vec::with_capacity(count as usize);
    let center_x = width_mm * 0.5;
    let center_y = height_mm * 0.5;
    let grid_x_mm = plane_width / f64::from(width);
    let grid_y_mm = plane_height / f64::from(height);
    for y in 0..height {
        for x in 0..width {
            let u = (f64::from(x) + 0.5) * grid_x_mm - plane_width * 0.5;
            let v = plane_height * 0.5 - (f64::from(y) + 0.5) * grid_y_mm;
            let source_x_mm = center_x + cos * u - sin * v;
            let source_y_mm = center_y + sin * u + cos * v;
            if !(0.0..=width_mm).contains(&source_x_mm) || !(0.0..=height_mm).contains(&source_y_mm)
            {
                pixels.push(255);
                continue;
            }
            let source_x = source_x_mm / width_mm * f64::from(source.width - 1);
            let source_y = (height_mm - source_y_mm) / height_mm * f64::from(source.height - 1);
            pixels.push(sample_bilinear(source, source_x, source_y, &lookup));
        }
    }
    let mut output = GrayImage {
        width,
        height,
        pixels,
    };
    if !settings.pass_through {
        if settings.enhance_radius > 0.0 && settings.enhance_amount > 0.0 {
            unsharp_mask(
                &mut output,
                settings.enhance_radius.round() as usize,
                settings.enhance_amount,
            );
        }
        dither(&mut output, settings);
    }
    Ok(output)
}

fn unsharp_mask(image: &mut GrayImage, radius: usize, amount: f64) {
    if radius == 0 || image.width < 3 || image.height < 3 {
        return;
    }
    let width = image.width as usize;
    let height = image.height as usize;
    let source = image.pixels.clone();
    let mut horizontal = vec![0.0; source.len()];
    for y in 0..height {
        let row = y * width;
        let mut sum = 0.0;
        for x in 0..width {
            let left = x.saturating_sub(radius);
            let right = (x + radius + 1).min(width);
            if x == 0 {
                sum = source[row + left..row + right]
                    .iter()
                    .map(|&v| f64::from(v))
                    .sum();
            } else {
                if let Some(remove) = x.checked_sub(radius + 1) {
                    sum -= f64::from(source[row + remove]);
                }
                let add = x + radius;
                if add < width {
                    sum += f64::from(source[row + add]);
                }
            }
            let count = (right - left) as f64;
            horizontal[row + x] = sum / count;
        }
    }
    for x in 0..width {
        for y in 0..height {
            let top = y.saturating_sub(radius);
            let bottom = (y + radius + 1).min(height);
            let blur = (top..bottom)
                .map(|sample_y| horizontal[sample_y * width + x])
                .sum::<f64>()
                / (bottom - top) as f64;
            let original = f64::from(source[y * width + x]);
            image.pixels[y * width + x] = (original + (original - blur) * amount)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

fn adjustment_lookup(settings: RasterSettings) -> [u8; 256] {
    let contrast = 2.0_f64.powf(settings.contrast / 50.0);
    std::array::from_fn(|index| {
        let value = index as f64 / 255.0;
        let adjusted = (((value - 0.5) * contrast + 0.5 + settings.brightness).clamp(0.0, 1.0))
            .powf(1.0 / settings.gamma);
        let adjusted = (adjusted * 255.0).round() as u8;
        if settings.invert {
            255 - adjusted
        } else {
            adjusted
        }
    })
}

fn sample_bilinear(image: &GrayImage, x: f64, y: f64, lookup: &[u8; 256]) -> u8 {
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(image.width - 1);
    let y1 = (y0 + 1).min(image.height - 1);
    let tx = x - f64::from(x0);
    let ty = y - f64::from(y0);
    let p00 = f64::from(lookup[usize::from(image.pixel(x0, y0))]);
    let p10 = f64::from(lookup[usize::from(image.pixel(x1, y0))]);
    let p01 = f64::from(lookup[usize::from(image.pixel(x0, y1))]);
    let p11 = f64::from(lookup[usize::from(image.pixel(x1, y1))]);
    let top = p00 + (p10 - p00) * tx;
    let bottom = p01 + (p11 - p01) * tx;
    (top + (bottom - top) * ty).round().clamp(0.0, 255.0) as u8
}

fn dither(image: &mut GrayImage, settings: RasterSettings) {
    match settings.dither {
        DitherMode::Grayscale => {}
        DitherMode::Threshold => {
            for pixel in &mut image.pixels {
                *pixel = if *pixel < settings.threshold { 0 } else { 255 };
            }
        }
        DitherMode::Bayer4x4 => {
            const BAYER: [[u8; 4]; 4] =
                [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
            for y in 0..image.height as usize {
                for x in 0..image.width as usize {
                    let threshold = (f64::from(BAYER[y % 4][x % 4]) + 0.5) * 16.0;
                    let pixel = &mut image.pixels[y * image.width as usize + x];
                    *pixel = if f64::from(*pixel) < threshold {
                        0
                    } else {
                        255
                    };
                }
            }
        }
        DitherMode::Atkinson => diffuse(
            image,
            &[
                (1, 0, 1),
                (2, 0, 1),
                (-1, 1, 1),
                (0, 1, 1),
                (1, 1, 1),
                (0, 2, 1),
            ],
            8,
        ),
        DitherMode::Newsprint | DitherMode::Halftone => halftone(
            image,
            settings.interval_mm,
            settings.cells_per_inch,
            if settings.dither == DitherMode::Newsprint {
                45.0
            } else {
                settings.halftone_angle_deg
            },
        ),
        DitherMode::Sketch => sketch_edges(image),
        DitherMode::FloydSteinberg => {
            diffuse(image, &[(1, 0, 7), (-1, 1, 3), (0, 1, 5), (1, 1, 1)], 16)
        }
        DitherMode::JarvisJudiceNinke => diffuse(
            image,
            &[
                (1, 0, 7),
                (2, 0, 5),
                (-2, 1, 3),
                (-1, 1, 5),
                (0, 1, 7),
                (1, 1, 5),
                (2, 1, 3),
                (-2, 2, 1),
                (-1, 2, 3),
                (0, 2, 5),
                (1, 2, 3),
                (2, 2, 1),
            ],
            48,
        ),
        DitherMode::Stucki => diffuse(
            image,
            &[
                (1, 0, 8),
                (2, 0, 4),
                (-2, 1, 2),
                (-1, 1, 4),
                (0, 1, 8),
                (1, 1, 4),
                (2, 1, 2),
                (-2, 2, 1),
                (-1, 2, 2),
                (0, 2, 4),
                (1, 2, 2),
                (2, 2, 1),
            ],
            42,
        ),
    }
}

/// Regular circular halftone dots, rotated in physical space so the pattern
/// does not depend on the source image's pixel dimensions.
fn halftone(image: &mut GrayImage, interval_mm: f64, cells_per_inch: f64, angle_deg: f64) {
    let width = image.width as usize;
    let height = image.height as usize;
    let source = image.pixels.clone();
    let cell_mm = 25.4 / cells_per_inch;
    let angle = angle_deg.to_radians();
    let (sin, cos) = angle.sin_cos();
    let cell_px = cell_mm / interval_mm;
    let half = cell_px * 0.5;
    for y in 0..height {
        for x in 0..width {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let rotated_x = (px * cos - py * sin) / cell_px;
            let rotated_y = (px * sin + py * cos) / cell_px;
            let frac_x = rotated_x - rotated_x.floor() - 0.5;
            let frac_y = rotated_y - rotated_y.floor() - 0.5;
            let dx = frac_x * cell_px;
            let dy = frac_y * cell_px;
            let darkness = 1.0 - f64::from(source[y * width + x]) / 255.0;
            let radius = half * (darkness * 4.0 / std::f64::consts::PI).sqrt().min(1.0);
            image.pixels[y * width + x] = if dx * dx + dy * dy <= radius * radius {
                0
            } else {
                255
            };
        }
    }
}

/// High-pass edge mode for drawings: strong luminance transitions engrave
/// while flat image regions remain off.
fn sketch_edges(image: &mut GrayImage) {
    let width = image.width as usize;
    let height = image.height as usize;
    let source = image.pixels.clone();
    let sample = |x: isize, y: isize| -> f64 {
        let x = x.clamp(0, width as isize - 1) as usize;
        let y = y.clamp(0, height as isize - 1) as usize;
        f64::from(source[y * width + x])
    };
    for y in 0..height {
        for x in 0..width {
            let x = x as isize;
            let y = y as isize;
            let gx = -sample(x - 1, y - 1) + sample(x + 1, y - 1) - 2.0 * sample(x - 1, y)
                + 2.0 * sample(x + 1, y)
                - sample(x - 1, y + 1)
                + sample(x + 1, y + 1);
            let gy = -sample(x - 1, y - 1) - 2.0 * sample(x, y - 1) - sample(x + 1, y - 1)
                + sample(x - 1, y + 1)
                + 2.0 * sample(x, y + 1)
                + sample(x + 1, y + 1);
            let magnitude = (gx.hypot(gy) / 4.0).clamp(0.0, 255.0);
            image.pixels[y as usize * width + x as usize] = if magnitude >= 42.0 { 0 } else { 255 };
        }
    }
}

fn diffuse(image: &mut GrayImage, kernel: &[(i32, i32, i32)], divisor: i32) {
    let width = image.width as usize;
    let height = image.height as usize;
    let mut work: Vec<f32> = image.pixels.iter().map(|&value| f32::from(value)).collect();
    for y in 0..height {
        let reverse = y % 2 == 1;
        for step in 0..width {
            let x = if reverse { width - 1 - step } else { step };
            let index = y * width + x;
            let old = work[index].clamp(0.0, 255.0);
            let new = if old < 128.0 { 0.0 } else { 255.0 };
            image.pixels[index] = new as u8;
            let error = old - new;
            for &(dx, dy, weight) in kernel {
                let dx = if reverse { -dx } else { dx };
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx >= 0 && nx < width as i32 && ny >= 0 && ny < height as i32 {
                    let neighbor = ny as usize * width + nx as usize;
                    work[neighbor] += error * weight as f32 / divisor as f32;
                }
            }
        }
    }
}
