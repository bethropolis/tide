//! Shared identifiers and foundational value types for Tide.
//!
//! These types are deliberately provider-free: no `crop`, `pulldown-cmark`,
//! `ratatui`, or other implementation types appear here.
//!
//! Modules: [`revision`] (buffer/request counters), [`coordinate`]
//! (byte/grapheme/cell newtypes), [`source_range`] (byte ranges), and
//! [`paths`] (pure config-path/sanitisation helpers shared by the
//! persistence crates). All items are re-exported at the crate root.

#![forbid(unsafe_code)]

pub mod coordinate;
pub mod paths;
pub mod revision;
pub mod source_range;

pub use coordinate::{ByteOffset, CellColumn, GraphemeIndex};
pub use revision::{RequestId, Revision};
pub use source_range::SourceRange;
