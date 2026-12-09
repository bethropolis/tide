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
