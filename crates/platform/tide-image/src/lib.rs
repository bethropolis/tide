//! Image decoding adapter: probe dimensions and load scaled RGBA
//! pixels behind Tide-owned types. `image`-crate types never appear in
//! this public API.
//!
//! Safety: this crate only reads local files supplied by callers — it
//! never fetches remote content. Before any pixel decode it validates
//! the file size against [`MAX_FILE_BYTES`] and the claimed pixel
//! count against [`MAX_PIXELS`]; corrupt or truncated data is an error
//! ([`ImageError::Unsupported`]), never a panic.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

/// Maximum accepted input file size in bytes (32 MiB).
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum accepted pixel count (`width * height`) for decoding
/// (24 megapixels).
pub const MAX_PIXELS: u64 = 24_000_000;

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

/// Whether `width * height` exceeds [`MAX_PIXELS`].
fn exceeds_pixel_cap(width: u32, height: u32) -> bool {
    u64::from(width) * u64::from(height) > MAX_PIXELS
}

/// Maps an `image`-crate error onto Tide's taxonomy: I/O failures stay
/// I/O, decoder resource limits are too-large, and every decode/format
/// failure is unsupported-or-corrupt.
fn map_image_err(err: image::ImageError) -> ImageError {
    match &err {
        image::ImageError::IoError(source) => ImageError::Io(source.to_string()),
        image::ImageError::Limits(_) => ImageError::TooLarge(err.to_string()),
        _ => ImageError::Unsupported(err.to_string()),
    }
}

fn check_file_size(path: &Path) -> Result<(), ImageError> {
    let metadata = std::fs::metadata(path).map_err(|err| ImageError::Io(err.to_string()))?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(ImageError::TooLarge(format!(
            "file is {} bytes, limit is {MAX_FILE_BYTES} bytes",
            metadata.len()
        )));
    }
    Ok(())
}

fn open_guessed(path: &Path) -> Result<image::ImageReader<BufReader<File>>, ImageError> {
    let reader = image::ImageReader::open(path).map_err(|err| ImageError::Io(err.to_string()))?;
    reader
        .with_guessed_format()
        .map_err(|err| ImageError::Io(err.to_string()))
}

/// The fitted `(width, height)` for an image of `width` × `height`
/// inside `max_w` × `max_h`: unchanged when it already fits (never
/// upscales), otherwise scaled down preserving aspect ratio. Zero
/// maxima are clamped to 1 so the result is never empty.
fn fitted_dimensions(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if width == 0 || height == 0 || (width <= max_w && height <= max_h) {
        return (width.max(1), height.max(1));
    }
    // Whichever maximum is relatively tighter limits the scale; use
    // u64 cross-multiplication to compare without floats.
    if u64::from(max_w) * u64::from(height) <= u64::from(max_h) * u64::from(width) {
        let new_h =
            ((u64::from(height) * u64::from(max_w)) / u64::from(width)).clamp(1, u64::from(max_h));
        (max_w, new_h as u32)
    } else {
        let new_w =
            ((u64::from(width) * u64::from(max_h)) / u64::from(height)).clamp(1, u64::from(max_w));
        (new_w as u32, max_h)
    }
}

/// Probe `(width, height)` from the file header without decoding pixels.
///
/// Applies the [`MAX_FILE_BYTES`] size check, but deliberately not the
/// [`MAX_PIXELS`] cap: probing allocates no pixel buffer, and callers
/// need the claimed dimensions even for images [`load_scaled`] would
/// refuse to decode.
///
/// # Errors
///
/// [`ImageError::Io`] for filesystem failures (including a missing
/// file), [`ImageError::TooLarge`] when the file exceeds
/// [`MAX_FILE_BYTES`], and [`ImageError::Unsupported`] when the format
/// is unknown or the header is corrupt/truncated.
pub fn probe_dimensions(path: &Path) -> Result<(u32, u32), ImageError> {
    check_file_size(path)?;
    let (width, height) = open_guessed(path)?
        .into_dimensions()
        .map_err(map_image_err)?;
    if width == 0 || height == 0 {
        return Err(ImageError::Unsupported(format!(
            "zero-sized image ({width}x{height})"
        )));
    }
    Ok((width, height))
}

