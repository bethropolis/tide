//! Clipboard contract (text only).
//!
//! Tide-owned error type: no `arboard` (or other backend) types appear in
//! this API. Backend adapters (for example `tide-clipboard-arboard`)
//! translate native errors into [`ClipboardError`].
#![forbid(unsafe_code)]

/// Clipboard backend errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClipboardError {
    /// No clipboard backend is available (for example, no display server
    /// or an unsupported platform configuration).
    #[error("clipboard unavailable: {0}")]
    Unavailable(String),
    /// The clipboard holds no text (it is empty or holds another format).
    #[error("clipboard content is not available as text")]
    ContentNotAvailable,
    /// Backend operation failed with a message.
    #[error("clipboard operation failed: {0}")]
    Failed(String),
}

impl ClipboardError {
    /// No backend exists (e.g. headless host). Callers should degrade
    /// silently (e.g. fall back to [`MemoryClipboard`]) rather than
    /// surfacing this the way they surface [`ClipboardError::Failed`].
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    /// The backend exists but the operation failed.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }

    /// Backend-supplied detail for `Unavailable`/`Failed`; `None` for
    /// [`ClipboardError::ContentNotAvailable`], which carries no detail.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        match self {
            ClipboardError::Unavailable(message) | ClipboardError::Failed(message) => Some(message),
            ClipboardError::ContentNotAvailable => None,
        }
    }

    /// Whether no backend exists at all (e.g. headless host). Callers
    /// typically degrade silently on this, versus surfacing
    /// [`ClipboardError::Failed`] to the user.
    #[must_use]
    pub fn is_unavailable(&self) -> bool {
        matches!(self, ClipboardError::Unavailable(_))
    }

    /// Whether the backend exists but holds no text.
    #[must_use]
    pub fn is_content_not_available(&self) -> bool {
        matches!(self, ClipboardError::ContentNotAvailable)
    }

    /// Whether the operation itself failed on an available backend.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        matches!(self, ClipboardError::Failed(_))
    }
}

/// The Tide-owned clipboard contract: get/set UTF-8 text.
pub trait Clipboard: Send {
    /// Returns the current clipboard text.
    ///
    /// Fails with [`ClipboardError::ContentNotAvailable`] when the
    /// clipboard is empty or does not hold text.
    fn get_text(&mut self) -> Result<String, ClipboardError>;

    /// Replaces the clipboard contents with `text`.
    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError>;

    /// Clears the clipboard. Default: set empty text, which backends
    /// may represent as empty rather than absent; use
    /// [`Clipboard::get_text`] treating
    /// [`ClipboardError::ContentNotAvailable`] as "nothing copied".
    fn clear(&mut self) -> Result<(), ClipboardError> {
        self.set_text("")
    }

    /// Probes whether a backend exists and can be read, without
    /// returning the clipboard contents. `Ok(())` means a backend is
    /// usable (even if it currently holds no text); the probe error is
    /// propagated unchanged so callers can distinguish "empty"
    /// ([`ClipboardError::ContentNotAvailable`] is *not* an error here)
    /// from "unavailable" / "failed". This replaces the old
    /// `is_available() -> Result<bool, _>`, which could never return
    /// `Ok(false)` and so encoded no information in its `bool`.
    fn probe(&mut self) -> Result<(), ClipboardError> {
        match self.get_text() {
            Ok(_) | Err(ClipboardError::ContentNotAvailable) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// In-process clipboard holding text in memory.
///
/// Useful headless (no display server), in tests, and as a graceful
/// degradation when no platform backend exists. Not shared or synced:
/// owning it in one place is the caller's job, like the real backends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryClipboard {
    text: Option<String>,
}

impl MemoryClipboard {
    /// Creates an empty in-memory clipboard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory clipboard pre-filled with `text`.
    #[must_use]
    pub fn with_text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
        }
    }

    /// Whether any text is currently held.
    #[must_use]
    pub fn has_text(&self) -> bool {
        self.text.is_some()
    }
}

