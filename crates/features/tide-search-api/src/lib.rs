//! Provider-independent fuzzy-search contract.
//!
//! Implementations score candidate labels against a query and return
//! matches ranked best-first. Provider types (for example `nucleo`)
//! never appear in this API; provider selection belongs in
//! `tide-bootstrap`.

#![forbid(unsafe_code)]

use std::path::PathBuf;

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

    /// Like [`search`](Self::search) but returns at most `limit`
    /// matches (best first). `limit == 0` yields no matches without
    /// scoring, so callers can short-circuit cheaply.
    fn search_limited(&self, query: &str, items: &[&str], limit: usize) -> Vec<FuzzyMatch> {
        if limit == 0 {
            return Vec::new();
        }
        let mut results = self.search(query, items);
        results.truncate(limit);
        results
    }

    /// Searches owned `String` labels without the caller having to
    /// build a `Vec<&str>` first. Indices refer to `items`.
    fn search_owned(&self, query: &str, items: &[String]) -> Vec<FuzzyMatch> {
        let borrowed: Vec<&str> = items.iter().map(String::as_str).collect();
        self.search(query, &borrowed)
    }

    /// Searches filesystem `paths` by their lossy string form (for
    /// example `"src/main.rs"`), so path separators are matched
    /// literally and a query such as `"src/main"` finds nested files.
    ///
    /// Returned [`FuzzyMatch`] `index` values refer to `paths`, and
    /// `matched_indices` are UTF-8 byte offsets into the *lossy*
    /// string form of each path (non-UTF-8 components are replaced).
    ///
    /// This lives on the trait (with a default implementation over
    /// [`search`](Self::search)) rather than on any provider type, so
    /// every implementation — and callers holding a
    /// `dyn FuzzyMatcher` — shares one path-search behaviour. The
    /// concrete `&[PathBuf]` slice (rather than a generic
    /// `AsRef<Path>` slice) keeps the trait object-safe.
    fn search_paths(&self, query: &str, paths: &[PathBuf]) -> Vec<FuzzyMatch> {
        let labels: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        self.search_owned(query, &labels)
    }

    /// Returns only the best match, if any item matches.
    fn best_match(&self, query: &str, items: &[&str]) -> Option<FuzzyMatch> {
        self.search_limited(query, items, 1).into_iter().next()
    }
}

/// The unfiltered result set for an empty (or whitespace-only)
/// query: every item in its original order, score `0`, no matched
/// indices (see [`FuzzyMatcher::search`]).
///
/// Shared by implementations so the empty-query behaviour cannot
/// drift between providers.
#[must_use]
pub fn unfiltered_matches(count: usize) -> Vec<FuzzyMatch> {
    (0..count)
        .map(|index| FuzzyMatch {
            index,
            score: 0,
            matched_indices: Vec::new(),
        })
        .collect()
}

impl FuzzyMatch {
    /// Creates a match record.
    #[must_use]
    pub fn new(index: usize, score: u32, matched_indices: Vec<usize>) -> Self {
        Self {
            index,
            score,
            matched_indices,
        }
    }

    /// Whether this is an empty-query placeholder match (score `0`,
    /// no matched indices).
    #[must_use]
    pub fn is_unfiltered(&self) -> bool {
        self.score == 0 && self.matched_indices.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stub matcher implementing only the required method, to prove
    /// the default methods work for any implementor.
    struct StubMatcher;

    impl FuzzyMatcher for StubMatcher {
        fn search(&self, query: &str, items: &[&str]) -> Vec<FuzzyMatch> {
            if query.trim().is_empty() {
                let _ = items;
                return Vec::new();
            }
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.contains(query))
                .map(|(index, _)| FuzzyMatch::new(index, 10, vec![0]))
                .collect()
        }
    }

    #[test]
    fn default_helpers_limit_owned_and_best() {
        let m = StubMatcher;
        let items = ["alpha", "alphabet", "beta"];
        assert_eq!(m.search_limited("alph", &items, 0).len(), 0);
        let limited = m.search_limited("alph", &items, 1);
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].index, 0);

        let owned = vec!["alpha".to_string(), "beta".to_string()];
        let got = m.search_owned("alph", &owned);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].index, 0);

        let best = m.best_match("beta", &items).expect("best");
        assert_eq!(best.index, 2);
        assert!(m.best_match("zzz", &items).is_none());
        assert!(!best.is_unfiltered());
        assert!(FuzzyMatch::new(0, 0, Vec::new()).is_unfiltered());
    }

    #[test]
    fn unfiltered_matches_and_default_search_paths() {
        assert!(unfiltered_matches(0).is_empty());
        let all = unfiltered_matches(3);
        assert_eq!(
            all.iter().map(|m| m.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert!(all.iter().all(FuzzyMatch::is_unfiltered));

        // The default `search_paths` works for any implementor over
        // lossy path labels; indices refer to the path slice.
        let m = StubMatcher;
        let paths = [PathBuf::from("src/alpha.rs"), PathBuf::from("beta.rs")];
        let got = m.search_paths("alph", &paths);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].index, 0);
    }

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

    #[test]
    fn default_helpers_handle_oversized_limit_and_empty_inputs() {
        let m = StubMatcher;
        let items = ["alpha", "alphabet", "beta"];

        // A limit larger than the match count returns every match.
        let all = m.search_limited("alph", &items, 99);
        assert_eq!(all.iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 1]);
        // Limit 1 through the default helper is exactly best_match.
        let one = m.search_limited("alph", &items, 1);
        assert_eq!(one.len(), 1);
        assert_eq!(m.best_match("alph", &items), one.into_iter().next());

        // Empty inputs never panic and yield no matches.
        assert!(m.search_owned("alph", &[]).is_empty());
        assert!(m.search_owned("", &[]).is_empty());
        assert!(m.best_match("alph", &[]).is_none());
        assert!(m.search_limited("alph", &[], 5).is_empty());

        // search_owned indices refer to positions in the owned slice,
        // even when an earlier element does not match.
        let owned = vec!["beta".to_string(), "alpha".to_string()];
        let got = m.search_owned("alph", &owned);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].index, 1);
        assert_eq!(owned[got[0].index], "alpha");
    }

    #[test]
    fn is_unfiltered_requires_both_zero_score_and_no_indices() {
        assert!(FuzzyMatch::new(3, 0, Vec::new()).is_unfiltered());
        // A scored match with no indices is not the empty-query marker.
        assert!(!FuzzyMatch::new(0, 1, Vec::new()).is_unfiltered());
        // A zero score carrying matched indices is not either.
        assert!(!FuzzyMatch::new(0, 0, vec![0]).is_unfiltered());
    }
}
