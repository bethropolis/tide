//! SVG / opened-image app integration tests
//! (`docs/plans/svg-support.md` §2.5/§2.6/§6): `data:` destinations
//! reach the loader as `ImageSource::Data`, the data cache key is
//! collision-safe, and opened image files default to Preview with
//! the `p` toggle switching to the plain source view — read-only
//! in both.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::types::{FileKind, ImageLoader, ImageSource, MAX_DATA_URI_CHARS};
use crate::{Action, App, EditorMode};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-svg-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir temp dir");
    dir
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn char_key(c: char) -> TerminalEvent {
    key(KC::Char(c))
}

/// Loader recording every source it was asked to decode and
/// returning a fixed 2x2 opaque-red image.
fn recording_loader(seen: Arc<Mutex<Vec<ImageSource>>>) -> ImageLoader {
    Arc::new(move |source, _max_w, _max_h| {
        seen.lock().expect("seen lock").push(source.clone());
        Ok(tide_render_model::DecodedPixels {
            width: 2,
            height: 2,
            rgba: [255, 0, 0, 255].repeat(4),
        })
    })
}

/// Loader whose red shade encodes the (1-based) call number, so a
/// cache miss vs hit is observable in slot pixels.
fn counting_loader(counter: Arc<AtomicUsize>) -> ImageLoader {
    Arc::new(move |_source, _max_w, _max_h| {
        let call = counter.fetch_add(1, Ordering::SeqCst) + 1;
        let shade = u8::try_from(call).unwrap_or(u8::MAX);
        Ok(tide_render_model::DecodedPixels {
            width: 1,
            height: 1,
            rgba: vec![shade, 0, 0, 255],
        })
    })
}

fn bound_app(path: PathBuf, source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path),
        40,
        10,
    )
    .expect("bound app")
}

fn slot_pixels<'a>(
    app: &'a App<CropBuffer, PulldownParser>,
    destination: &str,
) -> Option<&'a tide_render_model::DecodedPixels> {
    app.view()
        .model
        .images
        .iter()
        .find(|slot| slot.destination == destination)
        .and_then(|slot| slot.pixels.as_ref())
}

fn first_slot_pixels(
    app: &App<CropBuffer, PulldownParser>,
) -> Option<tide_render_model::DecodedPixels> {
    app.view()
        .model
        .images
        .first()
        .and_then(|slot| slot.pixels.clone())
}

