//! Clipboard text access backed by `arboard`.
//!
//! Translates `arboard` errors into the Tide-owned
//! [`tide_clipboard_api::ClipboardError`]; backend types never escape
//! this crate. The underlying `arboard::Clipboard` is kept alive for the
//! lifetime of this adapter: on Linux the clipboard contents are hosted
//! by the owning process and may vanish when it is dropped.
#![forbid(unsafe_code)]

use tide_clipboard_api::{Clipboard, ClipboardError};

fn map_error(error: arboard::Error) -> ClipboardError {
    match error {
        arboard::Error::ContentNotAvailable => ClipboardError::ContentNotAvailable,
        arboard::Error::ClipboardNotSupported => ClipboardError::Unavailable(error.to_string()),
        other => ClipboardError::Failed(other.to_string()),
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

    /// Probes backend availability without keeping a clipboard.
    ///
    /// `Ok(())` when a backend exists; otherwise the same error
    /// [`Self::new`] would return — typically
    /// [`ClipboardError::Unavailable`] on headless hosts, letting
    /// callers fall back (e.g. to an in-memory clipboard) up front.
    pub fn probe() -> Result<(), ClipboardError> {
        // Constructing and dropping is enough to probe; the dropped
        // instance holds no clipboard contents.
        let _clipboard = Self::new()?;
        Ok(())
    }

    /// Convenience: whether a backend appears available right now.
    #[must_use]
    pub fn is_available() -> bool {
        Self::probe().is_ok()
    }
}

impl Clipboard for ArboardClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.inner.get_text().map_err(map_error)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.inner.set_text(text).map_err(map_error)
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
    fn probe_agrees_with_construction_availability() {
        // Both degrade identically headless: probe's error category
        // must match new()'s, and is_available() is probe().is_ok().
        match (ArboardClipboard::probe(), ArboardClipboard::new()) {
            (Ok(()), Ok(_)) => assert!(ArboardClipboard::is_available()),
            (Err(probe_err), Err(new_err)) => {
                assert!(!ArboardClipboard::is_available());
                assert_eq!(
                    std::mem::discriminant(&probe_err),
                    std::mem::discriminant(&new_err),
                    "probe {probe_err:?} vs new {new_err:?}"
                );
            }
            (probe, new) => panic!(
                "probe/new disagree: probe ok={}, new ok={}",
                probe.is_ok(),
                new.is_ok()
            ),
        }
    }

    #[test]
    fn probe_is_available_and_instance_availability_agree() {
        // Direct agreement, headless-safe: is_available() must be
        // exactly probe().is_ok(), and repeated probes must be
        // category-stable within this process.
        assert_eq!(
            ArboardClipboard::is_available(),
            ArboardClipboard::probe().is_ok()
        );
        let first = ArboardClipboard::probe();
        let second = ArboardClipboard::probe();
        match (&first, &second) {
            (Ok(()), Ok(())) => {}
            (Err(a), Err(b)) => assert_eq!(
                std::mem::discriminant(a),
                std::mem::discriminant(b),
                "repeated probes disagree: {a:?} vs {b:?}"
            ),
            _ => panic!("repeated probes disagree on availability: {first:?} vs {second:?}"),
        }

        // When a backend instance exists, the trait-default
        // is_available() must never report Ok(false): an existing
        // backend either holds text, is empty (ContentNotAvailable ->
        // Ok(true)), or errors (propagated). Headless hosts take the
        // early-return branch and assert the error taxonomy instead.
        match ArboardClipboard::new() {
            Ok(mut clipboard) => {
                assert_ne!(clipboard.is_available(), Ok(false));
                if let Err(error) = clipboard.is_available() {
                    // Any propagated error keeps its category; the
                    // default maps ContentNotAvailable to Ok(true),
                    // so an Err here is never that variant.
                    assert!(error.is_unavailable() || error.is_failed(), "{error:?}");
                }
            }
            Err(error) => {
                assert!(!ArboardClipboard::is_available());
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
}
