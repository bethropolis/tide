//! Background syntax highlighting for mid-sized code files.
//!
//! Highlighting a code file costs real time (about 158 ms at 60 KB and
//! 725 ms at 300 KB), so opening one used to freeze the UI. Instead the
//! file is shown as plain text at once, a [`HighlightRequest`] is queued
//! for a worker (owned by the CLI / bootstrap, like the render and git
//! workers), and the result is applied only if the buffer revision, path
//! and language still match. Applying bumps `syntax_epoch` so cached
//! layouts are rebuilt with colours.
//!
//! Only sources of [`ASYNC_MIN_BYTES`]..=`SYNTAX_MAX_BYTES` take this
//! path, and only when the composition root enabled it
//! (`with_async_highlight`); everything else highlights synchronously or
//! not at all.

use std::path::PathBuf;
use std::sync::Arc;

use tide_buffer_api::TextBuffer;
use tide_markdown_api::MarkdownParser;
use tide_syntax_api::{HighlightedSpan, SyntaxHighlighter};
use tide_types::Revision;

use crate::App;
use crate::types::AppError;

/// Smallest source (bytes) highlighted off-thread; below this the
/// synchronous cost is small enough not to be felt.
pub(crate) const ASYNC_MIN_BYTES: usize = 32 * 1024;

/// One highlight job for the worker.
#[derive(Debug, Clone)]
pub struct HighlightRequest {
    /// Request id minted by the app (never 0).
    pub id: u64,
    /// Buffer revision the source came from.
    pub revision: Revision,
    /// Document path at submit time (a rebound tab must not adopt it).
    pub path: Option<PathBuf>,
    /// Language hint (the layout's plain-mode hint).
    pub hint: Option<String>,
    /// The text to highlight.
    pub source: Arc<str>,
}

/// The worker's answer to one [`HighlightRequest`].
#[derive(Debug)]
pub struct HighlightResult {
    pub id: u64,
    pub revision: Revision,
    /// Spans partitioning the source, or why highlighting failed.
    pub spans: Result<Arc<[HighlightedSpan]>, String>,
}

/// Highlight spans computed earlier for one exact source text.
///
/// Implements [`SyntaxHighlighter`] so layout code needs no changes: it
/// returns the stored spans when asked about the same text and language,
/// and the plain fallback otherwise.
pub(crate) struct PrecomputedHighlighter {
    source: Arc<str>,
    hint: Option<String>,
    spans: Arc<[HighlightedSpan]>,
}

impl PrecomputedHighlighter {
    /// Whether these spans describe exactly `source` under `hint`.
    pub(crate) fn matches(&self, source: &str, hint: Option<&str>) -> bool {
        self.hint.as_deref() == hint && *self.source == *source
    }
}

impl SyntaxHighlighter for PrecomputedHighlighter {
    fn highlight(&self, source: &str, language_hint: Option<&str>) -> Arc<[HighlightedSpan]> {
        if self.matches(source, language_hint) {
            Arc::clone(&self.spans)
        } else {
            self.highlight_plain(source)
        }
    }
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Enables the background highlight path (the composition root calls
    /// this once its worker pump exists; tests leave it off and keep the
    /// synchronous behaviour).
    #[must_use]
    pub fn with_async_highlight(mut self, enabled: bool) -> Self {
        self.highlight_async = enabled;
        if !enabled {
            self.highlight_pending = None;
            self.highlight_outbox = None;
            self.highlighted = None;
        }
        // Layouts made under the old setting must not be reused.
        self.syntax_epoch = self.syntax_epoch.saturating_add(1);
        let _ = self.refresh_force_sync();
        self
    }

    /// Takes the queued highlight request for the owner (CLI) pump.
    pub fn drain_highlight_request(&mut self) -> Option<HighlightRequest> {
        self.highlight_outbox.take()
    }

    /// The highlighter to use for `source` in the plain layout.
    ///
    /// Returns the precomputed one when it matches, `None` (plain text)
    /// while a request is outstanding, and queues that request first when
    /// none covers this revision yet.
    pub(crate) fn async_highlighter(
        &mut self,
        source: &Arc<str>,
        hint: Option<&str>,
    ) -> Option<Arc<PrecomputedHighlighter>> {
        if let Some(ready) = &self.highlighted
            && ready.matches(source, hint)
        {
            return Some(Arc::clone(ready));
        }
        let revision = self.buffer.revision();
        let covered = self
            .highlight_pending
            .is_some_and(|(_, pending_revision)| pending_revision == revision)
            || self.highlight_gave_up == Some(revision);
        if !covered && self.syntax.is_some() {
            self.next_highlight_id = self.next_highlight_id.max(1);
            let id = self.next_highlight_id;
            self.next_highlight_id = id.saturating_add(1);
            self.highlight_pending = Some((id, revision));
            self.highlight_outbox = Some(HighlightRequest {
                id,
                revision,
                path: self.path.clone(),
                hint: hint.map(str::to_owned),
                source: Arc::clone(source),
            });
        }
        None
    }

    /// Applies a worker result; `Ok(true)` when it changed the view.
    /// Stale results (other id, revision, path or language) are dropped.
    pub fn apply_highlight_result(
        &mut self,
        request: &HighlightRequest,
        result: HighlightResult,
    ) -> Result<bool, AppError> {
        let current = self.highlight_pending;
        if current != Some((result.id, result.revision)) || result.id != request.id {
            return Ok(false);
        }
        self.highlight_pending = None;
        let hint = self.plain_syntax_hint_for_highlight();
        if result.revision != self.buffer.revision()
            || request.path != self.path
            || request.hint != hint
        {
            // The document moved on; the next refresh asks again.
            return Ok(false);
        }
        match result.spans {
            Err(_) => {
                // Stay plain for this revision rather than retrying forever.
                self.highlight_gave_up = Some(result.revision);
                Ok(false)
            }
            Ok(spans) => {
                self.highlighted = Some(Arc::new(PrecomputedHighlighter {
                    source: Arc::clone(&request.source),
                    hint: request.hint.clone(),
                    spans,
                }));
                self.syntax_epoch = self.syntax_epoch.saturating_add(1);
                self.refresh()?;
                Ok(true)
            }
        }
    }

    /// The worker died: forget what it held so nothing waits for it.
    pub fn abandon_highlight(&mut self) {
        self.highlight_pending = None;
        // Plain until the next edit or tab switch re-asks.
        self.highlight_gave_up = Some(self.buffer.revision());
    }

    /// Whether a highlight result is still awaited.
    #[must_use]
    pub(crate) fn highlight_inflight(&self) -> bool {
        self.highlight_pending.is_some() || self.highlight_outbox.is_some()
    }
}
