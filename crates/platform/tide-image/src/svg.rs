//! SVG / SVGZ detection and rasterization (behind the `svg`
//! feature; see `docs/plans/svg-support.md` §2.2–2.4).
//!
//! Detection is pure byte inspection and is always compiled, so the
//! feature-off build can still *recognize* SVG inputs and reject
//! them with [`ImageError::Unsupported`] instead of misrouting them
//! to the raster decoder. Rasterization uses `resvg`:
//!
//! - parsed with `resources_dir = None` and a strict `max_depth`;
//! - embedded `<image>` elements resolve **only** `data:` URIs
//!   (see [`resolve_image_string`]/[`resolve_image_data`]) —
//!   `file:`, relative and `http(s):` hrefs never touch the
//!   filesystem or the network;
//! - system fonts are loaded lazily, and only when the source
//!   actually contains a `<text>` element; font failure skips the
//!   text rather than failing the image;
//! - output is rasterized directly at the fitted target size
//!   (never upscaled past the intrinsic size), alpha is preserved
//!   by un-premultiplying tiny-skia's premultiplied output.
//!
//! Size caps: [`MAX_SVG_BYTES`] on the (compressed) input and
//! [`MAX_SVG_DECOMPRESSED_BYTES`] enforced *during* decompression:
//! the gzip stream is read through a `take(cap + 1)` limiter, so a
//! crafted payload whose ISIZE trailer lies (or wraps mod 2^32)
//! can never force an allocation past the cap before rejection —
//! usvg's whole-buffer `decompress_svgz` is deliberately not used
//! for the top-level decode.

use std::sync::{Arc, OnceLock};

use crate::data_uri::{self, MAX_DATA_URI_BYTES};
use crate::{
    DecodedImage, ImageError, SvgBackground, exceeds_pixel_cap, fitted_dimensions,
    scaled_dimensions,
};

/// Maximum accepted SVG input size in bytes (8 MiB), compressed
/// size for `.svgz`.
pub const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted gunzipped SVG size (32 MiB).
pub const MAX_SVG_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// Stricter than usvg's default nesting limit (1024).
const STRICT_MAX_DEPTH: u32 = 128;
/// Content-sniff window: `<svg` must appear within this many bytes.
pub(crate) const SNIFF_WINDOW: usize = 4096;

/// How an input was identified as SVG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SvgKind {
    /// Plain (uncompressed) SVG.
    Svg,
    /// Gzip-compressed SVG (`.svgz`).
    Svgz,
}

/// Classify solely by extension/mime hint (case-insensitive,
/// parameters after `;` ignored, `.svg`/`.svgz` suffixes accepted).
pub(crate) fn detect_hint(hint: Option<&str>) -> Option<SvgKind> {
    let hint = hint?.trim();
    let normalized = hint
        .split(';')
        .next()?
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "svg" | "svg+xml" | "image/svg" | "image/svg+xml" => Some(SvgKind::Svg),
        "svgz" => Some(SvgKind::Svgz),
        _ if normalized.ends_with(".svgz") => Some(SvgKind::Svgz),
        _ if normalized.ends_with(".svg") => Some(SvgKind::Svg),
        _ => None,
    }
}

/// Classify by content sniffing: gzip magic ⇒ SVGZ; otherwise
/// `<svg` within the first [`SNIFF_WINDOW`] bytes (which skips any
/// BOM, whitespace, XML declaration, comments or doctype) ⇒ SVG.
pub(crate) fn sniff(bytes: &[u8]) -> Option<SvgKind> {
    if is_gzip(bytes) {
        return Some(SvgKind::Svgz);
    }
    let window = &bytes[..bytes.len().min(SNIFF_WINDOW)];
    find_subslice(window, b"<svg").map(|_| SvgKind::Svg)
}

pub(crate) fn is_gzip(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// Full routing decision: hint first, else content sniff.
#[allow(dead_code)] // used by lib.rs routing; kept for tests/callers
pub(crate) fn detect(bytes: &[u8], hint: Option<&str>) -> Option<SvgKind> {
    detect_hint(hint).or_else(|| sniff(bytes))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(feature = "svg")]
fn source_has_text(bytes: &[u8]) -> bool {
    find_subslice(bytes, b"<text").is_some() || find_subslice(bytes, b"<tspan").is_some()
}

/// Lazily-loaded system font resolver, shared process-wide. Only
/// consulted for documents containing `<text>`; constructing it
/// loads nothing (fontdb itself also defers the scan until a glyph
/// is requested).
#[cfg(feature = "svg")]
static SYSTEM_FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
/// Empty resolver for documents without text (the default).
#[cfg(feature = "svg")]
static NO_FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();

#[cfg(feature = "svg")]
fn font_resolver(source: &[u8]) -> &'static resvg::usvg::FontdbResolver {
    if source_has_text(source) {
        SYSTEM_FONTS.get_or_init(resvg::usvg::FontdbResolver::system)
    } else {
        NO_FONTS.get_or_init(|| {
            resvg::usvg::FontdbResolver::new(|| Arc::new(resvg::usvg::fontdb::Database::new()))
        })
    }
}

