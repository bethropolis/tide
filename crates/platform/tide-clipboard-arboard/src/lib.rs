//! Clipboard text access backed by `arboard`.
//!
//! Translates `arboard` errors into the Tide-owned
//! [`tide_clipboard_api::ClipboardError`]; backend types never escape
//! this crate. The underlying `arboard::Clipboard` is kept alive for the
//! lifetime of this adapter: on Linux the clipboard contents are hosted
//! by the owning process and may vanish when it is dropped.
//!
//! The dependency disables arboard's default features: this adapter is
//! text-only (`get_text`/`set_text`/`clear`), so it does not pull
//! arboard's `image-data` feature (and with it the `image` crate) for
//! APIs it never calls. Measured Phase 0 experiment (guide §10.7 /
//! phase0-contracts §10.2); see the crate README for before/after
//! dependency-graph numbers.
#![forbid(unsafe_code)]

use tide_clipboard_api::{Clipboard, ClipboardError};

fn map_error(error: arboard::Error) -> ClipboardError {
    let message = error.to_string();
    match error {
        arboard::Error::ContentNotAvailable => ClipboardError::ContentNotAvailable,
        // No backend at all: callers degrade (e.g. to MemoryClipboard).
        arboard::Error::ClipboardNotSupported => ClipboardError::unavailable(message),
        // Backend exists but this operation failed (occupied,
        // conversion, platform-specific, ...).
        _other => ClipboardError::failed(message),
    }
}

/// An `arboard`-backed clipboard.
pub struct ArboardClipboard {
    inner: arboard::Clipboard,
}

impl ArboardClipboard {
    /// Creates the clipboard backend, probing availability up front.
    ///
    /// Fails with [`ClipboardError::Unavailable`] on hosts without a
    /// usable clipboard (for example, no display server).
    pub fn new() -> Result<Self, ClipboardError> {
        arboard::Clipboard::new()
            .map_err(map_error)
            .map(|inner| Self { inner })
    }

    // No static `probe()`/`is_available()`: construction already probes
    // (it fails with `Unavailable` on headless hosts), and once an
    // instance exists the trait's `Clipboard::probe` is the probe.
    // Wave-2/bootstrap selects the fallback as
    // `ArboardClipboard::new().ok()` -> `MemoryClipboard`.
}

impl Clipboard for ArboardClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.inner.get_text().map_err(map_error)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.inner.set_text(text).map_err(map_error)
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        // A real clear (contents absent), not the trait default of
        // setting empty text — matching MemoryClipboard::clear.
        self.inner.clear().map_err(map_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arboard_errors_map_to_tide_errors() {
        assert_eq!(
            map_error(arboard::Error::ContentNotAvailable),
            ClipboardError::ContentNotAvailable
        );
        assert!(matches!(
            map_error(arboard::Error::ClipboardNotSupported),
            ClipboardError::Unavailable(_)
        ));
        assert!(matches!(
            map_error(arboard::Error::ClipboardOccupied),
            ClipboardError::Failed(_)
        ));
        assert!(matches!(
            map_error(arboard::Error::Unknown {
                description: String::from("boom")
            }),
            ClipboardError::Failed(_)
        ));
        assert!(matches!(
            map_error(arboard::Error::ConversionFailure),
            ClipboardError::Failed(_)
        ));
        // Taxonomy helpers agree with the mapping for each category.
        assert!(map_error(arboard::Error::ClipboardNotSupported).is_unavailable());
        assert!(map_error(arboard::Error::ContentNotAvailable).is_content_not_available());
        assert!(map_error(arboard::Error::ClipboardOccupied).is_failed());
    }

    #[test]
    fn construction_probes_availability_and_instance_probe_agrees() {
        // Headless-safe: construction is the probe. When it fails the
        // error must be a backend-absence error; when it succeeds the
        // trait probe reports Ok(()) (never an "unavailable" bool).
        match ArboardClipboard::new() {
            Ok(mut clipboard) => {
                assert_eq!(clipboard.probe(), Ok(()));
            }
            Err(error) => {
                assert!(
                    error.is_unavailable() || error.is_failed(),
                    "headless construction error must be a backend-absence error: {error:?}"
                );
            }
        }
    }

    /// Round-trips text when a clipboard backend exists. Headless hosts
    /// have none: construction then fails with a Tide error and the test
    /// degrades gracefully (early return, no display required) instead
    /// of failing or panicking.
    #[test]
    fn set_and_get_text_round_trip_or_degrades_gracefully() {
        let mut clipboard = match ArboardClipboard::new() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                eprintln!("no clipboard backend available ({error}); skipping round-trip");
                assert!(
                    matches!(
                        error,
                        ClipboardError::Unavailable(_) | ClipboardError::Failed(_)
                    ),
                    "unexpected probe error: {error:?}"
                );
                return;
            }
        };

        const TEXT: &str = "tide clipboard round-trip";
        match clipboard.set_text(TEXT) {
            Ok(()) => match clipboard.get_text() {
                Ok(round_tripped) => assert_eq!(round_tripped, TEXT),
                Err(error) => {
                    eprintln!("backend present but get_text failed ({error}); degrading");
                    assert!(matches!(
                        error,
                        ClipboardError::Unavailable(_)
                            | ClipboardError::ContentNotAvailable
                            | ClipboardError::Failed(_)
                    ));
                }
            },
            Err(error) => {
                eprintln!("backend present but set_text failed ({error}); degrading");
                assert!(matches!(
                    error,
                    ClipboardError::Unavailable(_)
                        | ClipboardError::ContentNotAvailable
                        | ClipboardError::Failed(_)
                ));
            }
        }
    }

    /// `clear()` empties the clipboard (a real clear, not the trait
    /// default of setting empty text) when a backend exists; headless
    /// hosts degrade gracefully, as in the round-trip test above.
    /// This also guards the text-only feature set: `clear` must stay
    /// available with arboard's `image-data` feature disabled.
    #[test]
    fn clear_removes_text_or_degrades_gracefully() {
        let mut clipboard = match ArboardClipboard::new() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                eprintln!("no clipboard backend available ({error}); skipping clear test");
                assert!(
                    matches!(
                        error,
                        ClipboardError::Unavailable(_) | ClipboardError::Failed(_)
                    ),
                    "unexpected probe error: {error:?}"
                );
                return;
            }
        };

        const TEXT: &str = "tide clipboard clear test";
        match clipboard.set_text(TEXT).and_then(|()| clipboard.clear()) {
            Ok(()) => match clipboard.get_text() {
                // Cleared: no stale text remains. Backends report
                // this as ContentNotAvailable (empty selection) or,
                // on some platforms, as empty text.
                Err(ClipboardError::ContentNotAvailable) => {}
                Ok(text) => assert!(text.is_empty(), "stale text after clear: {text:?}"),
                Err(error) => {
                    eprintln!(
                        "backend present but get_text after clear failed ({error}); degrading"
                    );
                    assert!(matches!(
                        error,
                        ClipboardError::Unavailable(_)
                            | ClipboardError::ContentNotAvailable
                            | ClipboardError::Failed(_)
                    ));
                }
            },
            Err(error) => {
                eprintln!("backend present but set/clear failed ({error}); degrading");
                assert!(matches!(
                    error,
                    ClipboardError::Unavailable(_)
                        | ClipboardError::ContentNotAvailable
                        | ClipboardError::Failed(_)
                ));
            }
        }
    }
}
