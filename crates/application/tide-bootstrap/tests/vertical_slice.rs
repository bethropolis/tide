//! Headless vertical-slice test (directive Phase 3):
//! open a Markdown fixture → buffer → parse → layout → render (TestBackend)
//! → edit → save → assert exact saved bytes. Source is never reconstructed
//! from rendered output.

use ratatui::{Terminal, backend::TestBackend};
use tide_bootstrap::{Action, build_app, builtin_theme, draw_frame};
use tide_terminal_api::{KeyCode, KeyEvent, Modifiers, TerminalEvent};

fn key(code: KeyCode) -> TerminalEvent {
    TerminalEvent::Key(KeyEvent::press(code, Modifiers::from_bits(0)))
}

fn ctrl(c: char) -> TerminalEvent {
    TerminalEvent::Key(KeyEvent::press(KeyCode::Char(c), Modifiers::CONTROL))
}

fn row_text(buffer: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
        .collect()
}

#[test]
fn open_render_edit_save_round_trip() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../tests/fixtures/markdown/sample.md"
    );
    let dir = std::env::temp_dir().join(format!("tide-slice-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("sample.md");
    let original = std::fs::read_to_string(fixture).expect("fixture");
    std::fs::write(&path, &original).expect("seed file");

    let mut app = build_app(Some(path.clone()), 40, 12).expect("build app");
    assert_eq!(app.buffer_text(), original);

    // Render headlessly. A bound file opens in Normal mode, so the heading
    // renders without its raw `#` marker (source revealed only in Insert).
    assert_eq!(app.mode(), tide_app::EditorMode::Normal);
    let theme = builtin_theme();
    let backend = TestBackend::new(40, 12);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            let view = app.view();
            draw_frame(frame, &view, &theme);
        })
        .expect("draw");
    let buf = terminal.backend().buffer().clone();
    let row0 = row_text(&buf, 0, 40);
    assert!(
        row0.contains("Tide sample"),
        "heading drawn in Normal mode, row0={row0:?}"
    );

    // Edit: End of heading line, enter Insert, append an exclamation mark.
    app.handle_event(key(KeyCode::End)).expect("end");
    app.handle_event(key(KeyCode::Char('i')))
        .expect("insert mode");
    app.handle_event(key(KeyCode::Char('!'))).expect("type !");

    // Undo/redo sanity through the public key mapping.
    app.handle_event(ctrl('z')).expect("undo");
    assert!(!app.buffer_text().contains('!'));
    app.handle_event(ctrl('Z')).expect("redo");
    assert!(app.buffer_text().contains("sample!"));

    // Save and assert exact bytes: original source plus the one insertion,
    // byte for byte — nothing lossy-reconstructed.
    assert_eq!(app.handle_event(ctrl('s')).expect("save"), Action::Redraw);
    let saved = std::fs::read_to_string(&path).expect("saved file");
    let expected = original.replacen("# Tide sample", "# Tide sample!", 1);
    assert_eq!(saved, expected);
    assert!(!app.is_modified());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn directory_argument_opens_empty_unbound_buffer_rooted_there() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-bootstrap-test-directory-arg-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("note.md"), "# Note\n").expect("seed note");

    // A directory argument must not be read as a file (regression:
    // it used to fail startup with an "Is a directory" I/O error).
    // It roots the explorer at that directory and opens an empty,
    // unbound buffer.
    let app = build_app(Some(dir.clone()), 80, 24).expect("build app for directory argument");
    assert!(
        app.path().is_none(),
        "directory argument must leave the buffer unbound: {:?}",
        app.path()
    );
    assert_eq!(
        app.buffer_text(),
        "",
        "directory argument opens an empty buffer"
    );

    let view = app.view();
    let sidebar = &view.overlay.sidebar;
    assert!(
        sidebar.iter().any(|line| line.text().contains("note.md")),
        "sidebar must contain the seeded file: {sidebar:?}"
    );
    assert_eq!(
        app.explorer_tree().map(|tree| tree.root()),
        Some(dir.as_path()),
        "explorer root must be the directory argument"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Test-only `.svgz` encoder: gzip wrapping DEFLATE *stored* blocks,
/// so the fixture needs no compression crate (mirrors the `tide-image`
/// unit-test helper).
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
                *entry = c;
            }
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

