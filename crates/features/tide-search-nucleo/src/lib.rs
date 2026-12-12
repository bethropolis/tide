//! `nucleo-matcher`-backed implementation of the [`FuzzyMatcher`]
//! contract.
//!
//! Matching itself is synchronous and in-process: the low-level
//! `nucleo-matcher` engine (the sync core that the `nucleo` crate
//! re-exports) scores each item on the calling thread instead of
//! using `nucleo`'s background worker pool, so this adapter pulls
//! in neither `rayon` nor the async worker. That keeps it
//! deterministic and simple for interactive-sized item lists; a
//! streaming/large-list consumer can layer the async `nucleo`
//! worker on top of the same [`tide_search_api`] contract later
//! (reintroducing the `nucleo` provider behind this crate boundary).

#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::sync::Mutex;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher as EngineMatcher, Utf32Str};
use tide_search_api::{FuzzyMatch, FuzzyMatcher, unfiltered_matches};

/// Fuzzy matcher backed by the `nucleo-matcher` crate.
///
/// The `nucleo-matcher` engine carries ~135 KiB of reusable scratch state, so
/// one engine is kept behind a mutex and reused across searches
/// instead of being rebuilt per query. Searches serialise on that
/// mutex; each individual match is allocation-light.
#[derive(Debug, Default)]
pub struct NucleoFuzzyMatcher {
    engine: Mutex<EngineMatcher>,
}

impl NucleoFuzzyMatcher {
    /// Creates a matcher with `nucleo-matcher`'s default configuration
    /// (case-smart: a lowercase query ignores case, an uppercase
    /// letter in the query makes that letter case-sensitive;
    /// diacritics in items are normalised for ASCII queries).
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: Mutex::new(EngineMatcher::new(Config::DEFAULT)),
        }
    }
}

impl FuzzyMatcher for NucleoFuzzyMatcher {
    fn search(&self, query: &str, items: &[&str]) -> Vec<FuzzyMatch> {
        if query.trim().is_empty() {
            return unfiltered_matches(items.len());
        }

        // `Pattern::new` (not `parse`): whitespace splits the query
        // into independently matched fuzzy words, but characters such
        // as `^`, `$`, `!` and `'` in the query are literal text, not
        // nucleo-matcher pattern syntax.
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
            // nucleo-matcher reports matched *character* positions; convert
            // them to UTF-8 byte offsets of those characters by
            // walking the item once (no per-item offset table).
            let mut char_positions: Vec<usize> = char_indices.iter().map(|&c| c as usize).collect();
            char_positions.sort_unstable();
            char_positions.dedup();
            let mut matched_indices: Vec<usize> = Vec::with_capacity(char_positions.len());
            let mut wanted = char_positions.iter().peekable();
            for (char_pos, (byte_pos, _)) in item.char_indices().enumerate() {
                if wanted.peek() == Some(&&char_pos) {
                    matched_indices.push(byte_pos);
                    wanted.next();
                    if wanted.peek().is_none() {
                        break;
                    }
                }
            }
            results.push(FuzzyMatch {
                index,
                score,
                matched_indices,
            });
        }

        // nucleo-matcher scores an exact match and a longer prefix match
        // equally (trailing characters are unpenalised), so break
        // ties toward the shorter item: exact beats prefix.
        if results.len() > 1 {
            let lengths: Vec<usize> = items.iter().map(|s| s.chars().count()).collect();
            results.sort_by_key(|m| (Reverse(m.score), lengths[m.index], m.index));
        }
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
    fn search_paths_unicode_byte_offsets_slice_lossy_label() {
        use std::path::PathBuf;
        let matcher = NucleoFuzzyMatcher::new();
        let paths = vec![
            PathBuf::from("café/main.rs"),
            PathBuf::from("plain/other.rs"),
        ];
        let got = matcher.search_paths("cafe/main", &paths);
        assert_eq!(order(&got), vec![0], "{got:?}");
        let label = paths[got[0].index].to_string_lossy().into_owned();
        for &byte in &got[0].matched_indices {
            assert!(label.is_char_boundary(byte), "byte {byte} in {label:?}");
            assert!(label[byte..].chars().next().is_some());
        }
        assert!(!got[0].matched_indices.is_empty());
    }

    #[test]
    fn matcher_is_reusable_across_searches() {
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["alpha", "beta"];
        assert_eq!(order(&matcher.search("alp", &items)), vec![0]);
        assert_eq!(order(&matcher.search("bet", &items)), vec![1]);
        assert_eq!(order(&matcher.search("alp", &items)), vec![0]);
    }

