//! Image decoding adapter: probe dimensions and load scaled RGBA
//! pixels behind Tide-owned types. `image`-crate types never appear in
//! this public API.
//!
//! Safety: this crate only reads local files supplied by callers — it
//! never fetches remote content. Before any pixel decode it validates
//! the file size against [`MAX_FILE_BYTES`] and the claimed pixel
//! count against [`MAX_PIXELS`]; corrupt or truncated data is an error
//! ([`ImageError::Unsupported`]), never a panic.
//!
//! SVG/SVGZ inputs (detected by extension/mime hint or content
//! sniffing, behind the off-by-default `svg` cargo feature) are
//! rasterized with `resvg` — see the `svg` module. Decoded pixels
//! are straight-alpha RGBA in all paths: raster formats keep the
//! alpha the decoder produced, and SVG output is un-premultiplied
//! with alpha preserved (no baked background) unless the caller
//! passes an opaque [`SvgBackground`] to
//! [`load_scaled_with_background`] /
//! [`load_scaled_bytes_with_background`], in which case SVG pixels
//! are composited over that colour (raster paths are unaffected).

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

mod svg;

pub mod data_uri;

pub use data_uri::{DecodedDataUri, MAX_DATA_URI_BYTES, decode_data_uri};
pub use svg::{MAX_SVG_BYTES, MAX_SVG_DECOMPRESSED_BYTES};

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

/// Background to composite rasterized SVG pixels over.
///
/// [`SvgBackground::Theme`] (the default) preserves alpha, so the
/// terminal's own background shows through transparent SVG areas.
/// [`SvgBackground::Opaque`] bakes an opaque RGB colour behind the
/// SVG: after rasterization each pixel is composited source-over
/// that colour on straight (un-premultiplied) alpha and the output
/// alpha is 255 everywhere. The background applies to the SVG path
/// only — raster (PNG/JPEG/…) inputs are never altered by it.
///
/// This type deliberately knows nothing about Tide's theme or config
/// crates: callers parse their configured string with
/// [`SvgBackground::parse`] (the composition root in
/// `tide-bootstrap` does this for `editor.svg_background`, whose
/// validation in `tide-config-model` is the gatekeeper; an invalid
/// string reaching [`SvgBackground::parse`] yields `None` and
/// callers fall back to [`SvgBackground::Theme`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SvgBackground {
    /// Preserve alpha (terminal background shows through).
    #[default]
    Theme,
    /// Composite over this opaque RGB colour; output is opaque.
    Opaque([u8; 3]),
}

impl SvgBackground {
    /// Parse a configured background string: `"theme"`, `"white"`,
    /// or `"black"` (case-insensitive, surrounding whitespace
    /// ignored), or `"#rrggbb"` (exactly six hex digits, either
    /// case). Returns `None` for anything else. Mirrors the
    /// `editor.svg_background` validation in `tide-config-model`,
    /// which remains the gatekeeper for loaded configuration.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("theme") {
            return Some(Self::Theme);
        }
        if value.eq_ignore_ascii_case("white") {
            return Some(Self::Opaque([255, 255, 255]));
        }
        if value.eq_ignore_ascii_case("black") {
            return Some(Self::Opaque([0, 0, 0]));
        }
        let hex = value.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |pair: &str| u8::from_str_radix(pair, 16).ok();
        Some(Self::Opaque([
            channel(&hex[0..2])?,
            channel(&hex[2..4])?,
            channel(&hex[4..6])?,
        ]))
    }

    /// The opaque RGB colour, or `None` for [`SvgBackground::Theme`]
    /// (alpha preserved, nothing baked).
    #[must_use]
    pub const fn rgb(self) -> Option<[u8; 3]> {
        match self {
            Self::Theme => None,
            Self::Opaque(rgb) => Some(rgb),
        }
    }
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

fn check_file_size(path: &Path) -> Result<u64, ImageError> {
    let metadata = std::fs::metadata(path).map_err(|err| ImageError::Io(err.to_string()))?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(ImageError::TooLarge(format!(
            "file is {} bytes, limit is {MAX_FILE_BYTES} bytes",
            metadata.len()
        )));
    }
    Ok(metadata.len())
}

