/// Identifies a layer within a `Document`. Issued by the document and never
/// reused; it carries no meaning beyond identity (it is not a color or an
/// index into the layer order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LayerId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LayerMode {
    #[default]
    Line,
    Fill,
    Image,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PowerMode {
    /// `M4`: power scales with actual speed and is off while stationary.
    /// The safer default for GRBL laser mode.
    #[default]
    M4Dynamic,
    /// `M3`: constant power regardless of speed.
    M3Constant,
}

pub const DEFAULT_SPEED_MM_MIN: f64 = 1000.0;
/// Default power for new layers (% of the machine maximum). Deliberately low.
pub const DEFAULT_POWER_PERCENT: f64 = 10.0;
pub const DEFAULT_PASSES: u32 = 1;

/// Scanline settings used to engrave closed vector shapes on a Fill layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FillRule {
    /// Alternating contours create holes regardless of contour direction.
    #[default]
    EvenOdd,
    /// Contour winding direction determines holes; nested same-direction
    /// contours remain filled.
    NonZero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VectorFillGrouping {
    /// Treat every shape assigned to the layer as one compound fill.
    #[default]
    AllAtOnce,
    /// Combine shapes in the same document group; fill ungrouped shapes alone.
    Grouped,
    /// Hatch every shape independently.
    Individual,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FillSettings {
    /// Distance between hatch lines in millimeters.
    pub line_interval_mm: f64,
    /// Hatch direction in degrees, counter-clockwise from +X.
    pub angle_deg: f64,
    /// Add a second hatch pass rotated 90 degrees.
    pub cross_hatch: bool,
    /// Determines how overlapping and nested contours combine.
    #[serde(default)]
    pub rule: FillRule,
    /// Determines which shapes share a combined hatch region.
    #[serde(default)]
    pub grouping: VectorFillGrouping,
}

/// Uncut bridges that keep a cut part attached to its surrounding material.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TabSettings {
    pub enabled: bool,
    pub count: u32,
    pub width_mm: f64,
}

impl Default for TabSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            count: 2,
            width_mm: 2.0,
        }
    }
}

impl TabSettings {
    pub fn validate(self) -> Result<(), String> {
        if !(1..=20).contains(&self.count) {
            return Err("tab count must be between 1 and 20".into());
        }
        if !self.width_mm.is_finite() || !(0.1..=50.0).contains(&self.width_mm) {
            return Err("tab width must be between 0.1 and 50 mm".into());
        }
        Ok(())
    }
}

impl Default for FillSettings {
    fn default() -> Self {
        Self {
            line_interval_mm: 0.2,
            angle_deg: 0.0,
            cross_hatch: false,
            rule: FillRule::EvenOdd,
            grouping: VectorFillGrouping::AllAtOnce,
        }
    }
}

impl FillSettings {
    pub fn validate(self) -> Result<(), String> {
        if !self.line_interval_mm.is_finite() || !(0.01..=10.0).contains(&self.line_interval_mm) {
            return Err("fill line interval must be between 0.01 and 10 mm".into());
        }
        if !self.angle_deg.is_finite() || !(-360.0..=360.0).contains(&self.angle_deg) {
            return Err("fill angle must be between -360 and 360 degrees".into());
        }
        Ok(())
    }
}

pub const PALETTE: [[u8; 3]; 12] = [
    [0, 0, 0],
    [0, 0, 255],
    [255, 0, 0],
    [0, 170, 0],
    [255, 140, 0],
    [170, 0, 170],
    [0, 170, 170],
    [200, 170, 0],
    [128, 128, 128],
    [120, 60, 20],
    [255, 80, 160],
    [60, 60, 140],
];

pub fn palette_color(index: usize) -> [u8; 3] {
    PALETTE[index % PALETTE.len()]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub color: [u8; 3], // RGB, display only
    pub mode: LayerMode,
    /// Processing shared by every raster image assigned to an Image layer.
    #[serde(default)]
    pub image_settings: crate::RasterSettings,
    /// Hatch settings shared by all vector shapes on a Fill layer.
    #[serde(default)]
    pub fill_settings: FillSettings,
    /// Signed path offset in millimeters applied to closed Line contours.
    #[serde(default)]
    pub kerf_offset_mm: f64,
    /// Optional uncut bridges for closed Line contours.
    #[serde(default)]
    pub tab_settings: TabSettings,
    pub power_mode: PowerMode,
    pub speed_mm_min: f64,  // mm/min
    pub power_percent: f64, // % of the machine maximum; clamped by MachineProfile
    pub passes: u32,
    pub output_enabled: bool,
}

impl Layer {
    pub fn new(id: LayerId, name: impl Into<String>, color: [u8; 3]) -> Layer {
        Layer {
            id,
            name: name.into(),
            color,
            mode: LayerMode::default(),
            image_settings: crate::RasterSettings::default(),
            fill_settings: FillSettings::default(),
            kerf_offset_mm: 0.0,
            tab_settings: TabSettings::default(),
            power_mode: PowerMode::default(),
            speed_mm_min: DEFAULT_SPEED_MM_MIN,
            power_percent: DEFAULT_POWER_PERCENT,
            passes: DEFAULT_PASSES,
            output_enabled: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{EPS, approx_eq};

    #[test]
    fn new_layer_has_conservative_defaults() {
        let layer = Layer::new(LayerId(7), "Cut", [255, 0, 0]);
        assert_eq!(layer.id, LayerId(7));
        assert_eq!(layer.name, "Cut");
        assert_eq!(layer.color, [255, 0, 0]);
        assert_eq!(layer.mode, LayerMode::Line);
        assert_eq!(layer.power_mode, PowerMode::M4Dynamic);
        assert!(approx_eq(layer.speed_mm_min, 1000.0, EPS));
        assert!(approx_eq(layer.power_percent, 10.0, EPS));
        assert_eq!(layer.passes, 1);
        assert!(layer.output_enabled);
    }

    #[test]
    fn enum_defaults() {
        assert_eq!(LayerMode::default(), LayerMode::Line);
        assert_eq!(PowerMode::default(), PowerMode::M4Dynamic);
    }

    #[test]
    fn palette_cycles() {
        assert_eq!(palette_color(0), PALETTE[0]);
        assert_eq!(palette_color(1), PALETTE[1]);
        assert_eq!(palette_color(PALETTE.len()), PALETTE[0]);
        assert_eq!(palette_color(PALETTE.len() + 2), PALETTE[2]);
    }

    #[test]
    fn palette_colors_are_distinct() {
        for (i, a) in PALETTE.iter().enumerate() {
            for b in &PALETTE[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }
}
use serde::{Deserialize, Serialize};
