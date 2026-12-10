//! Canonical semantic style names (theme keys).
//!
//! These strings are the contract between span producers (Markdown
//! layout, `tide-syntax-api` highlighters, overlay builders) and
//! [`crate::Theme`] resolution. Values are unchanged from the
//! long-standing literals; wave-2 rewires producers to these
//! constants, at which point a rename here is a one-place change.
//!
//! Syntax-token names (`KEYWORD` .. `PLAIN`) must stay value-identical
//! to `tide_syntax_api::style::*`; a dev-dependency parity test in
//! `theme.rs` enforces that.

/// Body text.
pub const TEXT: &str = "text";
/// Heading level 1.
pub const HEADING1: &str = "heading1";
/// Heading level 2.
pub const HEADING2: &str = "heading2";
/// Heading level 3.
pub const HEADING3: &str = "heading3";
/// Heading level 4.
pub const HEADING4: &str = "heading4";
/// Heading level 5.
pub const HEADING5: &str = "heading5";
/// Heading level 6.
pub const HEADING6: &str = "heading6";
/// Inline/block code without syntax highlighting.
pub const CODE: &str = "code";
/// Revealed source lines (fences, raw HTML).
pub const SOURCE: &str = "source";
/// Blockquote body.
pub const BLOCKQUOTE: &str = "blockquote";
/// List markers.
pub const LIST_MARKER: &str = "list_marker";
/// Table cell body.
pub const TABLE: &str = "table";
/// Table header cells.
pub const TABLE_HEADER: &str = "table_header";
/// Hyperlink destinations/text.
pub const LINK: &str = "link";
/// Footnote references.
pub const FOOTNOTE: &str = "footnote";
/// Checked task-list marker.
pub const TASK_CHECKED: &str = "task_checked";
/// Unchecked task-list marker.
pub const TASK_UNCHECKED: &str = "task_unchecked";
/// Thematic-break rule.
pub const RULE: &str = "rule";
/// Status line.
pub const STATUS_BAR: &str = "statusbar";
/// Selected text / selected overlay row (explicit background, not
/// reversed video — terminals vary in how they render that).
pub const SELECTION: &str = "selection";

/// Syntax token: keywords. (`tide_syntax_api::style::KEYWORD`.)
pub const KEYWORD: &str = "keyword";
/// Syntax token: string literals.
pub const STRING: &str = "string";
/// Syntax token: comments.
pub const COMMENT: &str = "comment";
/// Syntax token: numeric literals.
pub const NUMBER: &str = "number";
/// Syntax token: function/method/macro names.
pub const FUNCTION: &str = "function";
/// Syntax token: type names.
pub const TYPE: &str = "type";
/// Syntax token: variables.
pub const VARIABLE: &str = "variable";
/// Syntax token: operators.
pub const OPERATOR: &str = "operator";
/// Syntax token: punctuation.
pub const PUNCTUATION: &str = "punctuation";
/// Syntax token: constants/language literals.
pub const CONSTANT: &str = "constant";
/// Syntax token: unrecognised text.
pub const PLAIN: &str = "plain";

/// Every heading name, in level order.
pub const HEADINGS: [&str; 6] = [HEADING1, HEADING2, HEADING3, HEADING4, HEADING5, HEADING6];

/// Every syntax-token name, in `tide_syntax_api::style::ALL` order.
pub const SYNTAX: [&str; 11] = [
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

/// Heading name for `level`, clamped to 1–6. Replaces the former
/// `Theme::heading_style` (which allocated a `String` per call).
#[must_use]
pub const fn heading(level: u8) -> &'static str {
    match level {
        0 | 1 => HEADING1,
        2 => HEADING2,
        3 => HEADING3,
        4 => HEADING4,
        5 => HEADING5,
        _ => HEADING6,
    }
}