/// Read up to the SVG sniff window of header bytes; any I/O
/// failure simply means "not sniffed as SVG" so the regular path
/// reports the real error.
fn sniff_path_is_svg(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = vec![0u8; svg::SNIFF_WINDOW];
    let mut read = 0;
    while read < header.len() {
        match file.read(&mut header[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return false,
        }
    }
    svg::sniff(&header[..read]).is_some()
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
    scaled_dimensions(width, height, max_w, max_h)
}

// Fit a positive rectangle to the bounds in either direction.
fn scaled_dimensions(width: u32, height: u32, max_w: u32, max_h: u32) -> (u32, u32) {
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

/// Shared post-decode tail for raster inputs: pixel-cap re-check,
/// straight-alpha RGBA (alpha preserved exactly as decoded), and
/// aspect-preserving downscale into `max_w × max_h`.
fn fit_dynamic(
    decoded: image::DynamicImage,
    max_w: u32,
    max_h: u32,
) -> Result<DecodedImage, ImageError> {
    let (width, height) = (decoded.width(), decoded.height());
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

/// Decode and downscale to fit `max_w × max_h` (never upscales).
///
/// A zero `max_w` or `max_h` is clamped to 1. The claimed pixel count
/// is checked against [`MAX_PIXELS`] from the header *before* decoding
/// any pixels (via a first open/`into_dimensions`, since
/// `ImageReader::into_dimensions` consumes the reader and there is no
/// non-consuming `dimensions()` in `image` 0.25).
///
/// SVG/SVGZ files (by extension, or by sniffing the first 4 KiB for
/// extensionless files) are rasterized by the `svg` module instead;
/// with the `svg` feature off they are [`ImageError::Unsupported`].
///
/// # Errors
///
/// [`ImageError::Io`] for filesystem failures (including a missing
/// file), [`ImageError::TooLarge`] when the file exceeds
/// [`MAX_FILE_BYTES`] (or [`MAX_SVG_BYTES`] for SVG) or the image
/// exceeds [`MAX_PIXELS`], and [`ImageError::Unsupported`] when the
/// data is corrupt, truncated, or in an unsupported format.
pub fn load_scaled(path: &Path, max_w: u32, max_h: u32) -> Result<DecodedImage, ImageError> {
    load_scaled_with_background(path, max_w, max_h, SvgBackground::Theme)
}

/// Like [`load_scaled`], but SVG/SVGZ inputs are composited over
/// `background` when it is [`SvgBackground::Opaque`] (see
/// [`SvgBackground`]); raster inputs ignore `background` entirely.
///
/// # Errors
///
/// Same as [`load_scaled`].
pub fn load_scaled_with_background(
    path: &Path,
    max_w: u32,
    max_h: u32,
    background: SvgBackground,
) -> Result<DecodedImage, ImageError> {
    load_with_svg_viewport(path, max_w, max_h, background, false)
}

/// Decode a file. With `fill_svg_viewport`, rasterize vector graphics directly
/// at the fitted display size, even when their declared dimensions are smaller.
/// Bitmap formats still only scale down.
pub fn load_with_svg_viewport(
    path: &Path,
    max_w: u32,
    max_h: u32,
    background: SvgBackground,
    fill_svg_viewport: bool,
) -> Result<DecodedImage, ImageError> {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    let file_len = check_file_size(path)?;

    let hint = path.extension().and_then(|ext| ext.to_str());
    if svg::detect_hint(hint).is_some() || sniff_path_is_svg(path) {
        if file_len > MAX_SVG_BYTES as u64 {
            return Err(ImageError::TooLarge(format!(
                "SVG is {file_len} bytes, limit is {MAX_SVG_BYTES} bytes"
            )));
        }
        let bytes = std::fs::read(path).map_err(|err| ImageError::Io(err.to_string()))?;
        return svg::load_scaled_svg(&bytes, max_w, max_h, background, fill_svg_viewport);
    }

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
    fit_dynamic(decoded, max_w, max_h)
}

/// Decode in-memory image bytes and downscale to fit
/// `max_w × max_h` (never upscales), mirroring [`load_scaled`]
/// without touching the filesystem.
///
/// Format detection: `hint` is an extension (`"svg"`, `".png"`, …)
/// or media type (`"image/svg+xml"`, …), case-insensitive; it is
/// consulted first, then the bytes are sniffed (gzip magic ⇒ SVGZ;
/// `<svg` within the first 4 KiB ⇒ SVG). SVG inputs are rasterized
/// by the `svg` module (subject to [`MAX_SVG_BYTES`] /
/// [`MAX_SVG_DECOMPRESSED_BYTES`]); with the `svg` feature off they
/// are [`ImageError::Unsupported`]. Raster inputs are capped at
/// [`MAX_FILE_BYTES`] bytes and [`MAX_PIXELS`] pixels, header first.
///
/// Returned pixels are straight-alpha RGBA with alpha preserved.
///
/// # Errors
///
/// [`ImageError::TooLarge`] when a size/pixel cap is exceeded, and
/// [`ImageError::Unsupported`] when the data is corrupt, truncated,
/// or in an unsupported format. Never panics on malformed input.
pub fn load_scaled_bytes(
    bytes: &[u8],
    hint: Option<&str>,
    max_w: u32,
    max_h: u32,
) -> Result<DecodedImage, ImageError> {
    load_scaled_bytes_with_background(bytes, hint, max_w, max_h, SvgBackground::Theme)
}

/// Like [`load_scaled_bytes`], but SVG/SVGZ inputs are composited
/// over `background` when it is [`SvgBackground::Opaque`] (see
/// [`SvgBackground`]); raster inputs ignore `background` entirely.
///
/// # Errors
///
/// Same as [`load_scaled_bytes`].
pub fn load_scaled_bytes_with_background(
    bytes: &[u8],
    hint: Option<&str>,
    max_w: u32,
    max_h: u32,
    background: SvgBackground,
) -> Result<DecodedImage, ImageError> {
    load_bytes_with_svg_viewport(bytes, hint, max_w, max_h, background, false)
}

/// In-memory counterpart to [`load_with_svg_viewport`].
pub fn load_bytes_with_svg_viewport(
    bytes: &[u8],
    hint: Option<&str>,
    max_w: u32,
    max_h: u32,
    background: SvgBackground,
    fill_svg_viewport: bool,
) -> Result<DecodedImage, ImageError> {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if svg::detect(bytes, hint).is_some() {
        return svg::load_scaled_svg(bytes, max_w, max_h, background, fill_svg_viewport);
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(ImageError::TooLarge(format!(
            "image is {} bytes, limit is {MAX_FILE_BYTES} bytes",
            bytes.len()
        )));
    }
    let open = || {
        image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| ImageError::Unsupported(err.to_string()))
    };
    let (claimed_w, claimed_h) = open()?.into_dimensions().map_err(map_image_err)?;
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
    let decoded = open()?.decode().map_err(map_image_err)?;
    fit_dynamic(decoded, max_w, max_h)
}

/// Read an SVG/SVGZ file's XML **text** (for a source view), as
/// opposed to its rasterized pixels.
///
/// The file is capped at [`MAX_SVG_BYTES`] bytes on disk. A gzip
/// payload (magic bytes, or an `.svgz` extension on a gzip file) is
/// decompressed under [`MAX_SVG_DECOMPRESSED_BYTES`] (behind the
/// `svg` feature; without it an `.svgz` is
/// [`ImageError::Unsupported`]) and must decode as UTF-8; a plain
/// file must itself be valid UTF-8. This is the composition root's
/// helper for preparing the initial buffer of an opened image file
/// (bootstrap); the app layer reads `.svg` directly and decompresses
/// `.svgz` for its own source view — neither path rasterizes here.
///
/// # Errors
///
/// [`ImageError::Io`] for filesystem failures (including a missing
/// file), [`ImageError::TooLarge`] when the compressed size or the
/// decompressed size exceeds its cap, and
/// [`ImageError::Unsupported`] when the payload is not gzip (for an
/// `.svgz` name), is corrupt gzip, or is not valid UTF-8.
pub fn read_svg_text(path: &Path) -> Result<String, ImageError> {
    let metadata = std::fs::metadata(path).map_err(|err| ImageError::Io(err.to_string()))?;
    if metadata.len() > MAX_SVG_BYTES as u64 {
        return Err(ImageError::TooLarge(format!(
            "SVG is {} bytes, limit is {MAX_SVG_BYTES} bytes",
            metadata.len()
        )));
    }
    let bytes = std::fs::read(path).map_err(|err| ImageError::Io(err.to_string()))?;
    let is_svgz_name = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svgz"));
    if svg::is_gzip(&bytes) {
        return svg::svgz_to_text(&bytes);
    }
    if is_svgz_name {
        return Err(ImageError::Unsupported(
            ".svgz file does not start with gzip magic".into(),
        ));
    }
    String::from_utf8(bytes)
        .map_err(|err| ImageError::Unsupported(format!("SVG text is not UTF-8: {err}")))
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

    #[test]
    fn svg_background_parse_named_and_hex_forms() {
        assert_eq!(SvgBackground::parse("theme"), Some(SvgBackground::Theme));
        assert_eq!(SvgBackground::parse(" Theme "), Some(SvgBackground::Theme));
        assert_eq!(
            SvgBackground::parse("white"),
            Some(SvgBackground::Opaque([255, 255, 255]))
        );
        assert_eq!(
            SvgBackground::parse("WHITE"),
            Some(SvgBackground::Opaque([255, 255, 255]))
        );
        assert_eq!(
            SvgBackground::parse("black"),
            Some(SvgBackground::Opaque([0, 0, 0]))
        );
        assert_eq!(
            SvgBackground::parse("#112233"),
            Some(SvgBackground::Opaque([0x11, 0x22, 0x33]))
        );
        assert_eq!(
            SvgBackground::parse("#AaBbCc"),
            Some(SvgBackground::Opaque([0xaa, 0xbb, 0xcc]))
        );
        assert_eq!(SvgBackground::Theme.rgb(), None);
        assert_eq!(SvgBackground::Opaque([1, 2, 3]).rgb(), Some([1, 2, 3]));
        assert_eq!(SvgBackground::default(), SvgBackground::Theme);
        for invalid in ["", "  ", "auto", "#fff", "#1122334", "#gggggg", "112233"] {
            assert_eq!(SvgBackground::parse(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn read_svg_text_plain_file() {
        let dir = unique_temp_dir("read-svg-text");
        let path = dir.join("fig.svg");
        std::fs::write(&path, b"<svg><rect/></svg>").expect("write svg");
        assert_eq!(
            read_svg_text(&path).expect("read plain svg"),
            "<svg><rect/></svg>"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_svg_text_missing_file_is_io() {
        let dir = unique_temp_dir("read-svg-missing");
        assert!(matches!(
            read_svg_text(&dir.join("nope.svg")),
            Err(ImageError::Io(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ----- SVG support (docs/plans/svg-support.md §6) -----

    #[cfg(feature = "svg")]
    fn px(img: &DecodedImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        img.rgba[i..i + 4].try_into().expect("pixel bytes")
    }

    #[cfg(feature = "svg")]
    fn png_bytes(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let buffer = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
            width,
            height,
            image::Rgba(pixel),
        );
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(buffer)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode PNG fixture");
        bytes.into_inner()
    }

    #[cfg(feature = "svg")]
    fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }

    #[cfg(feature = "svg")]
    fn base64_encode(data: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            out.push(ALPHABET[(n >> 18) as usize & 63] as char);
            out.push(ALPHABET[(n >> 12) as usize & 63] as char);
            out.push(if chunk.len() > 1 {
                ALPHABET[(n >> 6) as usize & 63] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[n as usize & 63] as char
            } else {
                '='
            });
        }
        out
    }

    /// Test-only `.svgz` encoder: gzip wrapping DEFLATE *stored*
    /// blocks, so fixtures need no compression crate.
    #[cfg(feature = "svg")]
    fn gzip_store(data: &[u8]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut table = [0u32; 256];
            for (i, entry) in table.iter_mut().enumerate() {
                let mut c = i as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xedb8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *entry = c;
            }
            let mut crc = !0u32;
            for &b in data {
                crc = table[((crc ^ u32::from(b)) & 0xff) as usize] ^ (crc >> 8);
            }
            !crc
        }
        let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 255];
        let mut chunks: Vec<&[u8]> = data.chunks(65_535).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len() - 1;
        for (i, chunk) in chunks.iter().enumerate() {
            out.push(if i == last { 1 } else { 0 }); // BFINAL, BTYPE=stored
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&crc32(data).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out
    }

    #[cfg(feature = "svg")]
    const RED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#ff0000"/></svg>"##;

    #[cfg(feature = "svg")]
    #[test]
    fn svg_opaque_rect_colours() {
        let img = load_scaled_bytes(RED_SVG, Some("svg"), 10, 10).expect("decode svg");
        assert_eq!((img.width, img.height), (4, 4));
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&img, 3, 3), [255, 0, 0, 255]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_transparent_background_alpha_preserved() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"></svg>"##;
        let img = load_scaled_bytes(svg, Some("image/svg+xml"), 10, 10).expect("decode svg");
        assert!(
            img.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 0]),
            "transparent pixels stay alpha 0, got {:?}",
            &img.rgba[..16]
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_background_bakes_opaque_white_black_and_hex() {
        // Fully transparent SVG: the baked background shows exactly,
        // opaque, for named white/black and a parsed #rrggbb colour.
        let empty = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"></svg>"##;
        for (value, expected) in [
            ("white", [255, 255, 255, 255]),
            ("black", [0, 0, 0, 255]),
            ("#112233", [0x11, 0x22, 0x33, 255]),
        ] {
            let background = SvgBackground::parse(value).expect("valid background");
            let img = load_scaled_bytes_with_background(empty, Some("svg"), 10, 10, background)
                .expect("decode svg over background");
            assert_eq!(px(&img, 0, 0), expected, "{value} origin");
            assert_eq!(px(&img, 3, 3), expected, "{value} far corner");
        }
        // Path-based loader bakes the same way.
        let dir = unique_temp_dir("svg-bg-file");
        let path = write_fixture(&dir, "empty.svg", empty);
        let img =
            load_scaled_with_background(&path, 10, 10, SvgBackground::Opaque([255, 255, 255]))
                .expect("decode svg file over white");
        assert_eq!(px(&img, 1, 1), [255, 255, 255, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_background_theme_and_default_preserve_alpha() {
        // Theme (and the delegating default loaders) keep alpha 0 —
        // the behaviour the renderer relies on for terminal-bg
        // show-through.
        let empty = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"></svg>"##;
        let img =
            load_scaled_bytes_with_background(empty, Some("svg"), 10, 10, SvgBackground::Theme)
                .expect("decode svg theme");
        assert!(
            img.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0, 0])
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_background_blends_semitransparent_over_white() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
        let img = load_scaled_bytes_with_background(
            svg,
            Some("svg"),
            10,
            10,
            SvgBackground::Opaque([255, 255, 255]),
        )
        .expect("decode semi-transparent svg over white");
        let p = px(&img, 0, 0);
        assert_eq!(p[3], 255, "baked output is opaque, got {p:?}");
        assert!(p[0] > 200, "red dominates, got {p:?}");
        assert!(
            (100..=160).contains(&p[1]) && (100..=160).contains(&p[2]),
            "green/blue are the ~50% white blend, got {p:?}"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_background_does_not_alter_raster_inputs() {
        // Baking is SVG-only: a transparent PNG keeps alpha 0 even
        // with an opaque background requested.
        let transparent = png_bytes(2, 2, [255, 0, 0, 0]);
        let img = load_scaled_bytes_with_background(
            &transparent,
            Some("png"),
            10,
            10,
            SvgBackground::Opaque([255, 255, 255]),
        )
        .expect("png bytes over background");
        assert_eq!(px(&img, 0, 0)[3], 0, "PNG alpha preserved");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_semitransparent_is_unpremultiplied() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
        let img = load_scaled_bytes(svg, None, 10, 10).expect("decode svg");
        let p = px(&img, 0, 0);
        assert!((100..=160).contains(&p[3]), "alpha ~50%, got {p:?}");
        assert!(p[0] > 200, "red un-premultiplied back to ~255, got {p:?}");
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_viewbox_only_uses_viewbox_size() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><rect width="8" height="4" fill="#0000ff"/></svg>"##;
        let img = load_scaled_bytes(svg, None, 100, 100).expect("decode svg");
        assert_eq!((img.width, img.height), (8, 4));
        assert_eq!(px(&img, 7, 3), [0, 0, 255, 255]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_fit_never_upscales_and_downscales() {
        let big = load_scaled_bytes(RED_SVG, Some("svg"), 10, 10).expect("no upscale");
        assert_eq!((big.width, big.height), (4, 4));
        let small = load_scaled_bytes(RED_SVG, Some("svg"), 2, 2).expect("downscale");
        assert_eq!((small.width, small.height), (2, 2));
        assert_eq!(px(&small, 1, 1), [255, 0, 0, 255]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn native_viewport_rasterizes_small_svg_at_display_resolution() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"><circle cx="12" cy="6" r="5" fill="red"/></svg>"#;
        let image =
            load_bytes_with_svg_viewport(svg, Some("svg"), 480, 480, SvgBackground::Theme, true)
                .expect("rasterize vector paths at the display size");
        assert_eq!((image.width, image.height), (480, 240));
        assert_eq!(px(&image, 240, 120), [255, 0, 0, 255]);
        assert_eq!(px(&image, 0, 0), [0; 4]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_extensionless_sniffed_from_bytes_and_file() {
        let img = load_scaled_bytes(RED_SVG, None, 10, 10).expect("sniffed bytes");
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        let dir = unique_temp_dir("svg-sniff-file");
        let path = write_fixture(&dir, "figure", RED_SVG);
        let img = load_scaled(&path, 10, 10).expect("sniffed file");
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_uppercase_extension() {
        let by_hint = load_scaled_bytes(RED_SVG, Some("SVG"), 10, 10).expect("hint SVG");
        assert_eq!(px(&by_hint, 0, 0), [255, 0, 0, 255]);
        let dir = unique_temp_dir("svg-upper");
        let path = write_fixture(&dir, "FIG.SVG", RED_SVG);
        let img = load_scaled(&path, 10, 10).expect("file .SVG");
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svgz_round_trip() {
        let gz = gzip_store(RED_SVG);
        for hint in [Some("svgz"), None] {
            let img = load_scaled_bytes(&gz, hint, 10, 10).expect("decode svgz");
            assert_eq!((img.width, img.height), (4, 4));
            assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
        }
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svgz_oversize_decompressed_rejected() {
        // One byte past the decompressed cap, stored (no real
        // compression) so the fixture is honest about its size and
        // the gzip ISIZE trailer agrees with it.
        let payload = vec![b'a'; MAX_SVG_DECOMPRESSED_BYTES + 1];
        let gz = gzip_store(&payload);
        assert!(
            matches!(
                load_scaled_bytes(&gz, Some("svgz"), 10, 10),
                Err(ImageError::TooLarge(_))
            ),
            "oversize gunzip must be TooLarge"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svgz_forged_isize_trailer_still_capped_by_streaming() {
        use std::io::Write;
        // A payload that really expands past the decompressed cap,
        // but whose gzip ISIZE trailer lies and claims 4 bytes.
        // The streaming cap must reject it regardless.
        let payload = vec![b'a'; MAX_SVG_DECOMPRESSED_BYTES + 1];
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&payload).expect("compress");
        let mut gz = encoder.finish().expect("finish");
        assert!(
            gz.len() < MAX_SVG_BYTES,
            "compressed fixture fits input cap"
        );
        let n = gz.len();
        gz[n - 4..].copy_from_slice(&4u32.to_le_bytes());
        assert!(
            matches!(
                load_scaled_bytes(&gz, Some("svgz"), 10, 10),
                Err(ImageError::TooLarge(_))
            ),
            "forged ISIZE must not bypass the streamed cap"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_doctype_billion_laughs_is_rejected() {
        // A billion-laughs chain (depth < 10 but exponentially many
        // references) must be rejected by the XML entity loop
        // detector as Unsupported rather than expanded.
        let refs = |name: &str| format!("&{name};").repeat(10);
        let mut dtd = String::from("<!DOCTYPE svg [<!ENTITY a \"lol\">");
        for (from, to) in [("a", "b"), ("b", "c"), ("c", "d"), ("d", "e"), ("e", "f")] {
            dtd.push_str(&format!("<!ENTITY {to} \"{}\">", refs(from)));
        }
        dtd.push_str("]>");
        let svg = format!(
            "{dtd}<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"><text x=\"0\" y=\"3\">&f;</text></svg>"
        );
        assert!(
            matches!(
                load_scaled_bytes(svg.as_bytes(), Some("svg"), 10, 10),
                Err(ImageError::Unsupported(_))
            ),
            "billion-laughs entity chain must be rejected, not expanded"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_embedded_png_data_uri_renders() {
        let b64 = base64_encode(&png_bytes(4, 4, [10, 20, 200, 255]));
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="data:image/png;base64,{b64}" x="0" y="0" width="4" height="4"/></svg>"##
        );
        let img = load_scaled_bytes(svg.as_bytes(), Some("svg"), 10, 10).expect("decode svg");
        let p = px(&img, 2, 2);
        assert!(
            p[0].abs_diff(10) <= 2
                && p[1].abs_diff(20) <= 2
                && p[2].abs_diff(200) <= 2
                && p[3] == 255,
            "embedded PNG pixel, got {p:?}"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_embedded_external_hrefs_are_never_loaded() {
        let dir = unique_temp_dir("svg-sec");
        // A real red PNG sitting where file:/relative hrefs point.
        let secret = write_png(&dir, "secret.png", 4, 4); // (200, 30, 60)
        let file_href = format!("file://{}", secret.display());
        let xlink_href = file_href.clone();
        let cases: Vec<String> = vec![
            format!(r#"<image href="{file_href}" x="0" y="0" width="4" height="4"/>"#),
            r#"<image href="secret.png" x="0" y="0" width="4" height="4"/>"#.to_string(),
            r#"<image href="http://127.0.0.1:1/secret.png" x="0" y="0" width="4" height="4"/>"#
                .into(),
            format!(
                r#"<image xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="{xlink_href}" x="0" y="0" width="4" height="4"/>"#
            ),
        ];
        for (i, image_el) in cases.iter().enumerate() {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#00ff00"/>{image_el}</svg>"##
            );
            // Exercise the file path: the SVG sits next to secret.png.
            let path = write_fixture(&dir, &format!("fig{i}.svg"), svg.as_bytes());
            let img = load_scaled(&path, 10, 10).expect("svg with rejected href still renders bg");
            assert_eq!(
                px(&img, 2, 2),
                [0, 255, 0, 255],
                "case {i} must show the green backdrop, not the secret image"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn garbage_with_svg_extension_is_unsupported() {
        assert!(matches!(
            load_scaled_bytes(b"this is not an svg", Some("svg"), 10, 10),
            Err(ImageError::Unsupported(_))
        ));
        let dir = unique_temp_dir("svg-garbage");
        let path = write_fixture(&dir, "bad.svg", b"this is not an svg");
        assert!(matches!(
            load_scaled(&path, 10, 10),
            Err(ImageError::Unsupported(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn oversize_svg_rejected() {
        let mut big = Vec::with_capacity(MAX_SVG_BYTES + 1);
        big.extend_from_slice(b"<svg xmlns=\"http://www.w3.org/2000/svg\">");
        big.resize(MAX_SVG_BYTES + 1, b' ');
        assert!(matches!(
            load_scaled_bytes(&big, Some("svg"), 10, 10),
            Err(ImageError::TooLarge(_))
        ));
        // Compressed-size cap also gates .svgz before decompression.
        let mut big_gz = vec![0x1f, 0x8b];
        big_gz.resize(MAX_SVG_BYTES + 1, b'x');
        assert!(matches!(
            load_scaled_bytes(&big_gz, Some("svgz"), 10, 10),
            Err(ImageError::TooLarge(_))
        ));
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_with_text_does_not_panic() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><text x="0" y="8" font-size="8" fill="#ffffff">Hi</text></svg>"##;
        let img =
            load_scaled_bytes(svg, Some("svg"), 40, 40).expect("text svg renders or skips text");
        assert_eq!((img.width, img.height), (20, 10));
    }

    #[cfg(feature = "svg")]
    #[test]
    fn data_uri_svg_end_to_end() {
        let uri = format!("data:image/svg+xml;base64,{}", base64_encode(RED_SVG));
        let decoded = decode_data_uri(&uri).expect("decode data uri");
        let img = load_scaled_bytes(&decoded.data, Some(&decoded.mime), 10, 10)
            .expect("decode decoded svg");
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);

        // Percent-encoded (utf8) form of the same document.
        let mut pct = String::from("data:image/svg+xml;utf8,");
        for &b in RED_SVG {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' {
                pct.push(b as char);
            } else {
                pct.push_str(&format!("%{b:02X}"));
            }
        }
        let decoded = decode_data_uri(&pct).expect("decode pct uri");
        let img =
            load_scaled_bytes(&decoded.data, Some(&decoded.mime), 10, 10).expect("decode pct svg");
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn load_scaled_bytes_raster_png_hint_and_alpha() {
        let transparent = png_bytes(2, 2, [255, 0, 0, 0]);
        let img = load_scaled_bytes(&transparent, Some("png"), 10, 10).expect("png bytes");
        assert_eq!(px(&img, 0, 0)[3], 0, "PNG alpha preserved");
        let opaque = png_bytes(2, 2, [200, 30, 60, 255]);
        let img = load_scaled_bytes(&opaque, None, 10, 10).expect("sniffed png bytes");
        assert_eq!(px(&img, 1, 1), [200, 30, 60, 255]);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn read_svg_text_svgz_decompresses() {
        let dir = unique_temp_dir("read-svgz-text");
        let path = write_fixture(&dir, "fig.svgz", &gzip_store(RED_SVG));
        assert_eq!(
            read_svg_text(&path).expect("read svgz text"),
            String::from_utf8_lossy(RED_SVG)
        );
        // A `.svgz`-named file that is not gzip is Unsupported, and
        // garbage (non-UTF-8) plain text is rejected, never lossy.
        let fake = write_fixture(&dir, "fake.svgz", b"not gzip");
        assert!(matches!(
            read_svg_text(&fake),
            Err(ImageError::Unsupported(_))
        ));
        let binary = write_fixture(&dir, "bin.svg", b"\xff\xfe<svg>");
        assert!(matches!(
            read_svg_text(&binary),
            Err(ImageError::Unsupported(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(feature = "svg"))]
    #[test]
    fn svg_is_unsupported_without_feature() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#ff0000"/></svg>"##;
        assert!(
            matches!(
                load_scaled_bytes(svg, Some("svg"), 10, 10),
                Err(ImageError::Unsupported(_))
            ),
            "hinted svg must be Unsupported with feature off"
        );
        assert!(
            matches!(
                load_scaled_bytes(svg, None, 10, 10),
                Err(ImageError::Unsupported(_))
            ),
            "sniffed svg must be Unsupported with feature off"
        );
        let dir = unique_temp_dir("svg-off");
        let path = dir.join("fig.svg");
        std::fs::write(&path, svg).expect("write svg fixture");
        assert!(matches!(
            load_scaled(&path, 10, 10),
            Err(ImageError::Unsupported(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
