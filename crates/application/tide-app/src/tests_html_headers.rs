//! Phase A2 HTML-header integration tests: README-style HTML
//! blocks render structurally in the app model (centred blocks,
//! badge rows, `<picture>` slots), Insert-mode reveal shows the
//! original HTML source, pad clicks land on the line start through
//! the app pointer path, and non-HTML Markdown is unchanged.

use std::path::PathBuf;

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::{App, EditorMode};

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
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

fn bound_app(source: &str) -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(source),
        PulldownParser::new(),
        Some(PathBuf::from("/work/doc.md")),
        40,
        10,
    )
    .expect("bound app")
}

fn line_texts(app: &App<CropBuffer, PulldownParser>) -> Vec<String> {
    app.view()
        .model
        .lines
        .iter()
        .map(|line| line.text())
        .collect()
}

/// Podbox-style snippet (inline fixture only): centred picture,
/// badge row, em tagline.
const PODBOX_SNIPPET: &str = "<p align=\"center\">\n  <picture>\n    \
    <source media=\"(prefers-color-scheme: dark)\" srcset=\"https://example.com/logo-dark.svg\">\n    \
    <img src=\"https://example.com/logo.svg\" alt=\"Podbox logo\">\n  </picture>\n</p>\n\n\
    <p align=\"center\"><a href=\"https://example.com/license\">\
    <img src=\"https://img.shields.io/badge/License-MIT-blue\" alt=\"License\"></a> \
    <a href=\"https://example.com/releases\">\
    <img src=\"https://img.shields.io/github/v/tag/o/r\" alt=\"Version\"></a></p>\n\n\
    <p align=\"center\"><em>A tiny terminal markdown workspace</em></p>\n";

#[test]
fn podbox_header_renders_structured_in_app_model() {
    let app = bound_app(PODBOX_SNIPPET);
    let model = app.view().model;
    // Sole `<picture>` in the centred first block slots as a block
    // image with the dark candidate (app always passes Dark today).
    assert_eq!(model.images.len(), 1, "{model:?}");
    assert_eq!(
        model.images[0].destination, "https://example.com/logo-dark.svg",
        "dark picture candidate: {model:?}"
    );
    let texts = line_texts(&app);
    // Badge pill segments render (not alt text, not raw HTML).
    assert!(
        texts
            .iter()
            .any(|line| line.contains("License") && line.contains("MIT")),
        "badge pill line: {texts:?}"
    );
    assert!(
        !texts.iter().any(|line| line.contains("<p")),
        "no raw HTML in rendered mode: {texts:?}"
    );
    // The em tagline renders, centred: its line carries leading
    // pad beyond the 1-cell content padding every line gets.
    let tagline = texts
        .iter()
        .find(|line| line.contains("tiny terminal"))
        .unwrap_or_else(|| panic!("tagline line: {texts:?}"));
    let leading = tagline.len() - tagline.trim_start().len();
    assert!(leading > 1, "centred tagline is padded: {tagline:?}");
}

#[test]
fn insert_mode_cursor_in_html_block_reveals_raw_source() {
    let source = "<p align=\"center\"><em>Hi there friend</em></p>\n";
    // Unnamed buffer starts in Insert mode (hybrid reveal on).
    let mut app = unnamed_app(source);
    assert_eq!(app.mode(), EditorMode::Insert);
    // Move the cursor onto the tagline text inside the block.
    let target = source.find("Hi").expect("Hi offset");
    for _ in 0..target {
        app.handle_event(key(KC::Right)).expect("right");
    }
    let texts = line_texts(&app);
    assert!(
        texts
            .iter()
            .any(|line| line.contains("<p align=\"center\">")),
        "revealed original HTML: {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|line| line.contains("<em>Hi there friend</em>")),
        "revealed element source: {texts:?}"
    );
    // The buffer itself is untouched by rendering/reveal.
    assert_eq!(app.buffer_text(), source);
}

#[test]
fn centered_pad_click_lands_on_line_start_through_app_pointer_path() {
    let source = "<p align=\"center\">Hi</p>\n";
    let app = bound_app(source);
    // Column 0 (inside the 1-cell content pad + centering pad)
    // resolves to the first source byte of the line's text via
    // `source_byte_at_cell` (the documented app-layer convention;
    // raw hit-test `source_at` returns the line end for sourceless
    // pad cells — see tide-hit-test's centering test).
    let h = source.find("Hi").expect("H byte");
    assert_eq!(app.source_byte_at_cell(0, 0), Some(h));
    // A click on the centred text itself lands on its grapheme.
    let texts = line_texts(&app);
    let col = texts[0].find("Hi").expect("rendered Hi");
    assert_eq!(app.source_byte_at_cell(col, 0), Some(h));
    assert_eq!(app.source_byte_at_cell(col + 1, 0), Some(h + 1));
}

#[test]
fn non_html_markdown_control_unchanged() {
    let source = "# Title\n\nHello **world** and ![x](https://img.shields.io/badge/build-passing-brightgreen) ok\n";
    let app = bound_app(source);
    let texts = line_texts(&app);
    assert!(texts.iter().any(|line| line.trim() == "Title"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|line| line.contains("Hello") && line.contains("passing")),
        "prose + markdown badge render as before: {texts:?}"
    );
    assert!(
        !texts.iter().any(|line| line.contains("align=")),
        "control has no HTML alignment artefacts: {texts:?}"
    );
}
