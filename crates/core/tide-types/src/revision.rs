//! Monotonic revision and request identifiers.
//!
//! Derived data is tagged with the [`Revision`] it was computed from so
//! stale background results can be discarded (AGENTS.md: tag background
//! results with the source revision used to compute them).

/// Monotonic revision of a text buffer.
///
/// Every successful edit produces a new revision.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    /// The revision every buffer starts at.
    pub const INITIAL: Self = Self(0);

    /// Returns the next revision after this one.
    ///
    /// Saturates at `u64::MAX` instead of overflowing, so a buffer can
    /// never wrap back to a previously-seen revision.
    #[must_use]
    pub fn next(self) -> Self {
        self.saturating_next()
    }

    /// The revision after this one, or `None` at `u64::MAX`.
    #[must_use]
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    /// The revision after this one, saturating at `u64::MAX`.
    #[must_use]
    pub fn saturating_next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Whether this revision was computed from strictly newer content.
    #[must_use]
    pub fn is_after(self, other: Self) -> bool {
        self > other
    }

    /// Number of edits between this revision and `other` (`other` first).
    ///
    /// Returns `None` if `other` is after this revision.
    #[must_use]
    pub fn distance_from(self, other: Self) -> Option<u64> {
        self.0.checked_sub(other.0)
    }

    /// The raw revision counter value.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Identifier for an in-flight request (search, parse, layout, ...).
///
/// Responses carry the request id (and, for document-derived work, the
/// source revision) so results can be matched to the work that produced them.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(transparent)]
pub struct RequestId(pub u64);

impl RequestId {
    /// The first request id.
    pub const INITIAL: Self = Self(0);

    /// Returns the next request id, saturating at `u64::MAX`.
    #[must_use]
    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// The raw request counter value.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_increments() {
        assert_eq!(Revision::INITIAL.next(), Revision(1));
        assert!(Revision(2) > Revision(1));
    }
    #[test]
    fn revision_saturates_and_measures_distance() {
        assert_eq!(Revision(u64::MAX).next(), Revision(u64::MAX));
        assert_eq!(Revision(u64::MAX).checked_next(), None);
        assert_eq!(Revision(9).distance_from(Revision(4)), Some(5));
        assert_eq!(Revision(4).distance_from(Revision(9)), None);
        assert!(Revision(9).is_after(Revision(4)));
        assert_eq!(RequestId::INITIAL.next(), RequestId(1));
        assert_eq!(
            RequestId(u64::MAX).next(),
            RequestId(u64::MAX),
            "request ids saturate rather than wrap onto a live id"
        );
    }
    #[test]
    fn revision_saturating_next_at_max() {
        let max = Revision(u64::MAX);
        assert_eq!(max.saturating_next(), max);
        assert_eq!(max.next(), max);
        assert_eq!(max.checked_next(), None);
        assert_eq!(Revision(u64::MAX - 1).saturating_next(), max);
        assert_eq!(Revision(u64::MAX - 1).checked_next(), Some(max));
        assert_eq!(Revision::INITIAL.saturating_next(), Revision(1));
    }
    #[test]
    fn distance_from_and_is_after_are_symmetric() {
        for (higher, lower) in [
            (0_u64, 0_u64),
            (1, 0),
            (9, 4),
            (u64::MAX, 0),
            (u64::MAX, u64::MAX - 1),
        ] {
            let (hi, lo) = (Revision(higher), Revision(lower));
            assert_eq!(
                hi.distance_from(lo),
                Some(higher - lower),
                "{hi:?} from {lo:?}"
            );
            assert_eq!(
                lo.distance_from(hi),
                if higher == lower { Some(0) } else { None }
            );
            assert_eq!(hi.is_after(lo), higher > lower);
            assert_eq!(lo.is_after(hi), lower > higher);
            assert!(!hi.is_after(hi), "a revision is never after itself");
            assert_eq!(hi.distance_from(hi), Some(0));
        }
    }
}
