//! `nucleo`-backed implementation of the [`FuzzyMatcher`] contract.
//!
//! Matching itself is synchronous and in-process: the low-level
//! `nucleo` matcher engine scores each item on the calling thread
//! instead of using `nucleo`'s background worker pool. That keeps the
//! adapter deterministic and simple for interactive-sized item lists;
//! a streaming/large-list consumer can layer the async `nucleo`
//! worker on top of the same [`tide_search_api`] contract later.

#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::path::Path;
use std::sync::Mutex;

use nucleo::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher as EngineMatcher, Utf32Str};
use tide_search_api::{FuzzyMatch, FuzzyMatcher};

/// Fuzzy matcher backed by the `nucleo` crate.
///
/// The `nucleo` engine carries ~135 KiB of reusable scratch state, so
/// one engine is kept behind a mutex and reused across searches
/// instead of being rebuilt per query. Searches serialise on that
/// mutex; each individual match is allocation-light.
#[derive(Debug, Default)]
pub struct NucleoFuzzyMatcher {
    engine: Mutex<EngineMatcher>,
}

impl NucleoFuzzyMatcher {
    /// Creates a matcher with `nucleo`'s default configuration
    /// (case-smart: a lowercase query ignores case, an uppercase
    /// letter in the query makes that letter case-sensitive;
    /// diacritics in items are normalised for ASCII queries).
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: Mutex::new(EngineMatcher::new(Config::DEFAULT)),
        }
    }

    /// Searches filesystem `paths` by their lossy string form (for
    /// example `"src/main.rs"`), so path separators are matched
    /// literally and a query such as `"src/main"` or `"smain"` finds
    /// nested files.
    ///
    /// Returned [`FuzzyMatch`] `index` values refer to `paths`, and
    /// `matched_indices` are UTF-8 byte offsets into the *lossy*
    /// string form of each path (non-UTF-8 components are replaced).
    #[must_use]
    pub fn search_paths(&self, query: &str, paths: &[impl AsRef<Path>]) -> Vec<FuzzyMatch> {
        let labels: Vec<String> = paths
            .iter()
            .map(|p| p.as_ref().to_string_lossy().into_owned())
            .collect();
        let borrowed: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.search(query, &borrowed)
    }
}

impl FuzzyMatcher for NucleoFuzzyMatcher {
    fn search(&self, query: &str, items: &[&str]) -> Vec<FuzzyMatch> {
        if query.trim().is_empty() {
            return items
                .iter()
                .enumerate()
                .map(|(index, _)| FuzzyMatch {
                    index,
                    score: 0,
                    matched_indices: Vec::new(),
                })
                .collect();
        }

        // `Pattern::new` (not `parse`): whitespace splits the query
        // into independently matched fuzzy words, but characters such
        // as `^`, `$`, `!` and `'` in the query are literal text, not
        // nucleo pattern syntax.
        let pattern = Pattern::new(
            query,
            CaseMatching::Smart,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );

        // Recover from poisoning instead of panicking: the engine
        // holds no invariant a panic could leave corrupted beyond
        // scratch state, which the next match overwrites.
        let mut engine = match self.engine.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let mut char_buf: Vec<char> = Vec::new();
        let mut char_indices: Vec<u32> = Vec::new();
        let mut results: Vec<FuzzyMatch> = Vec::new();

        for (index, item) in items.iter().enumerate() {
            char_indices.clear();
            let haystack = Utf32Str::new(item, &mut char_buf);
            let Some(score) = pattern.indices(haystack, &mut engine, &mut char_indices) else {
                continue;
            };
            // nucleo reports matched *character* positions; convert
            // them to UTF-8 byte offsets of those characters.
            let byte_offsets: Vec<usize> = item.char_indices().map(|(byte, _)| byte).collect();
            let mut matched_indices: Vec<usize> = char_indices
                .iter()
                .filter_map(|&char_pos| byte_offsets.get(char_pos as usize).copied())
                .collect();
            matched_indices.sort_unstable();
            matched_indices.dedup();
            results.push(FuzzyMatch {
                index,
                score,
                matched_indices,
            });
        }

        // nucleo scores an exact match and a longer prefix match
        // equally (trailing characters are unpenalised), so break
        // ties toward the shorter item: exact beats prefix.
        results.sort_by(|a, b| {
            (Reverse(a.score), items[a.index].chars().count(), a.index).cmp(&(
                Reverse(b.score),
                items[b.index].chars().count(),
                b.index,
            ))
        });
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(matches: &[FuzzyMatch]) -> Vec<usize> {
        matches.iter().map(|m| m.index).collect()
    }

    #[test]
    fn exact_beats_prefix_beats_substring() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["xxfoo", "foobar", "foo", "fxoxox"];
        let matches = matcher.search("foo", &items);
        let order = order(&matches);
        // Exact match first, then the prefix match, then mid-string.
        assert_eq!(
            order.first(),
            Some(&2),
            "exact 'foo' should win: {matches:?}"
        );
        assert_eq!(
            order.get(1),
            Some(&1),
            "prefix 'foobar' second: {matches:?}"
        );
        assert_eq!(
            order.last(),
            Some(&0),
            "substring 'xxfoo' last: {matches:?}"
        );
    }

