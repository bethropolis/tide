//! Provider-independent syntax-highlighting contract.
//!
//! Implementations turn source text into Tide-owned spans whose style
//! is a semantic name (`"keyword"`, `"string"`, `"comment"`, ...).
//! Provider types (for example `syntect`) never appear in this API;
//! provider selection belongs in `tide-bootstrap`.

#![forbid(unsafe_code)]

use std::sync::Arc;
pub use tide_types::{ByteOffset, SourceRange};

/// Stable semantic style names emitted in [`HighlightedSpan::style`].
///
/// The theme layer maps these names to colours; implementations should
/// use these constants instead of string literals.
pub mod style {
    /// Keywords (`fn`, `let`, `pub`, ...).
    pub const KEYWORD: &str = "keyword";
    /// String literals, including their delimiters.
    pub const STRING: &str = "string";
    /// Comments, including their delimiters.
    pub const COMMENT: &str = "comment";
    /// Numeric literals.
    pub const NUMBER: &str = "number";
    /// Function/method/macro names.
    pub const FUNCTION: &str = "function";
    /// Type/class/struct/trait names and primitive types.
    pub const TYPE: &str = "type";
    /// Variable names and parameters.
    pub const VARIABLE: &str = "variable";
    /// Operators (`+`, `==`, `->`, ...).
    pub const OPERATOR: &str = "operator";
    /// Punctuation (`()`, `{}`, `;`, ...).
    pub const PUNCTUATION: &str = "punctuation";
    /// Constants and language literals (`true`, `None`, ...).
    pub const CONSTANT: &str = "constant";
    /// Text with no recognised syntax (including unknown languages).
    pub const PLAIN: &str = "plain";

    /// Whether `name` is one of the stable style names in [`ALL`].
    ///
    /// This is the single source of truth implementations and theme
    /// layers check against: a span whose style fails this test does
    /// not conform to the contract (themes fall back to their default
    /// style for such names, silently losing the intended colour).
    #[must_use]
    pub fn is_known(name: &str) -> bool {
        ALL.contains(&name)
    }

    /// Every stable style name, in declaration order.
    pub const ALL: [&str; 11] = [
        KEYWORD,
        STRING,
        COMMENT,
        NUMBER,
        FUNCTION,
        TYPE,
        VARIABLE,
        OPERATOR,
        PUNCTUATION,
        CONSTANT,
        PLAIN,
    ];
}

/// One run of source text sharing a semantic style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedSpan {
    /// Byte range of this span within the highlighted source:
    /// `[start, end)` UTF-8 byte offsets (see [`SourceRange`]).
    pub range: SourceRange,
    /// Semantic style name, such as `"keyword"`, `"string"`,
    /// `"comment"`, `"number"`, `"function"`, `"type"`, `"variable"`,
    /// `"operator"`, `"punctuation"`, `"constant"`, or `"plain"` for
    /// text with no recognised syntax (including unknown languages).
    ///
    /// Names are lowercase and stable; the theme layer maps them to
    /// colours. Implementations must only emit names for which
    /// [`style::is_known`] holds (see the [`style`] module constants).
    /// Adjacent spans never share a style: equal-style runs
    /// are merged by implementations.
    pub style: String,
    /// The source text of this span. For well-formed output this is
    /// exactly the source slice covered by [`Self::range`]; it is
    /// duplicated here so spans can be owned and sent around without
    /// borrowing the source.
    pub text: String,
}

impl HighlightedSpan {
    /// Creates a span covering `range` in the source. `text` should be
    /// the source slice for `range`; implementations guarantee this,
    /// and this constructor does not verify it.
    #[must_use]
    pub fn new(range: SourceRange, style: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            range,
            style: style.into(),
            text: text.into(),
        }
    }

    /// Creates a [`style::PLAIN`] span covering `text` at `range`.
    #[must_use]
    pub fn plain(range: SourceRange, text: impl Into<String>) -> Self {
        Self::new(range, style::PLAIN, text)
    }

    /// Whether this span uses `style`.
    #[must_use]
    pub fn is_style(&self, style: &str) -> bool {
        self.style == style
    }
}

