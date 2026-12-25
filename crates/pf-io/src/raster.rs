//! Raster image decoding and metadata used by the canvas and tracing tools.

use std::io::Cursor;

use pf_core::GrayImage;

use crate::IoError;

/// Image dimensions and original bytes, kept embedded for portable projects.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterInfo {
    pub width_px: u32,
    pub height_px: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RasterImport {
    pub encoded: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
}

/// Decodes the image once to reject unsupported or excessively large files.
pub fn inspect_raster(bytes: &[u8]) -> Result<RasterInfo, IoError> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| IoError::Parse(format!("could not read raster image header: {error}")))?;
    let (width_px, height_px) = reader
        .into_dimensions()
        .map_err(|error| IoError::Parse(format!("could not decode raster image: {error}")))?;
    if width_px == 0 || height_px == 0 || u64::from(width_px) * u64::from(height_px) > 20_000_000 {
        return Err(IoError::Parse(
            "image dimensions are empty or exceed the 20-megapixel limit".into(),
        ));
    }
    image::load_from_memory(bytes)
        .map_err(|error| IoError::Parse(format!("could not decode raster image: {error}")))?;
    Ok(RasterInfo {
        width_px,
        height_px,
    })
}

pub fn import_raster(bytes: Vec<u8>) -> Result<RasterImport, IoError> {
    let info = inspect_raster(&bytes)?;
    Ok(RasterImport {
        encoded: bytes,
        width_px: info.width_px,
        height_px: info.height_px,
    })
}

/// Decodes an embedded or imported raster to grayscale engraving luminance.
/// Transparent pixels are composited onto white so they produce no laser power.
pub fn decode_raster_grayscale(bytes: &[u8]) -> Result<GrayImage, IoError> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| IoError::Parse(format!("could not decode raster image: {error}")))?
        .to_rgba8();
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 20_000_000 {
        return Err(IoError::Parse(
            "image dimensions are empty or exceed the 20-megapixel limit".into(),
        ));
    }
    let pixels = decoded
        .pixels()
        .map(|pixel| {
            let alpha = f64::from(pixel.0[3]) / 255.0;
            let composite = |channel: u8| f64::from(channel) * alpha + 255.0 * (1.0 - alpha);
            let luminance = 0.2126 * composite(pixel.0[0])
                + 0.7152 * composite(pixel.0[1])
                + 0.0722 * composite(pixel.0[2]);
            luminance.round().clamp(0.0, 255.0) as u8
        })
        .collect();
    GrayImage::new(width, height, pixels)
        .map_err(|error| IoError::Parse(format!("could not prepare raster image: {error}")))
}
