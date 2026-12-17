//! `syntect`-backed implementation of the [`SyntaxHighlighter`]
//! contract.
//!
//! Highlighting uses syntect's *parsing* layer (TextMate grammars via
//! `SyntaxSet`/`ParseState`) rather than its theme layer: the scope
//! stack at each position is mapped to a Tide semantic style name
//! (`"keyword"`, `"string"`, `"comment"`, ...). This matches the
//! enabled workspace features (`parsing`, `regex-fancy`,
//! `default-syntaxes`, `dump-load`) and keeps colours a theme-layer
//! concern. `syntect` types never leave this crate.

#![forbid(unsafe_code)]

mod config;
mod dockerfile;
mod typescript;

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};
use tide_syntax_api::{ByteOffset, HighlightedSpan, SourceRange, SyntaxHighlighter, style};

/// Shared default syntax set, loaded (decompressed) at most once.
/// Parsing against a shared set is read-only; per-highlight state
/// lives in a fresh `ParseState`.
static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// Maximum number of entries in a [`SyntectHighlighter`] cache.
///
/// When an insert arrives while the cache already holds this many
/// entries (and the key is absent), the whole cache is cleared
/// before inserting (clear-then-insert eviction). The cache length
/// therefore never exceeds this bound.
const MAX_CACHE_ENTRIES: usize = 64;

/// Highlight cache key: content hash plus the language hint exactly
/// as passed by the caller (`None` for an absent hint). Different
/// spellings of one language (`"rs"` vs `"Rust"`) are distinct keys;
/// that costs hit rate, never correctness.
type CacheKey = (u64, Option<String>);

type HighlightCache = HashMap<CacheKey, Arc<[HighlightedSpan]>>;

/// Syntax highlighter backed by the `syntect` crate's bundled
/// default syntaxes.
///
/// Results are cached per instance by content hash and language
/// hint (guide §7.4/§10.3), bounded to [`MAX_CACHE_ENTRIES`] entries
/// with clear-then-insert eviction, so repeated layout passes over
/// unchanged code blocks do not re-run syntect. Instances are not
/// `Clone`/`Copy` (each owns its cache); share one behind `Arc`, as
/// bootstrap does, to share the cache across callers/threads.
#[derive(Debug, Default)]
pub struct SyntectHighlighter {
    cache: Mutex<HighlightCache>,
}

impl SyntectHighlighter {
    /// Creates a highlighter with an empty cache. The shared syntax
    /// set is loaded lazily on first use.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_len(&self) -> usize {
        self.lock_cache().len()
    }

    #[cfg(test)]
    pub(crate) fn clear_cache(&self) {
        self.lock_cache().clear();
    }

    /// Locks the cache, recovering from poisoning: a panicked
    /// previous holder (only a clone/insert can panic while held,
    /// and `HashMap` stays structurally valid across such a panic)
    /// must not turn highlighting into a panic, which the trait
    /// contract forbids.
    fn lock_cache(&self) -> MutexGuard<'_, HighlightCache> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Computes spans by running syntect, bypassing the cache.
    fn highlight_uncached(
        &self,
        source: &str,
        language_hint: Option<&str>,
    ) -> Vec<HighlightedSpan> {
        if let Some(spans) = config::highlight_config(source, language_hint) {
            return spans;
        }
        if dockerfile::is_dockerfile_hint(language_hint) {
            return dockerfile::highlight_dockerfile(source);
        }
        let typescript = typescript::is_typescript_hint(language_hint);
        let set = syntax_set();
        // TypeScript reuses the bundled JavaScript grammar plus an overlay.
        let jsx = language_hint.is_some_and(|h| {
            h.trim()
                .trim_start_matches('.')
                .rsplit('.')
                .next()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsx"))
        });
        let hint = if typescript || jsx {
            Some("js")
        } else {
            language_hint
        };
        let Some(syntax) = find_syntax(set, hint) else {
            return self.highlight_plain(source).to_vec();
        };

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();
        let mut spans: Vec<HighlightedSpan> = Vec::new();
        let mut line_start = 0usize;

        for line in source.split_inclusive('\n') {
            match parse_state.parse_line(line, set) {
                Ok(ops) => push_line_spans(&mut spans, &mut scope_stack, line, line_start, &ops),
                Err(_) => push_span(
                    &mut spans,
                    byte_range(line_start, line_start + line.len()),
                    style::PLAIN,
                    line,
                ),
            }
            line_start += line.len();
        }
        if typescript {
            return typescript::overlay(spans, source);
        }
        spans
    }
}

