//! Tide's semantic Markdown document representation.
//!
//! This model is independent of any parser or renderer: a block records what
//! it *is* (heading, paragraph, code block, ...), the plain text it contains
//! with markup removed, and — for every grapheme of that plain text — the
//! source byte range it came from. Layout and hit-testing use that mapping
//! to convert between rendered positions and source edits without ever
//! reconstructing source from rendered output.
//!
//! Modules: [`block`] (leaf blocks, spans, coherence validation),
//! [`document`] (revision-tagged document), [`line_index`] (byte-offset
//! line index), and [`dirty`] (save-state tracking).

#![forbid(unsafe_code)]

pub mod block;
pub mod dirty;
pub mod document;
pub mod line_index;

pub use block::{
    Block, BlockAlign, BlockInvariantError, BlockKind, DetailsPart, InlineKind, InlineSpan,
    QuoteKind, TableAlign, TableCellInfo, TaskState,
};
pub use dirty::DirtyTracker;
pub use document::{Document, DocumentInvariantError, SpliceInfo};
pub use line_index::LineIndex;
