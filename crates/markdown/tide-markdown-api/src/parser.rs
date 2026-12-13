//! Parser contract: error, capabilities, and the [`MarkdownParser`] trait.

use tide_document::Document;
use tide_types::{Revision, SourceRange};

/// Errors returned by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The parser failed with a provider-specific message.
    #[error("markdown parse failed: {0}")]
    Failed(String),
}

/// Provider-independent feature set reported by a [`MarkdownParser`].
///
/// This struct is also part of the parse-cache key (see
/// [`crate::CachingParser`]): two parsers whose capabilities differ
/// — including only in `badge_endpoint_host` — never serve each
/// other's retained documents, because endpoint-dependent badge
/// recognition produces different `Document`s from the same source.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ParserCapabilities {
    /// GitHub Flavored Markdown is enabled.
    pub gfm: bool,
    /// GFM tables are parsed into `BlockKind::TableCell` blocks.
    pub tables: bool,
    /// Strikethrough (`~~text~~`) is parsed into `InlineKind::Strikethrough`.
    pub strikethrough: bool,
    /// Task-list markers (`- [ ]`, `- [x]`) are recognised, kept in the
    /// item's plain text as `[ ] ` / `[x] `, and mirrored in
    /// [`tide_document::Block::task`].
    pub task_lists: bool,
    /// Footnotes (references and definitions) are parsed rather than dropped.
    pub footnotes: bool,
    /// Badge-endpoint host this parser recognises badge URLs under
    /// (host-normalised: lowercased, no scheme/path), or `None` when
    /// the parser reports no endpoint (the default for parsers that
    /// do not do badge recognition, preserving their existing
    /// constructors and cache identity).
    pub badge_endpoint_host: Option<String>,
}

impl ParserCapabilities {
    /// The full GFM feature set (as enabled by the pulldown-cmark adapter).
    #[must_use]
    pub const fn gfm_full() -> Self {
        Self {
            gfm: true,
            tables: true,
            strikethrough: true,
            task_lists: true,
            footnotes: true,
            badge_endpoint_host: None,
        }
    }

    /// This capability set with the given badge-endpoint host
    /// reported (builder style; the host is stored verbatim — parsers
    /// should pass their already-normalised effective host so cache
    /// keys compare equal across equivalent spellings).
    #[must_use]
    pub fn with_badge_endpoint_host(mut self, host: impl Into<String>) -> Self {
        self.badge_endpoint_host = Some(host.into());
        self
    }

    /// Whether this parser was configured to produce tables.
    #[must_use]
    pub fn supports_tables(&self) -> bool {
        self.tables
    }
}

/// One windowed-reparse attempt (design §3.2): reparse only
/// `window` of the post-edit `source` at `revision`, given the
/// pre-edit `previous` document and the edit's `len_delta` (net
/// bytes inserted minus deleted). The implementor seeds any
/// parse-local counters from `previous`'s prefix blocks and
/// verifies resynchronisation against its suffix — the caller's
/// window expansion is not trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowedParseRequest<'a> {
    /// Full post-edit buffer contents.
    pub source: &'a str,
    /// Revision of `source`.
    pub revision: Revision,
    /// Post-edit byte range to reparse.
    pub window: SourceRange,
    /// Document parsed from the pre-edit source.
    pub previous: &'a Document,
    /// Net length change of the edit that produced `source`.
    pub len_delta: isize,
}

/// Parses Markdown source at a known buffer revision into a semantic document.
///
/// Implementations must be usable through `&self` (interior synchronization
/// if they cache); see [`crate::CachingParser`] for the caching adapter,
/// which implements this trait via a lock-protected cache.
pub trait MarkdownParser: Send + Sync {
    /// Parses `source` (the full buffer contents at `revision`).
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError>;

    /// Attempts to reparse only `req.window` of the post-edit source.
    ///
    /// On success returns `Ok(Some(document))` where `document` is
    /// the **full spliced document**: `req.previous` with the
    /// reparsed window spliced in (prefix blocks untouched, window
    /// blocks inserted in post-edit coordinates with prefix-seeded
    /// table/details ids, suffix blocks shifted by `req.len_delta`
    /// — design §3.4 step 6, via
    /// `tide_document::Document::splice_window`). The result must
    /// be provably identical to `parse(req.source, req.revision)`
    /// (derived `PartialEq`, ids included); on any doubt the
    /// implementor returns `Ok(None)` and the caller falls back to
    /// a whole-document parse. `None` is therefore the fallback
    /// signal, and it is also the [`MarkdownParser`] default: a
    /// parser that only implements [`parse`](Self::parse)
    /// advertises no windowed capability and every caller simply
    /// whole-parses, exactly as before.
    fn parse_windowed(
        &self,
        _req: WindowedParseRequest<'_>,
    ) -> Result<Option<Document>, ParseError> {
        Ok(None)
    }

    /// Feature set this parser was configured with. Defaults to plain
    /// CommonMark (no extensions).
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities::default()
    }
}