impl SyntaxHighlighter for SyntectHighlighter {
    fn highlight(&self, source: &str, language_hint: Option<&str>) -> Arc<[HighlightedSpan]> {
        // Empty source yields no spans and is not cached.
        if source.is_empty() {
            return Arc::from(Vec::new());
        }
        let key = cache_key(source, language_hint);
        {
            let cache = self.lock_cache();
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
        }
        // Compute without holding the lock (fresh `ParseState` etc.
        // inside), so concurrent misses compute in parallel and a
        // slow parse never blocks cache readers.
        let spans: Arc<[HighlightedSpan]> =
            Arc::from(self.highlight_uncached(source, language_hint));
        let mut cache = self.lock_cache();
        if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(&key) {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&spans));
        spans
    }
}

/// Cache key for `(source, language_hint)`: std `DefaultHasher` over
/// the source bytes plus the byte length (the length keeps short
/// inputs whose bytes could otherwise align in the hasher distinct
/// even before mixing), paired with the hint as passed.
fn cache_key(source: &str, language_hint: Option<&str>) -> CacheKey {
    let mut hasher = DefaultHasher::new();
    hasher.write(source.as_bytes());
    source.len().hash(&mut hasher);
    (hasher.finish(), language_hint.map(str::to_owned))
}

fn find_syntax<'a>(
    set: &'a SyntaxSet,
    language_hint: Option<&str>,
) -> Option<&'a syntect::parsing::SyntaxReference> {
    let hint = language_hint?.trim().trim_start_matches('.');
    if hint.is_empty() {
        return None;
    }
    set.find_syntax_by_token(hint).or_else(|| {
        let ext = hint.rsplit('.').next().unwrap_or(hint);
        // Extension lookup, then a lower-cased retry so hints like
        // "MAIN.RS" still resolve (syntax file extensions are
        // conventionally lowercase in the bundled grammars).
        set.find_syntax_by_extension(ext)
            .or_else(|| set.find_syntax_by_extension(&ext.to_lowercase()))
            .or_else(|| {
                // Language-*name* hints ("RUST", "Python", "C++")
                // that token/extension lookup missed: scan the
                // bundled syntaxes case-insensitively by name and by
                // file extension.
                let base = hint.rsplit(['/', '\\']).next().unwrap_or(hint);
                set.syntaxes().iter().find(|syntax| {
                    syntax.name.eq_ignore_ascii_case(base)
                        || syntax
                            .file_extensions
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(base))
                })
            })
    })
}

/// Wraps raw `usize` byte positions (syntect op positions and
/// `&str` line/segment arithmetic) as a typed [`SourceRange`].
/// Internal arithmetic stays `usize`; wrapping happens only here,
/// at span construction, so `start <= end` holds by construction
/// at every call site (segments are clamped to the line).
fn byte_range(start: usize, end: usize) -> SourceRange {
    SourceRange {
        start: ByteOffset::from(start),
        end: ByteOffset::from(end),
    }
}

/// Appends one merged span, extending the previous span when it is
/// contiguous and shares the style.
fn push_span(spans: &mut Vec<HighlightedSpan>, range: SourceRange, style: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.style == style
        && last.range.end == range.start
    {
        last.range.end = range.end;
        last.text.push_str(text);
        return;
    }
    spans.push(HighlightedSpan::new(range, style, text));
}

/// Turns one line's scope-change ops into spans. `ops` positions are
/// byte offsets within `line` (as produced by syntect's parser).
fn push_line_spans(
    spans: &mut Vec<HighlightedSpan>,
    scope_stack: &mut ScopeStack,
    line: &str,
    line_start: usize,
    ops: &[(usize, syntect::parsing::ScopeStackOp)],
) {
    let mut segment_start = 0usize;
    let mut index = 0usize;
    while index < ops.len() {
        let op_pos = ops[index].0;
        // Clamp to the line and down to a char boundary (syntect
        // positions are boundaries in practice; this is defensive).
        let mut pos = op_pos.min(line.len()).max(segment_start);
        while pos > segment_start && !line.is_char_boundary(pos) {
            pos -= 1;
        }
        if pos > segment_start {
            let style = style_for_stack(scope_stack, &line[segment_start..pos]);
            push_span(
                spans,
                byte_range(line_start + segment_start, line_start + pos),
                style,
                &line[segment_start..pos],
            );
        }
        // Apply every op at this (original) position before the next
        // segment, so progress is guaranteed even if `pos` was
        // clamped. Applying scopes is best-effort: a malformed pop
        // must not panic highlighting; reset the stack instead.
        while index < ops.len() && ops[index].0 == op_pos {
            if scope_stack.apply(&ops[index].1).is_err() {
                *scope_stack = ScopeStack::new();
            }
            index += 1;
        }
        segment_start = pos;
    }
    if segment_start < line.len() {
        let style = style_for_stack(scope_stack, &line[segment_start..]);
        push_span(
            spans,
            byte_range(line_start + segment_start, line_start + line.len()),
            style,
            &line[segment_start..],
        );
    }
}