#[test]
fn data_uri_svg_destination_reaches_loader_as_data_source() {
    let dir = unique_temp_dir("data-svg");
    let uri = "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=";
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = bound_app(dir.join("doc.md"), &format!("![x]({uri})\n"))
        .with_image_loader(recording_loader(seen.clone()));

    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Data {
            uri: uri.to_owned()
        }],
        "loader receives the raw data: URI as ImageSource::Data"
    );
    assert!(
        slot_pixels(&app, uri).is_some(),
        "data: slot carries pixels"
    );

    // Second refresh is served from the data cache (no re-decode).
    app.handle_event(key(KC::Right)).expect("cursor move");
    assert_eq!(seen.lock().expect("seen lock").len(), 1, "cache hit");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn data_uri_percent_encoded_svg_reaches_loader() {
    let dir = unique_temp_dir("data-pct");
    let uri = "data:image/svg+xml;utf8,%3Csvg%3E%3C/svg%3E";
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), &format!("![x]({uri})\n"))
        .with_image_loader(recording_loader(seen.clone()));
    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Data {
            uri: uri.to_owned()
        }]
    );
    assert!(slot_pixels(&app, uri).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn data_cache_same_length_different_bytes_is_a_miss() {
    // Same byte length, same (len, hash)-shaped key space, different
    // payloads: the stored-URI equality check must make the second
    // destination a miss (its own pixels), and both must then hit.
    let dir = unique_temp_dir("data-collision");
    let uri_a = "data:image/svg+xml;base64,AAAA";
    let uri_b = "data:image/svg+xml;base64,AAAB";
    assert_eq!(uri_a.len(), uri_b.len());
    let counter = Arc::new(AtomicUsize::new(0));
    let mut app = bound_app(
        dir.join("doc.md"),
        &format!("![a]({uri_a})\n\n![b]({uri_b})\n"),
    )
    .with_image_loader(counting_loader(counter.clone()));

    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "both destinations decode"
    );
    assert_eq!(
        slot_pixels(&app, uri_a).expect("a pixels").pixel(0, 0),
        [1, 0, 0, 255]
    );
    assert_eq!(
        slot_pixels(&app, uri_b).expect("b pixels").pixel(0, 0),
        [2, 0, 0, 255]
    );

    app.handle_event(key(KC::Right)).expect("cursor move");
    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "both served from cache on refresh"
    );
    assert_eq!(
        slot_pixels(&app, uri_a).expect("a pixels").pixel(0, 0),
        [1, 0, 0, 255]
    );
    assert_eq!(
        slot_pixels(&app, uri_b).expect("b pixels").pixel(0, 0),
        [2, 0, 0, 255]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn oversize_data_uri_is_rejected_without_calling_loader() {
    let dir = unique_temp_dir("data-oversize");
    let uri = format!("data:image/png;base64,{}", "A".repeat(MAX_DATA_URI_CHARS));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), &format!("![x]({uri})\n"))
        .with_image_loader(recording_loader(seen.clone()));
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "over-bound data: URI never reaches the loader"
    );
    assert!(
        app.view()
            .model
            .images
            .first()
            .is_some_and(|slot| slot.pixels.is_none()),
        "oversize data: image slots as a card"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_kind_image_classification_precedence_and_read_only() {
    for extension in [
        "svg", "svgz", "png", "jpg", "jpeg", "gif", "webp", "bmp", "SVG", "Png",
    ] {
        let path = PathBuf::from(format!("fig.{extension}"));
        assert_eq!(
            FileKind::from_path(Some(&path)),
            FileKind::Image,
            "{extension}"
        );
        // The 2g Markdown limit never downgrades an image (image
        // branch wins in `from_path_and_len` before the downgrade).
        assert_eq!(
            FileKind::from_path_and_len(Some(&path), usize::MAX / 2, 16),
            FileKind::Image,
            "{extension} over the markdown limit stays Image"
        );
        assert!(!FileKind::exceeds_markdown_limit(
            Some(&path),
            usize::MAX / 2,
            16
        ));
    }
    // Always read-only, even for an empty (raster) buffer.
    assert!(FileKind::Image.is_read_only(0));
    assert!(FileKind::Image.is_read_only(usize::MAX));
}

const SVG_TEXT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\" fill=\"#ff0000\"/></svg>\n";

fn unnamed_app() -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("unnamed app")
}

