//! B16 (dominant line ending for typed Enter/`o`/`O` and paste
//! normalisation) and B18 (percent-decoding/`?query` stripping for
//! block-image destinations) regression tests.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tide_buffer_crop::CropBuffer;
use tide_markdown_pulldown::PulldownParser;
use tide_terminal_api::{KeyCode as KC, KeyEvent as KE, TerminalEvent};

use crate::App;
use crate::edit::dominant_line_ending;
use crate::types::{ImageLoader, ImageSource};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "tide-app-test-line-endings-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir temp dir");
    dir
}

fn key(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(code, tide_terminal_api::Modifiers::from_bits(0)))
}

fn ctrl_key(c: char) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        KC::Char(c),
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn ctrl_special(code: KC) -> TerminalEvent {
    TerminalEvent::Key(KE::press(
        code,
        tide_terminal_api::Modifiers::from_bits(0).union(tide_terminal_api::Modifiers::CONTROL),
    ))
}

fn char_key(c: char) -> TerminalEvent {
    key(KC::Char(c))
}

fn type_chars(app: &mut App<CropBuffer, PulldownParser>, text: &str) {
    for c in text.chars() {
        app.handle_event(char_key(c)).expect("type char");
    }
}

/// Unnamed app (Insert mode, empty buffer).
fn unnamed_app() -> App<CropBuffer, PulldownParser> {
    App::new(
        CropBuffer::from_text(""),
        PulldownParser::new(),
        None,
        40,
        10,
    )
    .expect("app")
}

/// App bound (via `App::new`) to `path` with `source` as its initial
/// buffer, as bootstrap prepares it. Bound apps start in Normal.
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

/// Writes `contents` to `dir/doc.md`, opens it in an unnamed app
/// (exercising `open_file` -> `replace_buffer_contents`), and
/// returns the app in Normal mode.
fn opened_app(dir: &std::path::Path, contents: &str) -> App<CropBuffer, PulldownParser> {
    let file = dir.join("doc.md");
    std::fs::write(&file, contents).expect("seed doc");
    let mut app = unnamed_app();
    assert!(app.open_file(file).expect("open"), "open refused");
    assert_eq!(app.buffer_text(), contents);
    app
}

// ---- B16: dominant line ending ----

#[test]
fn dominant_line_ending_counts_exactly() {
    assert_eq!(dominant_line_ending(""), "\n");
    assert_eq!(dominant_line_ending("no endings"), "\n");
    assert_eq!(dominant_line_ending("a\nb\n"), "\n");
    assert_eq!(dominant_line_ending("a\r\nb\r\n"), "\r\n");
    // Tie resolves to LF (CRLF must strictly outnumber).
    assert_eq!(dominant_line_ending("a\r\nb\n"), "\n");
    // Lone CRs are not counted as line endings.
    assert_eq!(dominant_line_ending("a\rb\n"), "\n");
    assert_eq!(dominant_line_ending("a\r\nb\nc\r\n"), "\r\n");
}

