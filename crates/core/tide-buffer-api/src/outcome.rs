//! The outcome of a successful buffer edit.

use tide_types::{Revision, SourceRange};

/// The outcome of a successful buffer edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    /// Buffer revision after the edit.
    pub revision: Revision,
    /// The range that was replaced.
    pub range: SourceRange,
    /// Text that occupied `range` before the edit (for undo/redo).
    pub deleted: String,
    /// Number of bytes inserted in place of `range` (a byte length).
    pub inserted_len: usize,
}

impl EditOutcome {
    /// The range the inserted text now occupies (post-edit coordinates):
    /// `[range.start, range.start + inserted_len)`.
    ///
    /// This is the range an undo must replace with [`Self::deleted`].
    #[must_use]
    pub fn inserted_range(&self) -> SourceRange {
        SourceRange {
            start: self.range.start,
            end: self.range.start.saturating_add(self.inserted_len),
        }
    }

    /// Whether the edit changed nothing (no bytes removed or inserted).
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.deleted.is_empty() && self.inserted_len == 0
    }

    /// Net change in buffer length caused by the edit, in bytes
    /// (negative when more was deleted than inserted).
    #[must_use]
    pub fn len_delta(&self) -> isize {
        isize::try_from(self.inserted_len).unwrap_or(isize::MAX)
            - isize::try_from(self.deleted.len()).unwrap_or(isize::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tide_types::ByteOffset;
    #[test]
    fn edit_outcome_helpers() {
        let grown = EditOutcome {
            revision: Revision(1),
            range: SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(5),
            },
            deleted: "abc".to_owned(),
            inserted_len: 4,
        };
        assert_eq!(
            grown.inserted_range(),
            SourceRange {
                start: ByteOffset(2),
                end: ByteOffset(6)
            }
        );
        assert!(!grown.is_noop());
        assert_eq!(grown.len_delta(), 1);

        let shrunk = EditOutcome {
            revision: Revision(2),
            range: SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(3),
            },
            deleted: "xyz".to_owned(),
            inserted_len: 1,
        };
        assert_eq!(shrunk.len_delta(), -2);

        let noop = EditOutcome {
            revision: Revision(3),
            range: SourceRange::point(ByteOffset(0)),
            deleted: String::new(),
            inserted_len: 0,
        };
        assert!(noop.is_noop());
        assert_eq!(noop.inserted_range(), SourceRange::point(ByteOffset(0)));
    }
    #[test]
    fn edit_outcome_delete_only_and_zero_delta() {
        // A pure deletion inserts nothing, so its inserted range (what an
        // undo must replace) is the empty point at the deletion start.
        let deleted_only = EditOutcome {
            revision: Revision(4),
            range: SourceRange {
                start: ByteOffset(3),
                end: ByteOffset(8),
            },
            deleted: "hello".to_owned(),
            inserted_len: 0,
        };
        assert!(!deleted_only.is_noop());
        assert_eq!(
            deleted_only.inserted_range(),
            SourceRange::point(ByteOffset(3))
        );
        assert_eq!(deleted_only.len_delta(), -5);

        // Equal-length replacement has zero delta but is not a noop.
        let swapped = EditOutcome {
            revision: Revision(5),
            range: SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(2),
            },
            deleted: "ab".to_owned(),
            inserted_len: 2,
        };
        assert_eq!(swapped.len_delta(), 0);
        assert!(!swapped.is_noop());
        assert_eq!(
            swapped.inserted_range(),
            SourceRange {
                start: ByteOffset(0),
                end: ByteOffset(2)
            }
        );

        // Inserted text that is empty while deleted text is not is a
        // deletion; both empty is the only noop shape.
        let replaced_with_empty = EditOutcome {
            deleted: "x".to_owned(),
            ..EditOutcome {
                revision: Revision(6),
                range: SourceRange::point(ByteOffset(0)),
                deleted: String::new(),
                inserted_len: 0,
            }
        };
        assert!(!replaced_with_empty.is_noop());
        assert_eq!(replaced_with_empty.len_delta(), -1);
    }
}
