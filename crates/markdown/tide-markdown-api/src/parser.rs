//! Parser contract: error, capabilities, and the [`MarkdownParser`] trait.

use tide_document::Document;
use tide_types::Revision;

/// Errors returned by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The parser failed with a provider-specific message.
    #[error("markdown parse failed: {0}")]
    Failed(String),
}

/// Provider-independent feature set reported by a [`MarkdownParser`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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
        }
    }

    /// Whether this parser was configured to produce tables.
    #[must_use]
    pub const fn supports_tables(self) -> bool {
        self.tables
    }
}

/// Parses Markdown source at a known buffer revision into a semantic document.
///
/// Implementations must be usable through `&self` (interior synchronization
/// if they cache); see [`crate::CachingParser`] for the caching adapter,
/// which implements this trait via a lock-protected cache.
pub trait MarkdownParser: Send + Sync {
    /// Parses `source` (the full buffer contents at `revision`).
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError>;

    /// Feature set this parser was configured with. Defaults to plain
    /// CommonMark (no extensions).
    fn capabilities(&self) -> ParserCapabilities {
        ParserCapabilities::default()
    }
}