#[test]
fn crlf_file_opened_enter_inserts_crlf() {
    let dir = unique_temp_dir("crlf-enter");
    let mut app = opened_app(&dir, "one\r\ntwo\r\n");
    app.handle_event(char_key('i')).expect("insert mode");
    app.handle_event(key(KC::Enter)).expect("enter");
    assert_eq!(app.buffer_text(), "\r\none\r\ntwo\r\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lf_file_opened_enter_inserts_lf() {
    let dir = unique_temp_dir("lf-enter");
    let mut app = opened_app(&dir, "one\ntwo\n");
    app.handle_event(char_key('i')).expect("insert mode");
    app.handle_event(key(KC::Enter)).expect("enter");
    assert_eq!(app.buffer_text(), "\none\ntwo\n");
    assert!(!app.buffer_text().contains('\r'));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mixed_content_crlf_majority_enter_inserts_crlf() {
    // Bound via `App::new`: the initial buffer seeds the cache.
    let mut app = bound_app(PathBuf::from("/work/mixed.md"), "a\r\nb\nc\r\nd\r\n");
    app.handle_event(char_key('i')).expect("insert mode");
    app.handle_event(key(KC::Enter)).expect("enter");
    assert_eq!(app.buffer_text(), "\r\na\r\nb\nc\r\nd\r\n");
}

#[test]
fn crlf_open_line_below_and_above_insert_crlf() {
    let dir = unique_temp_dir("crlf-open-lines");
    // `o`: new line below, cursor on it.
    let mut app = opened_app(&dir, "one\r\ntwo\r\n");
    app.handle_event(char_key('o')).expect("o");
    assert_eq!(app.buffer_text(), "one\r\n\r\ntwo\r\n");
    assert_eq!(app.cursor_byte(), "one\r\n".len());

    // `O`: new blank line above, cursor back at the line start.
    let mut app = opened_app(&dir, "one\r\ntwo\r\n");
    app.handle_event(char_key('O')).expect("O");
    assert_eq!(app.buffer_text(), "\r\none\r\ntwo\r\n");
    assert_eq!(app.cursor_byte(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn paste_crlf_into_crlf_buffer_preserved_without_doubling() {
    let mut app = bound_app(PathBuf::from("/work/crlf.md"), "a\r\nb\r\n");
    app.handle_event(TerminalEvent::Paste("x\r\ny\r\n".to_owned()))
        .expect("paste");
    assert_eq!(app.buffer_text(), "x\r\ny\r\na\r\nb\r\n");
    assert!(!app.buffer_text().contains("\r\r"));
}

#[test]
fn paste_lf_and_lone_cr_into_crlf_buffer_become_crlf() {
    let mut app = bound_app(PathBuf::from("/work/crlf.md"), "a\r\nb\r\n");
    app.handle_event(TerminalEvent::Paste("x\ny\n".to_owned()))
        .expect("paste lf");
    assert_eq!(app.buffer_text(), "x\r\ny\r\na\r\nb\r\n");

    let mut app = bound_app(PathBuf::from("/work/crlf.md"), "a\r\nb\r\n");
    app.handle_event(TerminalEvent::Paste("x\ry".to_owned()))
        .expect("paste lone cr");
    assert_eq!(app.buffer_text(), "x\r\nya\r\nb\r\n");
}

#[test]
fn paste_crlf_into_lf_buffer_becomes_lf() {
    let mut app = bound_app(PathBuf::from("/work/lf.md"), "a\nb\n");
    app.handle_event(TerminalEvent::Paste("x\r\ny\rz".to_owned()))
        .expect("paste");
    assert_eq!(app.buffer_text(), "x\ny\nza\nb\n");
    assert!(!app.buffer_text().contains('\r'));
}

#[test]
fn crlf_enter_is_its_own_undo_step() {
    let dir = unique_temp_dir("crlf-enter-undo");
    let mut app = opened_app(&dir, "seed\r\n");
    app.handle_event(ctrl_special(KC::End)).expect("to end");
    app.handle_event(char_key('i')).expect("insert mode");
    type_chars(&mut app, "ab");
    app.handle_event(key(KC::Enter)).expect("enter");
    type_chars(&mut app, "cd");
    assert_eq!(app.buffer_text(), "seed\r\nab\r\ncd");

    app.handle_event(ctrl_key('z')).expect("undo cd");
    assert_eq!(app.buffer_text(), "seed\r\nab\r\n", "typing after Enter");
    app.handle_event(ctrl_key('z')).expect("undo enter");
    assert_eq!(
        app.buffer_text(),
        "seed\r\nab",
        "CRLF Enter is its own step (not grouped with adjacent typing)"
    );
    app.handle_event(ctrl_key('z')).expect("undo ab");
    assert_eq!(app.buffer_text(), "seed\r\n", "typing before Enter");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_empty_buffer_enter_inserts_lf() {
    let mut app = unnamed_app();
    app.handle_event(key(KC::Enter)).expect("enter");
    assert_eq!(app.buffer_text(), "\n");
    assert!(!app.buffer_text().contains('\r'));
}

// ---- B18: block-image destination normalisation ----

/// Loader recording every source it was asked to decode.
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

#[test]
fn image_destination_percent_decoded_and_query_stripped() {
    let dir = unique_temp_dir("b18-image-percent");
    let pic = dir.join("my pic.png");
    std::fs::write(&pic, b"").expect("placeholder pic");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), "![a](my%20pic.png?v=2)\n")
        .with_image_loader(recording_loader(seen.clone()));

    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Path(pic.clone())],
        "decoded path reaches the loader"
    );
    assert!(
        slot_pixels(&app, "my%20pic.png?v=2").is_some(),
        "slot carries pixels for the exact-as-written destination"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_destination_literal_plus_is_not_a_space() {
    let dir = unique_temp_dir("b18-image-plus");
    let pic = dir.join("a+b.png");
    std::fs::write(&pic, b"").expect("placeholder pic");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), "![a](a+b.png)\n")
        .with_image_loader(recording_loader(seen.clone()));

    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Path(pic)],
        "`+` stays a literal plus (no query-style space decoding)"
    );
    assert!(slot_pixels(&app, "a+b.png").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_destination_malformed_percent_left_literal() {
    let dir = unique_temp_dir("b18-image-malformed");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut app = bound_app(dir.join("doc.md"), "![a](%zz.png)\n")
        .with_image_loader(recording_loader(seen.clone()));

    // Missing literal file: card fallback, loader never called.
    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "missing literal file never reaches the loader"
    );
    assert!(
        app.view()
            .model
            .images
            .first()
            .is_some_and(|slot| slot.pixels.is_none()),
        "malformed-percent missing image slots as a card"
    );

    // A literal `%zz.png` file resolves under its literal name.
    let pic = dir.join("%zz.png");
    std::fs::write(&pic, b"").expect("placeholder pic");
    app.handle_event(key(KC::Right))
        .expect("cursor move refresh");
    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Path(pic)],
        "malformed escape passes through verbatim"
    );
    assert!(slot_pixels(&app, "%zz.png").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn image_destination_absolute_percent_decoded() {
    let dir = unique_temp_dir("b18-image-absolute");
    let pic = dir.join("my pic.png");
    std::fs::write(&pic, b"").expect("placeholder pic");
    let dest = pic.display().to_string().replace(' ', "%20");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), &format!("![a]({dest})\n"))
        .with_image_loader(recording_loader(seen.clone()));

    assert_eq!(
        seen.lock().expect("seen lock").as_slice(),
        [ImageSource::Path(pic)],
        "absolute destination decodes before use"
    );
    assert!(slot_pixels(&app, &dest).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn remote_image_destination_unchanged_by_normalisation() {
    let dir = unique_temp_dir("b18-image-remote");
    let dest = "https://example.com/my%20pic.png?v=2";
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = bound_app(dir.join("doc.md"), &format!("![a]({dest})\n"))
        .with_image_loader(recording_loader(seen.clone()));

    assert!(
        seen.lock().expect("seen lock").is_empty(),
        "remote destinations never load"
    );
    assert!(
        app.view()
            .model
            .images
            .first()
            .is_some_and(|slot| slot.pixels.is_none()),
        "remote image slots as a card"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
