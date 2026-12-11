//! Image decoding adapter (Phase 4 scaffold — implementation lands with
//! the Phase 4 image agent): probe dimensions and load scaled RGBA
//! pixels behind Tide-owned types. `image`-crate types never appear in
//! this public API.

use std::path::Path;

/// Errors from image probing/decoding.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// Filesystem failure.
    #[error("image io error: {0}")]
    Io(String),
    /// Unsupported or corrupt image data.
    #[error("unsupported image: {0}")]
    Unsupported(String),
    /// Decoded image exceeds safety limits.
    #[error("image too large: {0}")]
    TooLarge(String),
}

/// Decoded RGBA8 pixels (row-major, 4 bytes per pixel).
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedImage {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Row-major RGBA bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

/// Probe `(width, height)` from the file header without decoding pixels.
pub fn probe_dimensions(_path: &Path) -> Result<(u32, u32), ImageError> {
    Err(ImageError::Unsupported("scaffold".to_owned()))
}

/// Decode and downscale to fit `max_w × max_h` (never upscales).
pub fn load_scaled(_path: &Path, _max_w: u32, _max_h: u32) -> Result<DecodedImage, ImageError> {
    Err(ImageError::Unsupported("scaffold".to_owned()))
}
