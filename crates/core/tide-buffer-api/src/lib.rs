//! Provider-independent text-buffer contract.
//!
//! The buffer is the canonical source of document contents. Implementations
//! (initially `crop` behind `tide-buffer-crop`) must not leak provider types
//! through this API: all positions are [`SourceRange`] byte offsets and all
//! edits report a [`Revision`] plus the text they displaced, so history and
//! derived-data invalidation never need provider knowledge.

#![forbid(unsafe_code)]

pub mod buffer;
pub mod error;
pub mod outcome;
pub mod validation;

pub use buffer::TextBuffer;
pub use error::BufferError;
pub use outcome::EditOutcome;
pub use tide_types::{ByteOffset, Revision, SourceRange};
pub use validation::{validate_point, validate_range};