/// Minimal RFC 4648 base64 encoder for `data:` fixtures (mirrors the
/// `tide-image` unit-test helper; no base64 crate in the workspace).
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

#[test]
fn svg_and_svgz_block_images_decode_through_bootstrap_loader() {
    // Composition-root wiring: tide-bootstrap enables tide-image's
    // `svg` feature, and its loader closure routes path-based block
    // images through `tide_image::load_scaled` (SVG/SVGZ by
    // extension). Both destinations must land in the laid-out model
    // as pixel slots (not card slots) carrying the opaque rect's
    // colour.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-bootstrap-test-svg-image-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    const SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##;
    std::fs::write(dir.join("fig.svg"), SVG).expect("seed fig.svg");
    std::fs::write(dir.join("fig.svgz"), gzip_store(SVG)).expect("seed fig.svgz");

    for dest in ["fig.svg", "fig.svgz"] {
        let doc = dir.join("doc.md");
        std::fs::write(&doc, format!("![fig]({dest})\n")).expect("seed doc.md");
        let app = build_app(Some(doc), 80, 24).expect("build app");
        let view = app.view();
        let slot =
            view.model.images.first().unwrap_or_else(|| {
                panic!("{dest}: expected an image slot, model: {:?}", view.model)
            });
        assert_eq!(slot.destination, dest, "{dest}: slot destination");
        let pixels = slot
            .pixels
            .as_ref()
            .unwrap_or_else(|| panic!("{dest}: expected pixel slot, got card slot: {slot:?}"));
        assert!(
            pixels.width > 0 && pixels.height > 0,
            "{dest}: slot pixels must be non-empty, got {}x{}",
            pixels.width,
            pixels.height
        );
        assert_eq!(
            pixels.pixel_rgba(0, 0),
            Some([255, 0, 0, 255]),
            "{dest}: opaque rect pixel at origin"
        );
        assert_eq!(
            pixels.pixel_rgba(pixels.width - 1, pixels.height - 1),
            Some([255, 0, 0, 255]),
            "{dest}: opaque rect pixel at far corner"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Startup populates the root listing synchronously with subdir
/// children `Unloaded`; the bootstrap `dir_lister` then fills a
/// subdirectory on demand (S3 lazy-explorer flow).
#[test]
fn startup_root_listing_is_lazy_and_lister_fills_subdir() {
    use tide_explorer::NodeLoadState;

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-slice-test-lazy-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(dir.join("sub")).expect("mkdir");
    std::fs::write(dir.join("sub").join("nested.md"), "# Nested\n").expect("seed nested");
    std::fs::write(dir.join("top.md"), "# Top\n").expect("seed top");

    let mut app = build_app(Some(dir.clone()), 80, 24).expect("build app");
    let sub = dir.join("sub");
    assert_eq!(
        app.explorer_tree().and_then(|tree| tree.load_state(&sub)),
        Some(&NodeLoadState::Unloaded),
        "startup root children start Unloaded"
    );
    // Expand via the same drain/apply flow the CLI worker pump
    // drives, driven through a sidebar press on the `sub/` row
    // (row 0 is the tab bar; the header is row 1, so the first entry is
    // row 2; dirs sort before files).
    use tide_terminal_api::{MouseButton, MouseEvent, MouseEventKind};
    app.handle_event(TerminalEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 2,
        row: 2,
        modifiers: tide_terminal_api::Modifiers::from_bits(0),
    }))
    .expect("sidebar press");
    let requests = app.drain_dir_listing_requests();
    assert_eq!(requests.len(), 1, "expand queues one listing");
    assert_eq!(requests[0].path, sub);
    let lister = tide_bootstrap::dir_lister(dir.clone());
    let listing = lister(&sub).expect("list sub via bootstrap lister");
    assert!(
        app.apply_dir_listing(&sub, Ok(listing), requests[0].request_id),
        "fresh listing applies"
    );
    let view = app.view();
    let sidebar = &view.overlay.sidebar;
    assert!(
        sidebar.iter().any(|line| line.text().contains("nested.md")),
        "nested file visible after listing: {sidebar:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn svg_background_config_bakes_opaque_pixels_through_bootstrap_loader() {
    // `editor.svg_background` (non-theme) is parsed in
    // `build_app_with_config` before the config moves into the app,
    // captured by the image-loader closure, and baked opaque by the
    // SVG rasterizer: a fully transparent SVG lands in the laid-out
    // model as exactly the configured colour, alpha 255.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-bootstrap-test-svg-background-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    const EMPTY_SVG: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"></svg>"##;
    std::fs::write(dir.join("empty.svg"), EMPTY_SVG).expect("seed empty.svg");
    let doc = dir.join("doc.md");
    std::fs::write(&doc, "![fig](empty.svg)\n").expect("seed doc.md");

    for (value, expected) in [
        ("white", [255, 255, 255, 255]),
        ("black", [0, 0, 0, 255]),
        ("#112233", [0x11, 0x22, 0x33, 255]),
    ] {
        let mut config = tide_config_model::Config::default();
        config.editor.svg_background = value.to_owned();
        let app = tide_bootstrap::build_app_with_config(Some(doc.clone()), config, 80, 24)
            .expect("build app");
        let view = app.view();
        let slot =
            view.model.images.first().unwrap_or_else(|| {
                panic!("{value}: expected an image slot, model: {:?}", view.model)
            });
        let pixels = slot
            .pixels
            .as_ref()
            .unwrap_or_else(|| panic!("{value}: expected pixel slot, got card slot: {slot:?}"));
        assert_eq!(
            pixels.pixel_rgba(0, 0),
            Some(expected),
            "{value}: origin pixel"
        );
        assert_eq!(
            pixels.pixel_rgba(pixels.width - 1, pixels.height - 1),
            Some(expected),
            "{value}: far-corner pixel"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn data_uri_svg_decodes_and_svg_background_bakes_through_bootstrap_loader() {
    // `data:` destinations reach the bootstrap loader as raw URIs
    // (`ImageSource::Data`): the composition root decodes them with
    // `tide_image::decode_data_uri` and rasterizes the payload, so
    // a base64 SVG lands as pixels — and a non-theme
    // `editor.svg_background` still bakes opaque behind a `data:`
    // SVG exactly as it does for a path-based one.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-bootstrap-test-data-uri-svg-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    const RED_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#ff0000"/></svg>"##;
    const EMPTY_SVG: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"></svg>"##;

    // Default (theme) background: the opaque rect's colour.
    let uri = format!("data:image/svg+xml;base64,{}", base64_encode(RED_SVG));
    let doc = dir.join("doc.md");
    std::fs::write(&doc, format!("![fig]({uri})\n")).expect("seed doc.md");
    let app = build_app(Some(doc.clone()), 80, 24).expect("build app");
    let view = app.view();
    let slot = view
        .model
        .images
        .first()
        .expect("expected an image slot for data: svg");
    assert_eq!(slot.destination, uri, "slot keyed by the exact data: URI");
    let pixels = slot
        .pixels
        .as_ref()
        .expect("data: svg must be a pixel slot, not a card");
    assert_eq!(pixels.pixel_rgba(0, 0), Some([255, 0, 0, 255]));

    // Configured white background over a transparent data: SVG.
    let empty_uri = format!("data:image/svg+xml;base64,{}", base64_encode(EMPTY_SVG));
    std::fs::write(&doc, format!("![fig]({empty_uri})\n")).expect("reseed doc.md");
    let mut config = tide_config_model::Config::default();
    config.editor.svg_background = "white".to_owned();
    let app = tide_bootstrap::build_app_with_config(Some(doc), config, 80, 24).expect("build app");
    let view = app.view();
    let slot = view
        .model
        .images
        .first()
        .expect("expected an image slot for transparent data: svg");
    let pixels = slot
        .pixels
        .as_ref()
        .expect("transparent data: svg must be a pixel slot, not a card");
    assert_eq!(
        pixels.pixel_rgba(0, 0),
        Some([255, 255, 255, 255]),
        "svg_background=white bakes behind data: SVG pixels"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
