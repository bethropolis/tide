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

/// The Tide-owned clipboard contract: get/set UTF-8 text.
pub trait Clipboard: Send {
    /// Returns the current clipboard text.
    ///
    /// Fails with [`ClipboardError::ContentNotAvailable`] when the
    /// clipboard is empty or does not hold text.
    fn get_text(&mut self) -> Result<String, ClipboardError>;

    /// Replaces the clipboard contents with `text`.
    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In-memory stub exercising the trait contract without a display server.
    struct MemoryClipboard {
        text: String,
    }

    impl Clipboard for MemoryClipboard {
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
        let mut clipboard = MemoryClipboard {
            text: String::new(),
        };
        assert_eq!(
            clipboard.get_text(),
            Err(ClipboardError::ContentNotAvailable)
        );

        clipboard.set_text("hello tide").expect("set text");
        assert_eq!(clipboard.get_text().expect("get text"), "hello tide");
    }
}