    #[test]
    fn empty_query_returns_all_in_order() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["beta", "alpha", "gamma"];
        for query in ["", "   ", "\t"] {
            let matches = matcher.search(query, &items);
            assert_eq!(order(&matches), vec![0, 1, 2], "query={query:?}");
            assert!(matches.iter().all(|m| m.score == 0));
            assert!(matches.iter().all(|m| m.matched_indices.is_empty()));
        }
    }

    #[test]
    fn unicode_labels_match_with_byte_indices() {
        let matcher = NucleoFuzzyMatcher::new();
        // "é" is 2 UTF-8 bytes at bytes 3..5: c=0, a=1, f=2, é=3.
        let items = ["café.rs", "plain.txt"];
        let matches = matcher.search("é", &items);
        assert_eq!(order(&matches), vec![0]);
        assert_eq!(matches[0].matched_indices, vec![3]);
        assert!(items[0][matches[0].matched_indices[0]..].starts_with('é'));

        // Diacritic-insensitive ASCII query also finds the label.
        let matches = matcher.search("cafe", &items);
        assert_eq!(order(&matches), vec![0], "{matches:?}");
    }

    #[test]
    fn ascii_matched_indices_point_at_chars() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["foobar"];
        let matches = matcher.search("fb", &items);
        assert_eq!(matches.len(), 1);
        let item = items[matches[0].index];
        let hit: String = matches[0]
            .matched_indices
            .iter()
            .map(|&b| item[b..].chars().next().expect("char boundary"))
            .collect();
        assert_eq!(hit, "fb");
        assert_eq!(matches[0].matched_indices, vec![0, 3]);
    }

    #[test]
    fn non_matching_items_are_omitted() {
        let matcher = NucleoFuzzyMatcher::new();
        let matches = matcher.search("zzz", &["alpha", "beta"]);
        assert!(matches.is_empty());
        assert!(matcher.search("anything", &[]).is_empty());
        assert!(matcher.search("", &[]).is_empty());
    }

    #[test]
    fn lowercase_query_ignores_case() {
        let matcher = NucleoFuzzyMatcher::new();
        let matches = matcher.search("foo", &["FooBar", "unrelated"]);
        assert_eq!(order(&matches), vec![0]);
    }

    #[test]
    fn multi_word_query_needs_every_word() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["foo only", "foo and bar", "bar then foo"];
        let matches = matcher.search("foo bar", &items);
        let mut got = order(&matches);
        got.sort_unstable();
        assert_eq!(got, vec![1, 2]);
    }

    #[test]
    fn special_characters_are_literal() {
        // With `Pattern::new`, `^foo` is not an anchored pattern.
        let matcher = NucleoFuzzyMatcher::new();
        let matches = matcher.search("^foo", &["^foobar", "foo"]);
        assert_eq!(order(&matches), vec![0], "{matches:?}");
    }

    #[test]
    fn path_search_matches_separators_and_nested_names() {
        use std::path::PathBuf;
        let matcher = NucleoFuzzyMatcher::new();
        let paths = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("docs/guide.md"),
            PathBuf::from("src/lib.rs"),
        ];
        // Literal separator in the query.
        let got = matcher.search_paths("src/main", &paths);
        assert_eq!(order(&got), vec![0], "{got:?}");
        // Fuzzy across the separator.
        let got = matcher.search_paths("smain", &paths);
        assert_eq!(order(&got), vec![0], "{got:?}");
        // Empty query lists every path unfiltered.
        let got = matcher.search_paths("", &paths);
        assert_eq!(order(&got), vec![0, 1, 2]);
        assert!(got.iter().all(FuzzyMatch::is_unfiltered));
        // Trait default limit helper composes with this matcher.
        let got = matcher.search_limited("src", &["src/a", "src/b", "other"], 1);
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn matcher_is_reusable_across_searches() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["alpha", "beta"];
        assert_eq!(order(&matcher.search("alp", &items)), vec![0]);
        assert_eq!(order(&matcher.search("bet", &items)), vec![1]);
        assert_eq!(order(&matcher.search("alp", &items)), vec![0]);
    }
}
