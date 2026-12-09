//! Provider-independent syntax-highlighting contract.
//!
//! Implementations turn source text into Tide-owned spans whose style
//! is a semantic name (`"keyword"`, `"string"`, `"comment"`, ...).
//! Provider types (for example `syntect`) never appear in this API;
//! provider selection belongs in `tide-bootstrap`.

#![forbid(unsafe_code)]

pub use tide_types::SourceRange;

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
    /// colours. Adjacent spans never share a style: equal-style runs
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
    fn highlight(&self, source: &str, language_hint: Option<&str>) -> Vec<HighlightedSpan>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_new_keeps_fields() {
        let span = HighlightedSpan::new(
            SourceRange::try_new(2, 5).expect("valid range"),
            "keyword",
            "let",
        );
        assert_eq!(span.range.start, 2);
        assert_eq!(span.range.end, 5);
        assert_eq!(span.style, "keyword");
        assert_eq!(span.text, "let");
    }
}
