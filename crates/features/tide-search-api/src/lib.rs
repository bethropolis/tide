//! Provider-independent fuzzy-search contract.
//!
//! Implementations score candidate labels against a query and return
//! matches ranked best-first. Provider types (for example `nucleo`)
//! never appear in this API; provider selection belongs in
//! `tide-bootstrap`.

#![forbid(unsafe_code)]

/// A single scored fuzzy-search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Index of the matched item within the slice passed to
    /// [`FuzzyMatcher::search`].
    pub index: usize,
    /// Match score; higher is better. Scores are only comparable within
    /// a single search: they are not stable across queries or providers.
    /// An empty (or whitespace-only) query scores every item `0`.
    pub score: u32,
    /// UTF-8 byte offsets (start byte of each matched character) of the
    /// characters in the matched item that the query matched, in
    /// ascending order with duplicates removed. Empty for an empty query.
    ///
    /// These are byte offsets into the item string (see `AGENTS.md` on
    /// coordinates), so `item[offset..]` starts at a matched character.
    pub matched_indices: Vec<usize>,
}

/// Searches a list of labels for the ones matching a fuzzy query.
///
/// Implementations must be usable shared across threads
/// (`Send + Sync`) and must not panic on any query/item input.
pub trait FuzzyMatcher: Send + Sync {
    /// Returns the items matching `query`, best match first.
    ///
    /// Ties are broken by shorter item first (so an exact match beats
    /// a longer prefix match at equal score), then by the item's
    /// original position in `items`, so results are deterministic.
    ///
    /// An empty or whitespace-only `query` matches every item in its
    /// original order with score `0` and no matched indices, which lets
    /// callers show an unfiltered list before the user types anything.
    /// Items that do not match are omitted entirely.
    fn search(&self, query: &str, items: &[&str]) -> Vec<FuzzyMatch>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_fields_are_accessible() {
        let m = FuzzyMatch {
            index: 2,
            score: 42,
            matched_indices: vec![0, 3],
        };
        assert_eq!(m.index, 2);
        assert_eq!(m.score, 42);
        assert_eq!(m.matched_indices, vec![0, 3]);
    }
}