/// Innermost scope first, with one exception: a `punctuation` style
/// never shadows an outer substantive scope. Grammars wrap comment
/// and string delimiters in `punctuation.definition.comment.*` /
/// `punctuation.definition.string.*` as the innermost scope, and the
/// `//`, `"` delimiters should take the enclosing comment/string
/// style rather than punctuation. Punctuation is used only when no
/// outer scope maps to a substantive style.
/// Primitive type names. The bundled Rust grammar scopes these as
/// `storage.type.rust` — the same scope as `let`/`fn` — so the scope
/// alone cannot tell a type name from a keyword; the token text can.
const PRIMITIVE_TYPE_NAMES: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64",
];

fn style_for_stack(stack: &ScopeStack, text: &str) -> &'static str {
    let mut punctuation_seen = false;
    for scope in stack.as_slice().iter().rev() {
        match semantic_style(&scope.build_string()) {
            Some(s) if s == style::PUNCTUATION => punctuation_seen = true,
            Some(s)
                if s == style::KEYWORD
                    && scope.build_string().starts_with("storage")
                    && PRIMITIVE_TYPE_NAMES.contains(&text) =>
            {
                return style::TYPE;
            }
            Some(s) => return s,
            None => {}
        }
    }
    if punctuation_seen {
        style::PUNCTUATION
    } else {
        style::PLAIN
    }
}