impl Clipboard for MemoryClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.text.clone().ok_or(ClipboardError::ContentNotAvailable)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.text = Some(text.to_owned());
        Ok(())
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        self.text = None;
        Ok(())
    }

    fn probe(&mut self) -> Result<(), ClipboardError> {
        // In-memory storage is always available; it has no display
        // server to miss. (The trait default, via `get_text`, agrees.)
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In-memory stub exercising the trait contract without a display server.
    struct StubClipboard {
        text: String,
    }

    impl Clipboard for StubClipboard {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            if self.text.is_empty() {
                Err(ClipboardError::ContentNotAvailable)
            } else {
                Ok(self.text.clone())
            }
        }

        fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
            self.text = text.to_string();
            Ok(())
        }
    }

    #[test]
    fn stub_round_trips_text() {
        let mut clipboard = StubClipboard {
            text: String::new(),
        };
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );

        clipboard.set_text("hello tide").expect("set text");
        assert_eq!(clipboard.get_text().expect("get text"), "hello tide");
    }

    #[test]
    fn memory_clipboard_round_trips_and_clears() {
        let mut clipboard = super::MemoryClipboard::new();
        assert!(!clipboard.has_text());
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );
        assert_eq!(clipboard.probe(), Ok(()));

        clipboard.set_text("copied").expect("set");
        assert!(clipboard.has_text());
        assert_eq!(clipboard.get_text().expect("get"), "copied");

        clipboard.clear().expect("clear");
        assert!(!clipboard.has_text());
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );

        let preset = super::MemoryClipboard::with_text("preset");
        assert_eq!(preset.text.as_deref(), Some("preset"));
    }

    #[test]
    fn error_taxonomy_helpers_classify_each_variant() {
        assert!(ClipboardError::Unavailable("x".into()).is_unavailable());
        assert!(!ClipboardError::Unavailable("x".into()).is_failed());
        assert!(ClipboardError::ContentNotAvailable.is_content_not_available());
        assert!(ClipboardError::Failed("boom".into()).is_failed());
        assert!(!ClipboardError::Failed("boom".into()).is_unavailable());
    }

    #[test]
    fn error_taxonomy_is_exclusive_across_all_variants() {
        let cases: [(ClipboardError, bool, bool, bool); 3] = [
            (
                ClipboardError::Unavailable("no display".into()),
                true,
                false,
                false,
            ),
            (ClipboardError::ContentNotAvailable, false, true, false),
            (ClipboardError::Failed("boom".into()), false, false, true),
        ];
        for (error, unavailable, content, failed) in cases {
            assert_eq!(error.is_unavailable(), unavailable, "{error:?}");
            assert_eq!(error.is_content_not_available(), content, "{error:?}");
            assert_eq!(error.is_failed(), failed, "{error:?}");
            // Exactly one classifier fires per variant.
            let fired = [
                error.is_unavailable(),
                error.is_content_not_available(),
                error.is_failed(),
            ]
            .into_iter()
            .filter(|b| *b)
            .count();
            assert_eq!(fired, 1, "{error:?}");
        }
        // Display text keeps the distinguishing detail.
        assert!(
            ClipboardError::Unavailable("headless".into())
                .to_string()
                .contains("headless")
        );
        assert!(
            ClipboardError::Failed("io boom".into())
                .to_string()
                .contains("io boom")
        );
        // Constructors and message() agree with the variants.
        assert_eq!(
            ClipboardError::unavailable("x"),
            ClipboardError::Unavailable("x".into())
        );
        assert_eq!(
            ClipboardError::failed("y"),
            ClipboardError::Failed("y".into())
        );
        assert_eq!(ClipboardError::unavailable("x").message(), Some("x"));
        assert_eq!(ClipboardError::ContentNotAvailable.message(), None);
    }

    #[test]
    fn memory_clipboard_clear_differs_from_setting_empty_text() {
        let mut clipboard = super::MemoryClipboard::new();
        // Setting empty text stores Some(""): has_text, get succeeds.
        clipboard.set_text("").expect("set empty");
        assert!(clipboard.has_text());
        assert_eq!(clipboard.get_text().expect("get empty"), "");
        assert_eq!(clipboard.probe(), Ok(()));

        // clear() stores None instead: has_text false, get reports
        // ContentNotAvailable, yet the backend is still "available".
        clipboard.clear().expect("clear");
        assert!(!clipboard.has_text());
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );
        assert_eq!(clipboard.probe(), Ok(()));

        // with_text("") likewise holds (empty) text, and overwriting
        // works in both directions without display assumptions.
        let mut preset = super::MemoryClipboard::with_text("");
        assert!(preset.has_text());
        assert_eq!(preset.get_text().expect("get preset empty"), "");
        preset.set_text("later").expect("overwrite empty");
        assert_eq!(preset.get_text().expect("get later"), "later");
        preset.clear().expect("clear preset");
        assert!(!preset.has_text());
        // Default-constructed memory clipboard equals new().
        assert_eq!(
            super::MemoryClipboard::default(),
            super::MemoryClipboard::new()
        );
    }

    /// Backend that always fails get_text with a selectable error, to
    /// exercise the trait-default `probe` propagation.
    struct FailingClipboard(ClipboardError);

    impl Clipboard for FailingClipboard {
        fn get_text(&mut self) -> Result<String, ClipboardError> {
            Err(self.0.clone())
        }

        fn set_text(&mut self, _text: &str) -> Result<(), ClipboardError> {
            Err(self.0.clone())
        }
    }

    #[test]
    fn default_probe_propagates_unavailable_and_failed() {
        // ContentNotAvailable collapses to Ok(true) (backend exists,
        // clipboard merely empty)...
        let mut empty = FailingClipboard(ClipboardError::ContentNotAvailable);
        assert_eq!(empty.probe(), Ok(()));

        // ...but Unavailable / Failed propagate as Err, never Ok(false),
        // so callers can distinguish "empty" from "no backend".
        let mut unavailable = FailingClipboard(ClipboardError::Unavailable("headless".into()));
        assert_eq!(
            unavailable.probe(),
            Err(ClipboardError::Unavailable("headless".into()))
        );
        let mut failed = FailingClipboard(ClipboardError::Failed("boom".into()));
        let result = failed.probe();
        assert!(
            matches!(result, Err(ClipboardError::Failed(_))),
            "{result:?}"
        );
        assert!(result.expect_err("failed").is_failed());
    }

    #[test]
    fn stub_default_clear_sets_empty_text() {
        // The local stub does not override clear(): the trait default
        // delegates to set_text(""), which the stub reports as
        // ContentNotAvailable on the next get.
        let mut clipboard = StubClipboard {
            text: "something".to_string(),
        };
        clipboard.clear().expect("default clear");
        assert!(clipboard.text.is_empty());
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );
        assert_eq!(clipboard.probe(), Ok(()));
    }
}
