//! Provider-independent Markdown parser contract.
//!
//! Implementations turn canonical source text into a Tide semantic
//! [`tide_document::Document`]. Parser-specific types (pulldown-cmark events,
//! ranges, options) never appear in this API.

pub use tide_document::{Block, BlockKind, Document, InlineKind, InlineSpan};
pub use tide_types::{Revision, SourceRange};

/// Errors returned by Markdown parsing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The parser failed with a provider-specific message.
    #[error("markdown parse failed: {0}")]
    Failed(String),
}

/// Parses Markdown source at a known buffer revision into a semantic document.
pub trait MarkdownParser: Send + Sync {
    /// Parses `source` (the full buffer contents at `revision`).
    fn parse(&self, source: &str, revision: Revision) -> Result<Document, ParseError>;
}