/// Decode and downscale to fit `max_w × max_h` (never upscales).
///
/// A zero `max_w` or `max_h` is clamped to 1. The claimed pixel count
/// is checked against [`MAX_PIXELS`] from the header *before* decoding
/// any pixels (via a first open/`into_dimensions`, since
/// `ImageReader::into_dimensions` consumes the reader and there is no
/// non-consuming `dimensions()` in `image` 0.25).
///
/// # Errors
///
/// [`ImageError::Io`] for filesystem failures (including a missing
/// file), [`ImageError::TooLarge`] when the file exceeds
/// [`MAX_FILE_BYTES`] or the image exceeds [`MAX_PIXELS`], and
/// [`ImageError::Unsupported`] when the data is corrupt, truncated, or
/// in an unsupported format.
pub fn load_scaled(path: &Path, max_w: u32, max_h: u32) -> Result<DecodedImage, ImageError> {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    check_file_size(path)?;

    // Pre-decode pixel-cap check from the header alone.
    let (claimed_w, claimed_h) = open_guessed(path)?
        .into_dimensions()
        .map_err(map_image_err)?;
    if claimed_w == 0 || claimed_h == 0 {
        return Err(ImageError::Unsupported(format!(
            "zero-sized image ({claimed_w}x{claimed_h})"
        )));
    }
    if exceeds_pixel_cap(claimed_w, claimed_h) {
        return Err(ImageError::TooLarge(format!(
            "image is {claimed_w}x{claimed_h} ({} pixels), limit is {MAX_PIXELS} pixels",
            u64::from(claimed_w) * u64::from(claimed_h)
        )));
    }

    let decoded = open_guessed(path)?.decode().map_err(map_image_err)?;
    let (width, height) = (decoded.width(), decoded.height());
    // Re-check after decode in case the file changed between opens.
    if exceeds_pixel_cap(width, height) {
        return Err(ImageError::TooLarge(format!(
            "decoded image is {width}x{height}, limit is {MAX_PIXELS} pixels"
        )));
    }

    let rgba = decoded.to_rgba8();
    if width <= max_w && height <= max_h {
        return Ok(DecodedImage {
            width,
            height,
            rgba: rgba.into_raw(),
        });
    }
    let (new_w, new_h) = fitted_dimensions(width, height, max_w, max_h);
    let resized =
        image::imageops::resize(&rgba, new_w, new_h, image::imageops::FilterType::Triangle);
    Ok(DecodedImage {
        width: new_w,
        height: new_h,
        rgba: resized.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "tide-image-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_png(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let buffer = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
            width,
            height,
            image::Rgba([200, 30, 60, 255]),
        );
        let image = image::DynamicImage::ImageRgba8(buffer);
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode PNG fixture");
        let path = dir.join(name);
        std::fs::write(&path, bytes.into_inner()).expect("write PNG fixture");
        path
    }

    #[test]
    fn probe_returns_header_dimensions() {
        let dir = unique_temp_dir("probe");
        let path = write_png(&dir, "tiny.png", 2, 3);
        assert_eq!(probe_dimensions(&path).expect("probe tiny PNG"), (2, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_scaled_returns_exact_size_when_under_max() {
        let dir = unique_temp_dir("exact");
        let path = write_png(&dir, "tiny.png", 2, 3);
        let decoded = load_scaled(&path, 10, 10).expect("decode under max");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 3);
        assert_eq!(decoded.rgba.len(), 2 * 3 * 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_scaled_downscales_and_never_upscales() {
        let dir = unique_temp_dir("downscale");
        let path = write_png(&dir, "square.png", 4, 4);
        let decoded = load_scaled(&path, 2, 2).expect("downscale");
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(decoded.rgba.len(), 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_scaled_clamps_zero_max_to_one() {
        let dir = unique_temp_dir("zero-max");
        let path = write_png(&dir, "tiny.png", 2, 3);
        let decoded = load_scaled(&path, 0, 0).expect("zero max clamps to 1x1");
        assert_eq!((decoded.width, decoded.height), (1, 1));
        assert_eq!(decoded.rgba.len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_io_error() {
        let dir = unique_temp_dir("missing");
        let path = dir.join("nope.png");
        assert!(
            matches!(probe_dimensions(&path), Err(ImageError::Io(_))),
            "probe of missing file must be Io"
        );
        assert!(
            matches!(load_scaled(&path, 10, 10), Err(ImageError::Io(_))),
            "load of missing file must be Io"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn garbage_bytes_are_unsupported() {
        let dir = unique_temp_dir("garbage");
        let path = dir.join("garbage.png");
        std::fs::write(&path, b"this is definitely not an image").expect("write garbage");
        assert!(
            matches!(probe_dimensions(&path), Err(ImageError::Unsupported(_))),
            "probe of garbage must be Unsupported"
        );
        assert!(
            matches!(load_scaled(&path, 10, 10), Err(ImageError::Unsupported(_))),
            "load of garbage must be Unsupported"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_png_is_an_error_not_a_panic() {
        let dir = unique_temp_dir("truncated");
        let path = write_png(&dir, "tiny.png", 4, 4);
        let bytes = std::fs::read(&path).expect("read PNG fixture");
        let truncated = dir.join("truncated.png");
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).expect("write truncated");
        assert!(load_scaled(&truncated, 10, 10).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pixel_cap_predicate() {
        assert!(
            !exceeds_pixel_cap(4_000, 6_000),
            "exactly at the cap is allowed"
        );
        assert!(exceeds_pixel_cap(4_001, 6_000));
        assert!(exceeds_pixel_cap(10_000, 3_000));
        assert!(!exceeds_pixel_cap(2, 3));
        assert!(!exceeds_pixel_cap(0, u32::MAX));
    }

    #[test]
    fn fitted_dimensions_preserves_aspect_and_fits() {
        assert_eq!(fitted_dimensions(4, 4, 2, 2), (2, 2));
        assert_eq!(fitted_dimensions(2, 3, 10, 10), (2, 3), "never upscales");
        assert_eq!(fitted_dimensions(100, 10, 50, 50), (50, 5));
        assert_eq!(fitted_dimensions(10, 100, 50, 50), (5, 50));
        assert_eq!(
            fitted_dimensions(2, 3, 0, 0),
            (1, 1),
            "zero max clamps to 1"
        );
    }
}
