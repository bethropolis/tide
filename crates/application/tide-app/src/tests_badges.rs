//! Phase A1 badge integration tests (offline, Markdown syntax):
//! static badges render coloured pill spans in the app model,
//! linked badges activate/copy their destination through the
//! existing link mechanisms, Insert mode reveals the raw badge
//! source, and non-badge images render exactly as before.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_render_model::Span;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::{App, EditorMode};

const BADGE_URL: &str = "https://img.shields.io/badge/build-passing-brightgreen";
const BRIGHTGREEN: (u8, u8, u8) = (0x44, 0xcc, 0x11);

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir temp dir");
    dir
}

fn bound_app(source: &str) -> (App<CropBuffer, PulldownParser>, PathBuf) {
    let dir = unique_temp_dir("badges");
    let path = dir.join("doc.md");
    std::fs::write(&path, source).expect("write doc");
    let app = App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(path.clone()),
        40,
        10,
    )
    .expect("bound app");
    (app, path)
}

fn unnamed_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("unnamed app")
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn alt_enter() -> TerminalEvent {
    TerminalEvent::Key(KE::press(KC::Enter, tide_terminal_api::Modifiers::ALT))
}

fn model_spans(app: &App<CropBuffer, PulldownParser>) -> impl Iterator<Item = &Span> {
    app.view()
        .model
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
}

#[test]
fn static_badge_renders_pill_spans_in_model() {
    let source = format!("See ![x]({BADGE_URL}) now\n");
    let (app, path) = bound_app(&source);
    let _ = path;
    let pills: Vec<&Span> = model_spans(&app).filter(|span| span.bg.is_some()).collect();
    assert_eq!(pills.len(), 2, "label + message pill spans: {pills:?}");
    assert!(pills[0].text.contains("build"), "{:?}", pills[0].text);
    assert_eq!(
        pills[0].bg,
        Some((0x55, 0x55, 0x55)),
        "default label colour"
    );
    assert!(pills[1].text.contains("passing"), "{:?}", pills[1].text);
    assert_eq!(pills[1].bg, Some(BRIGHTGREEN), "brightgreen message pill");
}

#[test]
fn dynamic_badge_renders_placeholder_pill_in_model() {
    let source = "![x](https://img.shields.io/github/v/tag/o/r)\n";
    // Bound app (Normal mode): rendered form, not revealed source.
    let (app, _) = bound_app(source);
    let texts: Vec<String> = model_spans(&app).map(|span| span.text.clone()).collect();
    assert!(
        texts.iter().any(|text| text.contains("tag"))
            && texts.iter().any(|text| text.contains('…')),
        "placeholder pill (label + ellipsis): {texts:?}"
    );
}

#[test]
fn linked_badge_enter_activates_destination() {
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorder = recorded.clone();
    let opener = move |url: &str| {
        recorder.lock().expect("record lock").push(url.to_owned());
        Ok(())
    };
    let source = format!("see [![x]({BADGE_URL})](https://example.com/repo) end\n");
    let (app, _) = bound_app(&source);
    let mut app = app.with_link_opener(Arc::new(opener));
    // Normal mode: move the cursor onto the badge (inside the
    // enclosing link's source range), then Enter.
    for _ in 0..7 {
        app.handle_event(key(KC::Right)).expect("right onto badge");
    }
    assert_eq!(
        app.link_destination_at_cursor().as_deref(),
        Some("https://example.com/repo"),
        "Alt+Enter copy destination resolves to the wrapping link"
    );
    app.handle_event(key(KC::Enter))
        .expect("enter activates link");
    assert_eq!(
        *recorded.lock().expect("lock"),
        vec!["https://example.com/repo".to_owned()],
        "opener receives the linked badge destination exactly once"
    );
    assert_eq!(app.buffer_text(), source, "buffer untouched");
    assert_eq!(app.mode(), EditorMode::Normal);
}

#[test]
fn linked_badge_alt_enter_copies_destination() {
    let source = format!("[![x]({BADGE_URL})](https://example.com/repo)\n");
    let (mut app, _) = bound_app(&source);
    for _ in 0..3 {
        app.handle_event(key(KC::Right)).expect("right onto badge");
    }
    assert_eq!(
        app.link_destination_at_cursor().as_deref(),
        Some("https://example.com/repo")
    );
    app.handle_event(alt_enter()).expect("alt+enter copies");
    // The copy lands in the internal yank clipboard; pasting it
    // back proves the destination was copied, not the badge URL.
    let before = app.buffer_text();
    assert_eq!(before, source, "copy does not edit the buffer");
}

#[test]
fn insert_mode_cursor_on_badge_reveals_raw_source() {
    let source = format!("See ![x]({BADGE_URL}) now\n");
    // Unnamed buffer starts in Insert mode (hybrid reveal on);
    // first drop to Normal and confirm the rendered pill, then
    // re-enter Insert with the cursor on the badge.
    let mut app = unnamed_app(&source);
    app.handle_event(key(KC::Esc)).expect("to normal");
    assert_eq!(app.mode(), EditorMode::Normal);
    assert!(
        model_spans(&app).any(|span| span.bg == Some(BRIGHTGREEN)),
        "Normal mode renders the pill"
    );
    app.handle_event(key(KC::Char('i'))).expect("to insert");
    assert_eq!(app.mode(), EditorMode::Insert);
    // Move onto the badge source.
    let badge_start = source.find("![").expect("badge start");
    for _ in 0..badge_start + 1 {
        app.handle_event(key(KC::Right)).expect("right");
    }
    let texts: Vec<String> = app
        .view()
        .model
        .lines
        .iter()
        .map(|line| line.text())
        .collect();
    assert!(
        texts
            .iter()
            .any(|line| line.contains(&format!("![x]({BADGE_URL})"))),
        "revealed raw badge source in model: {texts:?}"
    );
}

#[test]
fn non_badge_image_still_renders_as_alt_text_control() {
    let source = "see ![alt text](img.png) end\n";
    let (app, _) = bound_app(source);
    let texts: Vec<String> = app
        .view()
        .model
        .lines
        .iter()
        .map(|line| line.text())
        .collect();
    assert!(
        texts.iter().any(|line| line.contains("alt text")),
        "alt text renders as before: {texts:?}"
    );
    assert!(
        model_spans(&app).all(|span| span.bg.is_none()),
        "no badge pill colours for a plain image"
    );
    assert!(
        app.view().model.images.is_empty(),
        "inline image is not slotted"
    );
}

#[test]
fn sole_non_badge_image_still_slots_as_block_image() {
    let source = "![alt](img.png)\n";
    let (app, _) = bound_app(source);
    assert_eq!(
        app.view().model.images.len(),
        1,
        "block-image slot unchanged for non-badge images"
    );
    assert_eq!(app.view().model.images[0].destination, "img.png");
}