#[test]
fn opening_svg_defaults_to_preview_p_toggles_source_and_edits_refused() {
    let dir = unique_temp_dir("open-svg");
    let path = dir.join("fig.svg");
    std::fs::write(&path, SVG_TEXT).expect("seed svg");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = unnamed_app().with_image_loader(recording_loader(seen.clone()));

    assert!(app.open_file(path.clone()).expect("open svg"));
    assert!(app.is_image_preview(), "opened .svg defaults to Preview");
    assert!(app.is_read_only());
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(
        app.buffer_text(),
        SVG_TEXT,
        "svg text buffer kept for source view"
    );
    assert!(
        app.status().contains("p: toggle preview/source"),
        "status: {}",
        app.status()
    );
    assert!(
        first_slot_pixels(&app).is_some(),
        "preview model carries the image slot"
    );
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "preview decoded the bound file once"
    );
    match &seen.lock().expect("seen lock")[0] {
        ImageSource::Path(p) => assert!(p.ends_with("fig.svg"), "loader path: {p:?}"),
        other => panic!("preview must load by path, got {other:?}"),
    }

    // Edits refused in Preview: `i` cannot enter Insert, typing and
    // Backspace change nothing.
    app.handle_event(char_key('i')).expect("i");
    assert_eq!(app.mode(), EditorMode::Normal, "Insert refused in preview");
    app.handle_event(char_key('x')).expect("x");
    app.handle_event(key(KC::Backspace)).expect("backspace");
    assert_eq!(app.buffer_text(), SVG_TEXT, "buffer untouched in preview");

    // `p` → Source: plain view of the SVG text, no image slot.
    app.handle_event(char_key('p')).expect("p to source");
    assert!(!app.is_image_preview());
    assert!(
        app.view().model.images.is_empty(),
        "source view has no slot"
    );
    let texts: Vec<String> = app.view().model.lines.iter().map(|l| l.text()).collect();
    assert!(
        texts.iter().any(|t| t.contains("<svg")),
        "source lines show the svg text: {texts:?}"
    );

    // Edits refused in Source too: `p` must never enable editing.
    app.handle_event(char_key('i')).expect("i");
    assert_eq!(app.mode(), EditorMode::Normal, "Insert refused in source");
    app.handle_event(char_key('x')).expect("x");
    assert_eq!(app.buffer_text(), SVG_TEXT, "buffer untouched in source");

    // `p` again → Preview, served from cache (still one decode).
    app.handle_event(char_key('p')).expect("p to preview");
    assert!(app.is_image_preview());
    assert!(first_slot_pixels(&app).is_some(), "preview slot back");
    assert_eq!(
        seen.lock().expect("seen lock").len(),
        1,
        "cache hit on return"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_png_binary_defaults_to_preview_with_empty_buffer() {
    let dir = unique_temp_dir("open-png");
    let path = dir.join("fig.png");
    // PNG magic + bytes that are not valid UTF-8: a wholesale
    // `read_to_string` would fail; the open must not.
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n\xff\xfe binary \x80\x81").expect("seed png");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = unnamed_app().with_image_loader(recording_loader(seen.clone()));

    assert!(app.open_file(path.clone()).expect("open png"));
    assert!(app.is_image_preview(), "opened .png defaults to Preview");
    assert!(app.is_read_only());
    assert_eq!(app.buffer_text(), "", "raster buffer is empty");
    assert!(
        !app.status().starts_with("Cannot open"),
        "no read error status: {}",
        app.status()
    );
    assert!(first_slot_pixels(&app).is_some(), "preview slot has pixels");

    app.handle_event(char_key('i')).expect("i");
    assert_eq!(app.mode(), EditorMode::Normal, "Insert refused for raster");
    app.handle_event(char_key('x')).expect("x");
    assert_eq!(app.buffer_text(), "", "raster buffer untouched");

    // Source view of a raster is the empty plain view.
    app.handle_event(char_key('p')).expect("p to source");
    assert!(!app.is_image_preview());
    assert_eq!(app.buffer_text(), "");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Real gzip (dynamic-Huffman DEFLATE, level 6) of `SVG_TEXT`,
/// generated with Python's `gzip` at fixture-build time — this
/// exercises the app's inflate beyond stored blocks.
const SVGZ_FIXTURE: &[u8] = &[
    31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 109, 140, 57, 14, 128, 32, 16, 0, 123, 95, 65, 214, 158, 37,
    106, 101, 128, 207, 40, 87, 130, 71, 96, 227, 250, 124, 161, 183, 155, 100, 38, 163, 235, 19,
    196, 123, 228, 179, 26, 136, 68, 247, 138, 200, 204, 146, 103, 121, 149, 128, 147, 82, 10, 91,
    1, 130, 211, 78, 209, 192, 2, 34, 186, 20, 34, 117, 180, 186, 184, 141, 126, 149, 240, 41, 103,
    3, 163, 247, 237, 160, 0, 173, 238, 27, 59, 124, 159, 93, 186, 179, 111, 0, 0, 0,
];

#[test]
fn opening_svgz_shows_decompressed_source_in_source_view() {
    let dir = unique_temp_dir("open-svgz");
    let path = dir.join("fig.svgz");
    std::fs::write(&path, SVGZ_FIXTURE).expect("seed svgz");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = unnamed_app().with_image_loader(recording_loader(seen));

    assert!(app.open_file(path.clone()).expect("open svgz"));
    assert!(app.is_image_preview(), "opened .svgz defaults to Preview");
    assert_eq!(
        app.buffer_text(),
        SVG_TEXT,
        "buffer holds the decompressed XML text"
    );
    assert!(
        app.status().contains("compressed, preview only"),
        "status notes compression: {}",
        app.status()
    );

    app.handle_event(char_key('p')).expect("p to source");
    assert!(!app.is_image_preview());
    let texts: Vec<String> = app.view().model.lines.iter().map(|l| l.text()).collect();
    assert!(
        texts.iter().any(|t| t.contains("<svg")),
        "source view shows decompressed text: {texts:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p_is_a_noop_for_markdown_files() {
    let dir = unique_temp_dir("p-noop");
    let doc = dir.join("doc.md");
    std::fs::write(&doc, "# Hi\n").expect("seed doc");
    let mut app = bound_app(doc, "# Hi\n");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert_eq!(
        app.handle_event(char_key('p')).expect("p"),
        Action::None,
        "p is unbound outside image files"
    );
    assert!(!app.is_image_preview());
    assert_eq!(app.buffer_text(), "# Hi\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bound_svg_app_via_new_defaults_to_preview() {
    // `App::new` with an image path (buffer prepared by the caller,
    // as bootstrap does) also defaults to Preview.
    let path = Path::new("/tmp/fig.svg").to_path_buf();
    let app = bound_app(path, SVG_TEXT);
    assert!(app.is_image_preview());
    assert!(app.is_read_only());
}