/// Maps a syntect (TextMate) scope string such as
/// `storage.type.function.rust` or `string.quoted.double.rust` to a
/// Tide semantic style name.
fn semantic_style(scope: &str) -> Option<&'static str> {
    if scope.starts_with("invalid") {
        return None;
    }
    if scope.starts_with("comment") {
        return Some(style::COMMENT);
    }
    if scope.starts_with("string") {
        return Some(style::STRING);
    }
    if scope.starts_with("constant.character.escape") {
        // Escape sequences (`\n`, `\t`, ...) are scoped
        // `constant.character.escape.*` but are string content.
        return Some(style::STRING);
    }
    if scope.starts_with("constant.numeric")
        || scope.contains(".numeric")
        || scope.ends_with(".numeric")
    {
        return Some(style::NUMBER);
    }
    if scope.starts_with("constant") || scope.starts_with("support.constant") {
        return Some(style::CONSTANT);
    }
    if scope.starts_with("punctuation") {
        return Some(style::PUNCTUATION);
    }
    if scope.contains("operator") {
        return Some(style::OPERATOR);
    }
    if scope.contains(".primitive") || scope.contains("primitive.") {
        // `storage.type.primitive.rust` (`u32`, `bool`, ...) is a type
        // name, not the `struct`/`fn` keywords the `storage` rule below
        // covers.
        return Some(style::TYPE);
    }
    if scope.starts_with("keyword") || scope.starts_with("storage") {
        // `storage.type`/`storage.modifier` cover Rust's `let`, `fn`,
        // `pub`, `struct`, ... in the bundled grammars.
        return Some(style::KEYWORD);
    }
    let entity_or_support = scope.starts_with("entity")
        || scope.starts_with("support")
        || scope.starts_with("variable");
    if entity_or_support && (scope.contains("function") || scope.contains("macro")) {
        return Some(style::FUNCTION);
    }
    if (scope.starts_with("entity")
        || scope.starts_with("support.class")
        || scope.starts_with("support.type"))
        && (scope.contains("type")
            || scope.contains("class")
            || scope.contains("struct")
            || scope.contains("enum")
            || scope.contains("trait")
            || scope.contains("interface")
            || scope.contains("namespace")
            || scope.contains(".tag"))
    {
        return Some(style::TYPE);
    }
    if scope.starts_with("variable") || scope.starts_with("support.variable") {
        return Some(style::VARIABLE);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of<'a>(source: &'a str, span: &HighlightedSpan) -> &'a str {
        &source[span.range.to_std_range()]
    }

    fn assert_partitions(source: &str, spans: &[HighlightedSpan]) {
        let mut offset = ByteOffset::ZERO;
        let mut joined = String::new();
        for span in spans {
            assert_eq!(span.range.start, offset, "gap/overlap before {span:?}");
            assert!(!span.text.is_empty());
            assert_eq!(text_of(source, span), span.text);
            joined.push_str(&span.text);
            offset = span.range.end;
        }
        assert_eq!(offset, ByteOffset::from(source.len()));
        assert_eq!(joined, source);
    }

    fn find_style<'a>(spans: &'a [HighlightedSpan], text: &str) -> Option<&'a HighlightedSpan> {
        spans.iter().find(|s| s.text == text)
    }

    #[test]
    fn common_languages_resolve_to_non_plain_highlighting() {
        let highlighter = SyntectHighlighter::new();
        for (hint, source) in [
            ("rs", "pub fn f() {}\n"),
            ("js", "const a = 1;\n"),
            ("jsx", "const a = 1;\n"),
            ("ts", "const a: number = 1;\n"),
            ("tsx", "const a: number = 1;\n"),
            ("mts", "export const a = 1;\n"),
            ("json", "{\"a\": 1}\n"),
            ("yaml", "a: 1\n"),
            ("yml", "a: 1\n"),
            ("toml", "a = 1\n"),
            ("sh", "echo hi # c\n"),
            ("py", "def f():\n    pass\n"),
            ("go", "func main() {}\n"),
            ("Dockerfile", "FROM node\n"),
            ("Dockerfile.dev", "FROM node\n"),
            ("Makefile", "all:\n\techo hi\n"),
            (".env", "A=1\n"),
            ("css", "a { color: red; }\n"),
            ("html", "<a href=\"x\">y</a>\n"),
            ("sql", "SELECT 1;\n"),
        ] {
            let spans = highlighter.highlight(source, Some(hint));
            assert_partitions(source, &spans);
            assert!(
                spans.iter().any(|span| span.style != style::PLAIN),
                "{hint} produced only plain spans"
            );
        }
    }

    #[test]
    fn typescript_keywords_and_types_are_styled_over_the_js_grammar() {
        let highlighter = SyntectHighlighter::new();
        let source = "interface A { readonly id: number; }\nconst x = y as string; // c\nconst o = { type: 1 };\n";
        let spans = highlighter.highlight(source, Some("ts"));
        assert_partitions(source, &spans);
        for (text, token) in [
            ("interface", style::KEYWORD),
            ("readonly", style::KEYWORD),
            ("number", style::TYPE),
            ("as", style::KEYWORD),
            ("string", style::TYPE),
            ("// c", style::COMMENT),
        ] {
            assert!(
                spans
                    .iter()
                    .any(|span| span.text.trim() == text && span.style == token),
                "{text}: {spans:?}"
            );
        }
        // An object key named like a keyword stays plain.
        assert!(
            !spans
                .iter()
                .any(|span| span.text == "type" && span.style == style::KEYWORD)
        );
    }

    #[test]
    fn semantic_style_covers_every_token_kind() {
        let cases: &[(&str, Option<&str>)] = &[
            ("comment.line.double-slash.rust", Some("comment")),
            ("string.quoted.double.rust", Some("string")),
            ("constant.numeric.integer.decimal.rust", Some("number")),
            ("constant.language.rust", Some("constant")),
            ("constant.character.escape.rust", Some("string")),
            ("support.constant.rust", Some("constant")),
            (
                "punctuation.definition.string.begin.rust",
                Some("punctuation"),
            ),
            ("keyword.operator.comparison.rust", Some("operator")),
            ("keyword.control.rust", Some("keyword")),
            ("storage.type.function.rust", Some("keyword")),
            ("storage.type.primitive.rust", Some("type")),
            ("entity.name.function.rust", Some("function")),
            ("support.function.builtin.rust", Some("function")),
            ("entity.name.struct.rust", Some("type")),
            ("support.type.primitive.rust", Some("type")),
            ("entity.name.tag.html", Some("type")),
            ("variable.other.rust", Some("variable")),
            ("variable.language.self.rust", Some("variable")),
            ("support.variable.rust", Some("variable")),
            ("source.rust", None),
            ("invalid.illegal.rust", None),
            ("meta.function-call.rust", None),
        ];
        for (scope, want) in cases {
            assert_eq!(semantic_style(scope), *want, "scope {scope}");
        }
        // Every documented style is reachable from `ALL`.
        for name in style::ALL {
            assert!(
                name == "plain" || cases.iter().any(|(_, got)| *got == Some(name)),
                "no scope case covers style {name}"
            );
        }
    }

    #[test]
    fn rust_keywords_and_comment_have_correct_ranges() {
        let highlighter = SyntectHighlighter::new();
        let source = "// hello\npub fn main() {}\n";
        let spans = highlighter.highlight(source, Some("rs"));
        assert_partitions(source, &spans);

        // The comment span starts at 0 and its text is the matching
        // source slice; it may also absorb the trailing newline,
        // depending on the grammar's comment scope.
        let comment = spans
            .iter()
            .find(|s| s.style == "comment" && s.text.starts_with("// hello"))
            .unwrap_or_else(|| panic!("comment span in {spans:?}"));
        assert_eq!(comment.range.start, ByteOffset::ZERO);
        assert!(comment.range.end.get() >= "// hello".len());
        assert_eq!(text_of(source, comment), comment.text);

        for keyword in ["pub", "fn"] {
            let span = find_style(&spans, keyword)
                .unwrap_or_else(|| panic!("{keyword} span in {spans:?}"));
            assert_eq!(span.style, "keyword", "{keyword}: {spans:?}");
            assert_eq!(text_of(source, span), keyword);
        }
    }

    #[test]
    fn rust_string_and_number_spans() {
        let highlighter = SyntectHighlighter::new();
        let source = "let s = \"hi\";\nlet n = 42;\n";
        let spans = highlighter.highlight(source, Some("Rust"));
        assert_partitions(source, &spans);

        let string =
            find_style(&spans, "\"hi\"").unwrap_or_else(|| panic!("string span in {spans:?}"));
        assert_eq!(string.style, "string", "{spans:?}");

        let number = find_style(&spans, "42").unwrap_or_else(|| panic!("number span in {spans:?}"));
        assert_eq!(number.style, "number", "{spans:?}");

        let let_span = find_style(&spans, "let").unwrap_or_else(|| panic!("let span in {spans:?}"));
        assert_eq!(let_span.style, "keyword");
    }

    #[test]
    fn hint_forms_all_resolve_to_rust() {
        let highlighter = SyntectHighlighter::new();
        let source = "pub fn f() {}\n";
        for hint in [
            "rs",
            ".rs",
            "Rust",
            "rust",
            "main.rs",
            "src/main.rs",
            "MAIN.RS",
        ] {
            let spans = highlighter.highlight(source, Some(hint));
            let pub_span =
                find_style(&spans, "pub").unwrap_or_else(|| panic!("hint {hint:?}: {spans:?}"));
            assert_eq!(pub_span.style, "keyword", "hint {hint:?}");
        }
    }

    #[test]
    fn rust_primitive_type_is_type_not_keyword() {
        let highlighter = SyntectHighlighter::new();
        let source = "let n: u32 = 1;\n";
        let spans = highlighter.highlight(source, Some("rs"));
        assert_partitions(source, &spans);
        let prim = find_style(&spans, "u32").unwrap_or_else(|| panic!("u32 span in {spans:?}"));
        assert_eq!(prim.style, "type", "{spans:?}");
    }

    #[test]
    fn unknown_or_missing_language_falls_back_to_plain() {
        let highlighter = SyntectHighlighter::new();
        let source = "pub fn main() {}\n";
        for hint in [Some("no-such-language-xyz"), Some(""), None] {
            let spans = highlighter.highlight(source, hint);
            assert_partitions(source, &spans);
            assert!(
                spans.iter().all(|s| s.style == "plain"),
                "hint {hint:?}: {spans:?}"
            );
            assert_eq!(spans.len(), 1);
        }
    }

    #[test]
    fn empty_source_yields_no_spans() {
        let highlighter = SyntectHighlighter::new();
        assert!(highlighter.highlight("", Some("rs")).is_empty());
        assert!(highlighter.highlight("", None).is_empty());
    }

    #[test]
    fn unicode_source_ranges_are_byte_offsets() {
        let highlighter = SyntectHighlighter::new();
        let source = "// café\nlet π = 3.5;\n";
        let spans = highlighter.highlight(source, Some("rs"));
        assert_partitions(source, &spans);
        let comment = spans
            .iter()
            .find(|s| s.style == "comment" && s.text.contains("café"))
            .unwrap_or_else(|| panic!("comment span in {spans:?}"));
        assert_eq!(comment.range.start, ByteOffset::ZERO);
        // Byte length, not char count: "é" in "// café" is 2 bytes,
        // so the comment text covers at least 8 bytes.
        assert!(comment.range.end.get() >= 8, "{comment:?}");
        assert!(comment.text.starts_with("// café"), "{comment:?}");
    }

    #[test]
    fn adjacent_same_style_spans_are_merged() {
        let highlighter = SyntectHighlighter::new();
        let source = "plain text only\n";
        let spans = highlighter.highlight(source, Some("klingon"));
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, source);
    }

    #[test]
    fn padded_and_uppercase_path_hints_resolve_to_rust() {
        let highlighter = SyntectHighlighter::new();
        let source = "// c\npub fn f() {}\n";
        // Hints beyond the plain forms covered above: surrounding
        // whitespace, a single dot, an uppercase bare extension, and
        // an uppercase extension on a full path.
        for hint in [
            "  .rs  ",
            " .rs",
            "RS",
            "src/MAIN.RS",
            "src\\MAIN.RS",
            ".RS",
        ] {
            let spans = highlighter.highlight(source, Some(hint));
            assert_partitions(source, &spans);
            let pub_span =
                find_style(&spans, "pub").unwrap_or_else(|| panic!("hint {hint:?}: {spans:?}"));
            assert_eq!(pub_span.style, "keyword", "hint {hint:?}");
            assert!(
                spans.iter().any(|s| s.style == "comment"),
                "hint {hint:?} should highlight the comment too: {spans:?}"
            );
        }
    }

    #[test]
    fn uppercase_language_name_hints_resolve() {
        let highlighter = SyntectHighlighter::new();
        // Bare language names (no extension) in any case.
        let source = "pub fn f() {}\n";
        for hint in ["RUST", "Rust", "rust"] {
            let spans = highlighter.highlight(source, Some(hint));
            let pub_span =
                find_style(&spans, "pub").unwrap_or_else(|| panic!("hint {hint:?}: {spans:?}"));
            assert_eq!(pub_span.style, "keyword", "hint {hint:?}");
        }
        let py = highlighter.highlight("# note\nx = 1\n", Some("PYTHON"));
        assert!(
            py.iter().any(|s| s.style == "comment"),
            "PYTHON hint should highlight comments: {py:?}"
        );
    }

    #[test]
    fn escape_sequences_stay_string_style() {
        let highlighter = SyntectHighlighter::new();
        let source = "let s = \"a\\nb\\t\";\n";
        let spans = highlighter.highlight(source, Some("rs"));
        assert_partitions(source, &spans);
        let string = spans
            .iter()
            .find(|s| s.text.contains("\\n"))
            .unwrap_or_else(|| panic!("escape span in {spans:?}"));
        assert_eq!(string.style, "string", "{spans:?}");
        // Every emitted style name is a documented contract name.
        assert!(spans.iter().all(|s| style::is_known(&s.style)), "{spans:?}");
    }

    #[test]
    fn dot_only_and_whitespace_hints_fall_back_to_plain() {
        let highlighter = SyntectHighlighter::new();
        let source = "pub fn main() {}\n";
        for hint in [".", "..", "  ", " . ", ".no-such-ext-xyz"] {
            let spans = highlighter.highlight(source, Some(hint));
            assert_partitions(source, &spans);
            assert!(
                spans.iter().all(|s| s.style == "plain"),
                "hint {hint:?}: {spans:?}"
            );
            assert_eq!(spans.len(), 1, "hint {hint:?}");
        }
    }

    #[test]
    fn string_and_comment_delimiters_do_not_cross_classify() {
        let highlighter = SyntectHighlighter::new();
        // The `//` inside the string is string content, and the quotes
        // inside the trailing comment are comment content.
        let source = "let a = \"// not a comment\"; // \"not a string\"\n";
        let spans = highlighter.highlight(source, Some("rs"));
        assert_partitions(source, &spans);

        let string_span = spans
            .iter()
            .find(|s| s.text.contains("// not a comment"))
            .unwrap_or_else(|| panic!("string span in {spans:?}"));
        assert_eq!(string_span.style, "string", "{spans:?}");
        assert_eq!(text_of(source, string_span), string_span.text);

        let comment_span = spans
            .iter()
            .find(|s| s.text.contains("\"not a string\""))
            .unwrap_or_else(|| panic!("comment span in {spans:?}"));
        assert_eq!(comment_span.style, "comment", "{spans:?}");
        assert!(comment_span.text.starts_with("//"), "{comment_span:?}");
    }

    #[test]
    fn identical_content_and_hint_is_a_cache_hit() {
        let highlighter = SyntectHighlighter::new();
        let source = "pub fn main() {}\n";
        let first = highlighter.highlight(source, Some("rs"));
        assert_eq!(highlighter.cache_len(), 1);
        let second = highlighter.highlight(source, Some("rs"));
        assert_eq!(
            highlighter.cache_len(),
            1,
            "second identical call must be a cache hit"
        );
        assert_eq!(first, second);
        assert_partitions(source, &second);
    }

    #[test]
    fn different_content_or_hint_misses() {
        let highlighter = SyntectHighlighter::new();
        let source_a = "pub fn a() {}\n";
        let first_a = highlighter.highlight(source_a, Some("rs"));
        assert_eq!(highlighter.cache_len(), 1);

        let _other_content = highlighter.highlight("pub fn b() {}\n", Some("rs"));
        assert_eq!(highlighter.cache_len(), 2, "different content must miss");

        let _other_hint = highlighter.highlight(source_a, Some("py"));
        assert_eq!(
            highlighter.cache_len(),
            3,
            "different language hint must miss"
        );

        let _no_hint = highlighter.highlight(source_a, None);
        assert_eq!(highlighter.cache_len(), 4, "absent hint must miss");

        // The original entry survives and still hits identically.
        let repeat_a = highlighter.highlight(source_a, Some("rs"));
        assert_eq!(highlighter.cache_len(), 4);
        assert_eq!(first_a, repeat_a);
    }

    #[test]
    fn cache_is_bounded_with_clear_then_insert_eviction() {
        let highlighter = SyntectHighlighter::new();
        // One distinct content past the bound, plus a few more.
        let inserted = MAX_CACHE_ENTRIES + 10;
        for i in 0..inserted {
            let source = format!("let value_{i} = {i};\n");
            let spans = highlighter.highlight(&source, Some("rs"));
            assert_partitions(&source, &spans);
            let len = highlighter.cache_len();
            assert!(
                len <= MAX_CACHE_ENTRIES,
                "cache_len {len} must never exceed the bound {}",
                MAX_CACHE_ENTRIES
            );
        }
        // Entries 1..=64 fill the cache; entry 65 clears it and
        // inserts (len 1); the remaining 9 inserts grow it to 10.
        assert_eq!(highlighter.cache_len(), 10);
    }

    #[test]
    fn cached_output_matches_fresh_highlighter() {
        let source = "// café\npub fn main() { let s = \"hi\"; }\n";
        let cached = SyntectHighlighter::new();
        let first = cached.highlight(source, Some("rs"));
        let hit = cached.highlight(source, Some("rs"));
        assert_eq!(cached.cache_len(), 1);

        let fresh = SyntectHighlighter::new();
        let fresh_spans = fresh.highlight(source, Some("rs"));

        assert_eq!(first, hit, "cache hit must equal the computing call");
        assert_eq!(hit, fresh_spans, "cache hit must equal a fresh compute");
        assert_partitions(source, &hit);
    }

    #[test]
    fn empty_source_is_not_cached() {
        let highlighter = SyntectHighlighter::new();
        assert!(highlighter.highlight("", Some("rs")).is_empty());
        assert!(highlighter.highlight("", None).is_empty());
        assert_eq!(highlighter.cache_len(), 0);
    }

    #[test]
    fn clearing_cache_forces_recomputation_with_same_output() {
        let highlighter = SyntectHighlighter::new();
        let source = "let n = 42;\n";
        let first = highlighter.highlight(source, Some("rs"));
        highlighter.clear_cache();
        assert_eq!(highlighter.cache_len(), 0);
        let second = highlighter.highlight(source, Some("rs"));
        assert_eq!(highlighter.cache_len(), 1);
        assert_eq!(first, second);
    }
}