    #[test]
    fn search_paths_indices_map_to_correct_paths_and_filter_non_matches() {
        use std::path::PathBuf;
        let matcher = NucleoFuzzyMatcher::new();
        let paths = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("docs/guide.md"),
            PathBuf::from("src/lib.rs"),
            PathBuf::from("README.md"),
        ];
        // Only one path matches; its index must name that path.
        let got = matcher.search_paths("main", &paths);
        assert_eq!(order(&got), vec![0], "{got:?}");
        assert_eq!(paths[got[0].index], PathBuf::from("src/main.rs"));
        // Matched indices are byte offsets into the lossy path string:
        // every matched byte starts a char of "main" in "src/main.rs".
        let label = paths[got[0].index].to_string_lossy().into_owned();
        let hit: String = got[0]
            .matched_indices
            .iter()
            .map(|&b| label[b..].chars().next().expect("char boundary"))
            .collect();
        assert_eq!(hit, "main", "{got:?}");

        // A query matching two paths returns both indices, no others.
        let got = matcher.search_paths("src", &paths);
        let mut got_indices = order(&got);
        got_indices.sort_unstable();
        assert_eq!(got_indices, vec![0, 2], "{got:?}");
        for m in &got {
            assert!(
                ["src/main.rs", "src/lib.rs"].contains(&paths[m.index].to_string_lossy().as_ref()),
                "{m:?}"
            );
        }

        // No path matches a nonsense query.
        assert!(matcher.search_paths("qqqzzz", &paths).is_empty());
        // An empty path list searches to nothing, even unfiltered.
        let empty: Vec<PathBuf> = Vec::new();
        assert!(matcher.search_paths("", &empty).is_empty());
        assert!(matcher.search_paths("src", &empty).is_empty());
    }

    #[test]
    fn search_owned_with_real_matcher_maps_indices() {
        let matcher = NucleoFuzzyMatcher::new();
        let owned = vec![
            "alpha.txt".to_string(),
            "beta.txt".to_string(),
            "alphabet.md".to_string(),
        ];
        let got = matcher.search_owned("alpha", &owned);
        let mut indices = order(&got);
        indices.sort_unstable();
        assert_eq!(indices, vec![0, 2], "{got:?}");
        // The exact label beats the longer prefix match.
        assert_eq!(got[0].index, 0, "{got:?}");
        assert_eq!(owned[got[0].index], "alpha.txt");
        // Empty owned list and non-matching query.
        assert!(matcher.search_owned("alpha", &[]).is_empty());
        assert!(matcher.search_owned("zzz", &owned).is_empty());
        // Empty query over owned strings is unfiltered, in order.
        let all = matcher.search_owned("", &owned);
        assert_eq!(order(&all), vec![0, 1, 2]);
        assert!(all.iter().all(FuzzyMatch::is_unfiltered));
    }

    #[test]
    fn best_match_tie_breaks_by_shorter_then_earlier_via_real_matcher() {
        let matcher = NucleoFuzzyMatcher::new();
        // nucleo-matcher scores `foo` and `foobar` equally; the shorter item
        // wins, and between the two identical `foo` items the earlier
        // position wins.
        let items = ["foobar", "foo", "foo"];
        let best = matcher.best_match("foo", &items).expect("best");
        assert_eq!(best.index, 1, "{best:?}");

        // Limit helper composes: limited to 2 keeps that winning order.
        let limited = matcher.search_limited("foo", &items, 2);
        assert_eq!(order(&limited), vec![1, 2], "{limited:?}");
        assert_eq!(
            matcher.best_match("foo", &items[..1]).expect("only").index,
            0
        );
        assert!(matcher.best_match("zzz", &items).is_none());
        assert!(matcher.best_match("foo", &[]).is_none());
    }

    #[test]
    fn multi_word_indices_merge_sorted_without_duplicates() {
        // `Pattern::indices` appends per-atom indices in query order
        // (here "beta" before "alpha"); the adapter must present one
        // sorted, deduplicated list of byte offsets into the item.
        let matcher = NucleoFuzzyMatcher::new();
        let items = ["alpha beta"];
        let matches = matcher.search("beta alpha", &items);
        assert_eq!(matches.len(), 1, "{matches:?}");
        assert_eq!(matches[0].index, 0);
        // "alpha" = bytes 0..5, " " = 5, "beta" = 6..10.
        assert_eq!(
            matches[0].matched_indices,
            vec![0, 1, 2, 3, 4, 6, 7, 8, 9],
            "{matches:?}"
        );
        // Every reported offset starts a char of the matched word it
        // belongs to, never the separator or a mid-char position.
        let hit: String = matches[0]
            .matched_indices
            .iter()
            .map(|&b| items[0][b..].chars().next().expect("char boundary"))
            .collect();
        assert_eq!(hit, "alphabeta");
    }
}