/// Highlights source text into semantic spans.
///
/// Implementations must be usable shared across threads
/// (`Send + Sync`) and must not panic on any input: an unknown or
/// absent language hint falls back to plain (unhighlighted) spans
/// covering the whole source.
pub trait SyntaxHighlighter: Send + Sync {
    /// Highlights `source`, optionally guided by `language_hint`.
    ///
    /// `language_hint` may be a language name (`"Rust"`), a file
    /// extension (`"rs"` or `".rs"`), or `None`. Unknown hints are
    /// ignored (plain fallback), never an error.
    ///
    /// The returned spans partition `source`: concatenating their
    /// `text` fields (equivalently, slicing `source` by each `range`)
    /// reproduces `source` exactly, ranges are in ascending order,
    /// and no span is empty. Empty source yields no spans.
    ///
    /// Returned shared (`Arc<[_]>`): a cache hit is a reference-count
    /// bump instead of a deep copy of tens of thousands of spans.
    fn highlight(&self, source: &str, language_hint: Option<&str>) -> Arc<[HighlightedSpan]>;

    /// Highlights `source` as a single plain span (no spans for empty
    /// source). Utility for [`highlight`](Self::highlight)
    /// implementations' unknown-language fallback.
    fn highlight_plain(&self, source: &str) -> Arc<[HighlightedSpan]> {
        if source.is_empty() {
            Arc::from(Vec::new())
        } else {
            Arc::from(vec![HighlightedSpan::plain(
                SourceRange {
                    start: ByteOffset::ZERO,
                    end: ByteOffset::from(source.len()),
                },
                source.to_string(),
            )])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_constants_are_the_documented_stable_names() {
        assert_eq!(
            style::ALL,
            [
                "keyword",
                "string",
                "comment",
                "number",
                "function",
                "type",
                "variable",
                "operator",
                "punctuation",
                "constant",
                "plain",
            ]
        );
        let mut sorted = style::ALL.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            style::ALL.len(),
            "style names must be distinct"
        );
    }

    #[test]
    fn is_known_matches_all_membership() {
        for name in style::ALL {
            assert!(style::is_known(name), "{name}");
        }
        for name in ["", "Keyword", "keywords", "heading1", "code", "selection"] {
            assert!(!style::is_known(name), "{name:?}");
        }
    }

    #[test]
    fn plain_helper_and_is_style() {
        let span = HighlightedSpan::plain(
            SourceRange::try_new(ByteOffset(0), ByteOffset(2)).expect("valid range"),
            "hi",
        );
        assert!(span.is_style(style::PLAIN));
        assert!(!span.is_style(style::KEYWORD));
    }

    struct PlainOnly;

    impl SyntaxHighlighter for PlainOnly {
        fn highlight(&self, source: &str, _language_hint: Option<&str>) -> Arc<[HighlightedSpan]> {
            self.highlight_plain(source)
        }
    }

    #[test]
    fn default_highlight_plain_partitions_source() {
        let h = PlainOnly;
        assert!(h.highlight("", Some("rs")).is_empty());
        let spans = h.highlight("héllo", None);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "héllo");
        // Byte range, not char count ("é" is two bytes).
        assert_eq!(spans[0].range.end, ByteOffset::from("héllo".len()));
        assert!(spans[0].is_style("plain"));
    }

    #[test]
    fn span_new_keeps_fields() {
        let span = HighlightedSpan::new(
            SourceRange::try_new(ByteOffset(2), ByteOffset(5)).expect("valid range"),
            "keyword",
            "let",
        );
        assert_eq!(span.range.start, ByteOffset(2));
        assert_eq!(span.range.end, ByteOffset(5));
        assert_eq!(span.style, "keyword");
        assert_eq!(span.text, "let");
    }
}