/// Gunzip an `.svgz` payload with the decompressed cap enforced
/// *during* streaming reads (see the module docs): at most
/// `MAX_SVG_DECOMPRESSED_BYTES + 1` bytes are ever read into the
/// output buffer, so a forged ISIZE trailer wrapping mod 2^32
/// cannot force a multi-GiB allocation before rejection.
#[cfg(feature = "svg")]
fn gunzip_capped(bytes: &[u8]) -> Result<Vec<u8>, ImageError> {
    use std::io::Read;
    let mut limited =
        flate2::read::GzDecoder::new(bytes).take(MAX_SVG_DECOMPRESSED_BYTES as u64 + 1);
    let mut decompressed = Vec::new();
    limited
        .read_to_end(&mut decompressed)
        .map_err(|err| ImageError::Unsupported(format!("invalid SVGZ: {err}")))?;
    if decompressed.len() > MAX_SVG_DECOMPRESSED_BYTES {
        return Err(ImageError::TooLarge(format!(
            "decompressed SVG exceeds {} bytes",
            MAX_SVG_DECOMPRESSED_BYTES
        )));
    }
    Ok(decompressed)
}

/// Embedded-image resolution for `data:` URLs. usvg has already
/// base64-decoded the payload by the time this runs; the decoded
/// size is bounded by the containing document's
/// [`MAX_SVG_BYTES`] cap, and we enforce [`MAX_DATA_URI_BYTES`]
/// here before classifying the bytes.
#[cfg(feature = "svg")]
fn resolve_image_data(
    mime: &str,
    data: Arc<Vec<u8>>,
    opt: &resvg::usvg::Options,
    resolvers: &resvg::usvg::Resolvers<'_>,
) -> Option<resvg::usvg::ImageKind> {
    if data.len() > MAX_DATA_URI_BYTES {
        return None;
    }
    image_kind_from_bytes(mime, data, opt, resolvers)
}

/// Embedded-image resolution for non-`data:` href strings (and as a
/// fallback for data URIs usvg does not route to `resolve_data`).
/// **Only** `data:` URIs are honored, decoded with Tide's own
/// capped decoder; every other href — `file:`, relative paths,
/// `http(s):` — is rejected without any I/O.
#[cfg(feature = "svg")]
fn resolve_image_string(
    href: &str,
    opt: &resvg::usvg::Options,
    resolvers: &resvg::usvg::Resolvers<'_>,
) -> Option<resvg::usvg::ImageKind> {
    let href = href.trim();
    if href.len() < 5 || !href[..5].eq_ignore_ascii_case("data:") {
        return None;
    }
    let decoded = data_uri::decode_data_uri_capped(href, MAX_DATA_URI_BYTES).ok()?;
    image_kind_from_bytes(&decoded.mime, Arc::new(decoded.data), opt, resolvers)
}

/// Classify embedded image bytes (already size-capped) into a
/// usvg [`resvg::usvg::ImageKind`], probing raster dimensions so a
/// tiny compressed payload cannot expand into an unbounded bitmap.
#[cfg(feature = "svg")]
fn image_kind_from_bytes(
    mime: &str,
    data: Arc<Vec<u8>>,
    opt: &resvg::usvg::Options,
    resolvers: &resvg::usvg::Resolvers<'_>,
) -> Option<resvg::usvg::ImageKind> {
    use resvg::usvg::ImageKind;

    let mime = mime.trim().to_ascii_lowercase();
    let is_svg = is_gzip(&data) || sniff(&data) == Some(SvgKind::Svg) || mime.contains("svg");
    if is_svg {
        return parse_embedded_svg(&data, opt, resolvers).map(ImageKind::SVG);
    }

    let raster = raster_kind(&mime, &data)?;
    // Probe before handing the bytes to the renderer: resvg will
    // decode the full bitmap, so enforce the pixel cap here.
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(data.as_slice()))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if w == 0 || h == 0 || exceeds_pixel_cap(w, h) {
        return None;
    }
    Some(match raster {
        RasterKind::Jpeg => ImageKind::JPEG(data),
        RasterKind::Png => ImageKind::PNG(data),
        RasterKind::Gif => ImageKind::GIF(data),
        RasterKind::Webp => ImageKind::WEBP(data),
    })
}

#[cfg(feature = "svg")]
enum RasterKind {
    Jpeg,
    Png,
    Gif,
    Webp,
}

/// Identify a raster format by magic bytes first, then media type.
#[cfg(feature = "svg")]
fn raster_kind(mime: &str, data: &[u8]) -> Option<RasterKind> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(RasterKind::Png);
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Some(RasterKind::Jpeg);
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(RasterKind::Gif);
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some(RasterKind::Webp);
    }
    match mime {
        "image/png" | "image/x-png" => Some(RasterKind::Png),
        "image/jpeg" | "image/jpg" => Some(RasterKind::Jpeg),
        "image/gif" => Some(RasterKind::Gif),
        "image/webp" => Some(RasterKind::Webp),
        _ => None,
    }
}

/// Maximum `data:`-URI SVG nesting depth (embedded SVG inside
/// embedded SVG …). Each level's payload is smaller than its
/// parent's, but a document can still nest thousands of tiny
/// wrappers, so depth is capped explicitly on the resolver thread.
#[cfg(feature = "svg")]
const MAX_EMBEDDED_SVG_DEPTH: usize = 8;

#[cfg(feature = "svg")]
thread_local! {
    static EMBEDDED_SVG_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Parse a nested SVG (from a `data:` URI) under the same caps and
/// resolvers as the top-level document, with an explicit depth
/// bound (see [`MAX_EMBEDDED_SVG_DEPTH`]).
#[cfg(feature = "svg")]
fn parse_embedded_svg(
    data: &[u8],
    opt: &resvg::usvg::Options,
    resolvers: &resvg::usvg::Resolvers<'_>,
) -> Option<resvg::usvg::Tree> {
    if data.len() > MAX_SVG_BYTES {
        return None;
    }
    let depth = EMBEDDED_SVG_DEPTH.with(|d| {
        let next = d.get() + 1;
        d.set(next);
        next
    });
    if depth > MAX_EMBEDDED_SVG_DEPTH {
        EMBEDDED_SVG_DEPTH.with(|d| d.set(d.get() - 1));
        return None;
    }
    let result = parse_embedded_svg_inner(data, opt, resolvers);
    EMBEDDED_SVG_DEPTH.with(|d| d.set(d.get() - 1));
    result
}

#[cfg(feature = "svg")]
fn parse_embedded_svg_inner(
    data: &[u8],
    opt: &resvg::usvg::Options,
    resolvers: &resvg::usvg::Resolvers<'_>,
) -> Option<resvg::usvg::Tree> {
    let plain;
    let bytes: &[u8] = if is_gzip(data) {
        plain = gunzip_capped(data).ok()?;
        &plain
    } else {
        data
    };
    resvg::usvg::Tree::from_data_nested(bytes, opt, resolvers).ok()
}

/// Convert tiny-skia's premultiplied RGBA into straight-alpha RGBA
/// in place. Fully transparent pixels become `(0, 0, 0, 0)`;
/// opaque pixels are unchanged.
pub(crate) fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 {
            px.copy_from_slice(&[0, 0, 0, 0]);
        } else if a < 255 {
            for c in px[..3].iter_mut() {
                let v = (u32::from(*c) * 255 + a / 2) / a;
                *c = v.min(255) as u8;
            }
        }
    }
}

/// Composite straight-alpha RGBA pixels source-over an opaque
/// background colour, in place, setting every alpha to 255.
///
/// The math is straight-alpha source-over on un-premultiplied
/// colours (the pixels have already been through
/// [`unpremultiply`]): for a source channel `src` at alpha `a`
/// over background channel `bg`,
/// `out = (src * a + bg * (255 - a) + 127) / 255` (rounded to
/// nearest). The endpoints are exact: `a == 255` keeps `src`
/// unchanged and `a == 0` yields exactly `bg`. Compositing the
/// premultiplied pixmap directly would be equivalent, but doing
/// it here on straight alpha keeps one obvious place where the
/// baked colour is applied.
pub(crate) fn composite_over_opaque(rgba: &mut [u8], background: [u8; 3]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(px[3]);
        if alpha == 255 {
            continue;
        }
        if alpha == 0 {
            px.copy_from_slice(&[background[0], background[1], background[2], 255]);
            continue;
        }
        for (channel, bg) in px[..3].iter_mut().zip(background) {
            let src = u32::from(*channel);
            let bg = u32::from(bg);
            *channel = ((src * alpha + bg * (255 - alpha) + 127) / 255) as u8;
        }
        px[3] = 255;
    }
}

/// Rasterize SVG/SVGZ bytes to fit `max_w × max_h`. An
/// [`SvgBackground::Opaque`] background is baked in after
/// un-premultiplying (see [`composite_over_opaque`]);
/// [`SvgBackground::Theme`] preserves alpha.
#[cfg(feature = "svg")]
pub(crate) fn load_scaled_svg(
    bytes: &[u8],
    max_w: u32,
    max_h: u32,
    background: SvgBackground,
    fill_viewport: bool,
) -> Result<DecodedImage, ImageError> {
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);
    if bytes.len() > MAX_SVG_BYTES {
        return Err(ImageError::TooLarge(format!(
            "SVG is {} bytes, limit is {MAX_SVG_BYTES} bytes",
            bytes.len()
        )));
    }

    // Decode by magic, not by hint: a gzip payload is gunzipped
    // (with caps) whatever the caller called it.
    let plain;
    let source: &[u8] = if is_gzip(bytes) {
        plain = gunzip_capped(bytes)?;
        &plain
    } else {
        bytes
    };

    let options = resvg::usvg::Options {
        resources_dir: None,
        max_depth: STRICT_MAX_DEPTH,
        ..Default::default()
    };
    let resolvers = resvg::usvg::Resolvers {
        image_href: resvg::usvg::ImageHrefResolver {
            resolve_data: Box::new(resolve_image_data),
            resolve_string: Box::new(resolve_image_string),
        },
        font: font_resolver(source),
    };
    let tree = resvg::usvg::Tree::from_data(source, &options, &resolvers)
        .map_err(|err| ImageError::Unsupported(format!("invalid SVG: {err}")))?;

    let size = tree.size();
    let (iw, ih) = (size.width(), size.height());
    if !iw.is_finite() || !ih.is_finite() || iw <= 0.0 || ih <= 0.0 {
        return Err(ImageError::Unsupported(format!(
            "SVG has no positive intrinsic size ({iw}x{ih})"
        )));
    }
    let to_dim = |v: f32| v.ceil().clamp(1.0, u32::MAX as f32) as u32;
    let fit = if fill_viewport {
        scaled_dimensions
    } else {
        fitted_dimensions
    };
    let (target_w, target_h) = fit(to_dim(iw), to_dim(ih), max_w, max_h);
    if exceeds_pixel_cap(target_w, target_h) {
        return Err(ImageError::TooLarge(format!(
            "rendered SVG would be {target_w}x{target_h}, limit is {} pixels",
            crate::MAX_PIXELS
        )));
    }

    // Rasterize the paths at the output resolution without stretching
    // a bitmap of the SVG's declared intrinsic size.
    let scale = (target_w as f32 / iw).min(target_h as f32 / ih);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h).ok_or_else(|| {
        ImageError::TooLarge(format!("could not allocate {target_w}x{target_h} pixmap"))
    })?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.data().to_vec();
    unpremultiply(&mut rgba);
    if let Some(rgb) = background.rgb() {
        composite_over_opaque(&mut rgba, rgb);
    }
    Ok(DecodedImage {
        width: target_w,
        height: target_h,
        rgba,
    })
}

/// Decompress `.svgz` bytes to their XML text (behind the `svg`
/// feature; see `read_svg_text` in `lib.rs`): the same capped
/// gunzip the rasterizer uses, then strict UTF-8 decoding.
#[cfg(feature = "svg")]
pub(crate) fn svgz_to_text(bytes: &[u8]) -> Result<String, ImageError> {
    let plain = gunzip_capped(bytes)?;
    String::from_utf8(plain)
        .map_err(|err| ImageError::Unsupported(format!("decompressed SVG is not UTF-8: {err}")))
}

/// Feature-off stub for [`svgz_to_text`].
#[cfg(not(feature = "svg"))]
pub(crate) fn svgz_to_text(_bytes: &[u8]) -> Result<String, ImageError> {
    Err(ImageError::Unsupported(
        "SVG support is not enabled (build tide-image with the `svg` feature)".into(),
    ))
}

/// Feature-off stub: SVG inputs are recognized by callers via
/// [`detect`] and rejected here.
#[cfg(not(feature = "svg"))]
pub(crate) fn load_scaled_svg(
    bytes: &[u8],
    _max_w: u32,
    _max_h: u32,
    _background: SvgBackground,
    _fill_viewport: bool,
) -> Result<DecodedImage, ImageError> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(ImageError::TooLarge(format!(
            "SVG is {} bytes, limit is {MAX_SVG_BYTES} bytes",
            bytes.len()
        )));
    }
    Err(ImageError::Unsupported(
        "SVG support is not enabled (build tide-image with the `svg` feature)".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#ff0000"/></svg>"##;

    #[test]
    fn hint_classification() {
        assert_eq!(detect_hint(Some("svg")), Some(SvgKind::Svg));
        assert_eq!(detect_hint(Some("SVG")), Some(SvgKind::Svg));
        assert_eq!(detect_hint(Some(".svg")), Some(SvgKind::Svg));
        assert_eq!(detect_hint(Some("fig.SVG")), Some(SvgKind::Svg));
        assert_eq!(detect_hint(Some("image/svg+xml")), Some(SvgKind::Svg));
        assert_eq!(detect_hint(Some("image/svg")), Some(SvgKind::Svg));
        assert_eq!(
            detect_hint(Some("image/svg+xml;charset=utf-8")),
            Some(SvgKind::Svg)
        );
        assert_eq!(detect_hint(Some("svgz")), Some(SvgKind::Svgz));
        assert_eq!(detect_hint(Some("fig.SVGZ")), Some(SvgKind::Svgz));
        assert_eq!(detect(bytes_png(), Some("svg")), Some(SvgKind::Svg));
        assert_eq!(
            detect(SVG, Some("png")),
            Some(SvgKind::Svg),
            "sniff wins over raster hint"
        );
        assert_eq!(detect(bytes_png(), Some("png")), None);
        assert_eq!(detect(bytes_png(), None), None);
    }

    fn bytes_png() -> &'static [u8] {
        b"\x89PNG\r\n\x1a\nrest-of-png"
    }

    #[test]
    fn sniffing() {
        assert_eq!(sniff(SVG), Some(SvgKind::Svg));
        assert_eq!(
            sniff(b"\xef\xbb\xbf  \n<svg></svg>"),
            Some(SvgKind::Svg),
            "BOM + whitespace"
        );
        assert_eq!(
            sniff(b"<?xml version=\"1.0\"?>\n<!-- c --><svg></svg>"),
            Some(SvgKind::Svg)
        );
        assert_eq!(
            sniff(b"\x1f\x8b\x08\x00rest"),
            Some(SvgKind::Svgz),
            "gzip magic"
        );
        assert_eq!(sniff(bytes_png()), None);
        assert_eq!(sniff(b""), None);
        // `<svg` beyond the 4 KiB window is not sniffed.
        let mut far = vec![b' '; SNIFF_WINDOW];
        far.extend_from_slice(b"<svg></svg>");
        assert_eq!(sniff(&far), None);
    }

    #[test]
    fn composite_over_opaque_endpoints_and_midpoint() {
        // Fully transparent becomes exactly the background, opaque.
        let mut px = vec![9, 8, 7, 0];
        composite_over_opaque(&mut px, [17, 34, 51]);
        assert_eq!(px, vec![17, 34, 51, 255]);
        // Fully opaque is unchanged.
        let mut px = vec![10, 20, 30, 255];
        composite_over_opaque(&mut px, [17, 34, 51]);
        assert_eq!(px, vec![10, 20, 30, 255], "opaque unchanged");
        // Half-transparent straight red over white:
        // r = (255*128 + 255*127 + 127)/255 = 255,
        // g = b = (0*128 + 255*127 + 127)/255 = 127.
        let mut px = vec![255, 0, 0, 128];
        composite_over_opaque(&mut px, [255, 255, 255]);
        assert_eq!(px, vec![255, 127, 127, 255]);
    }

    #[test]
    fn unpremultiply_round_trips() {
        // Premultiplied (128, 0, 0, 128) is straight red at 50% alpha.
        let mut px = vec![128, 0, 0, 128];
        unpremultiply(&mut px);
        assert_eq!(px, vec![255, 0, 0, 128]);
        let mut px = vec![10, 20, 30, 0];
        unpremultiply(&mut px);
        assert_eq!(px, vec![0, 0, 0, 0]);
        let mut px = vec![10, 20, 30, 255];
        unpremultiply(&mut px);
        assert_eq!(px, vec![10, 20, 30, 255], "opaque unchanged");
    }
}
