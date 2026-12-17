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
/// Depth-1 unordered list marker.
pub const LIST_MARKER_1: &str = "list_marker_1";
/// Depth-2 unordered list marker.
pub const LIST_MARKER_2: &str = "list_marker_2";
/// Depth-3+ unordered list marker (depth clamped at 3).
pub const LIST_MARKER_3: &str = "list_marker_3";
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

/// Emphasised inline text (italic).
pub const EMPHASIS: &str = "emphasis";
/// Strong inline text (bold).
pub const STRONG: &str = "strong";
/// Struck-through inline text.
pub const STRIKETHROUGH: &str = "strikethrough";
/// Inline code span (distinct foreground on a subtle background).
pub const INLINE_CODE: &str = "inline_code";
/// Image placeholder / alt text.
pub const IMAGE: &str = "image";
/// Backdrop approximated from the terminal background, used only to
/// composite partially-transparent image pixels (anti-aliased edges)
/// in the image-slot renderer; fully transparent pixels instead let
/// the terminal's real background show through (cell reset), and
/// opaque pixels are drawn unblended. The token's colour is carried
/// in both foreground and background (renderers should prefer the
/// background, falling back to the foreground).
pub const IMAGE_BACKDROP: &str = "image_backdrop";
/// Blockquote accent bar.
pub const QUOTE_BAR: &str = "quote_bar";
/// GitHub-style alert: note.
pub const ALERT_NOTE: &str = "alert_note";
/// GitHub-style alert: tip.
pub const ALERT_TIP: &str = "alert_tip";
/// GitHub-style alert: important.
pub const ALERT_IMPORTANT: &str = "alert_important";
/// GitHub-style alert: warning.
pub const ALERT_WARNING: &str = "alert_warning";
/// GitHub-style alert: caution.
pub const ALERT_CAUTION: &str = "alert_caution";
/// Code-block border / fence lines.
pub const CODE_BORDER: &str = "code_border";
/// Code-block background.
pub const CODE_BG: &str = "code_bg";
/// Code-block language label.
pub const CODE_LANG: &str = "code_lang";
/// Table borders.
pub const TABLE_BORDER: &str = "table_border";
/// Collapsible `<details>` summary line.
pub const DETAILS_SUMMARY: &str = "details_summary";
/// Collapsible `<details>` border.
pub const DETAILS_BORDER: &str = "details_border";
/// Keyboard-key hint (`<kbd>`).
pub const KBD: &str = "kbd";
/// Underlined inline text (`<u>`).
pub const UNDERLINE: &str = "underline";
/// Inactive pane border.
pub const PANE_BORDER: &str = "pane_border";
/// Active pane border.
pub const PANE_BORDER_ACTIVE: &str = "pane_border_active";
/// Editor-mode indicator: Normal mode.
pub const MODE_NORMAL: &str = "mode_normal";
/// Editor-mode indicator: Insert mode.
pub const MODE_INSERT: &str = "mode_insert";
/// Search hit (non-current match).
pub const SEARCH_MATCH: &str = "search_match";
/// Search hit (current match).
pub const SEARCH_CURRENT: &str = "search_current";
/// Explorer header label.
pub const EXPLORER_HEADER: &str = "explorer_header";
/// Explorer directory row.
pub const EXPLORER_DIR: &str = "explorer_dir";
/// Explorer row for the file open in the editor.
pub const EXPLORER_ACTIVE_FILE: &str = "explorer_active_file";
/// Explorer modified/unsaved indicator.
pub const EXPLORER_MODIFIED: &str = "explorer_modified";
/// Explorer tree guide lines.
pub const EXPLORER_GUIDE: &str = "explorer_guide";
/// Explorer row under the pointer (hover).
pub const EXPLORER_HOVER: &str = "explorer_hover";
/// Explorer divider column (pane not focused).
pub const EXPLORER_DIVIDER: &str = "explorer_divider";
/// Explorer divider column while the explorer pane is focused.
pub const EXPLORER_DIVIDER_FOCUSED: &str = "explorer_divider_focused";
/// Plain-text (code file) line-number gutter.
pub const LINE_NUMBER: &str = "line_number";
/// Explorer icon: Rust files.
pub const ICON_RUST: &str = "icon_rust";
/// Explorer icon: Markdown files.
pub const ICON_MARKDOWN: &str = "icon_markdown";
/// Explorer icon: other code files.
pub const ICON_CODE: &str = "icon_code";
/// Explorer icon: config files.
pub const ICON_CONFIG: &str = "icon_config";
/// Explorer icon: git-related files.
pub const ICON_GIT: &str = "icon_git";
/// Explorer icon: image files.
pub const ICON_IMAGE: &str = "icon_image";
/// Explorer icon: document files.
pub const ICON_DOC: &str = "icon_doc";
/// Explorer icon: anything else.
pub const ICON_DEFAULT: &str = "icon_default";
/// Empty-state ("Tide" landing block) title.
pub const EMPTY_TITLE: &str = "empty_title";
/// Empty-state tagline under the title.
pub const EMPTY_TAGLINE: &str = "empty_tagline";
/// Empty-state / help-overlay key column.
pub const EMPTY_KEY: &str = "empty_key";
/// Empty-state hint descriptions and dim footer.
pub const EMPTY_HINT: &str = "empty_hint";
/// Overlay surface fill.
pub const SURFACE: &str = "surface";
/// Explorer sidebar background fill.
pub const SIDEBAR_BG: &str = "sidebar_bg";
/// Palette/outline/help/find/newfile overlay box borders.
pub const OVERLAY_BORDER: &str = "overlay_border";
/// Status-line filename segment.
pub const STATUS_FILE: &str = "status_file";
/// Status-line `[+]` modified marker.
pub const STATUS_MODIFIED: &str = "status_modified";
/// Status-line Ln/Col position segment (muted).
pub const STATUS_POSITION: &str = "status_position";
/// Transient status message: ok severity.
pub const STATUS_MSG_OK: &str = "status_msg_ok";
/// Transient status message: warning severity.
pub const STATUS_MSG_WARN: &str = "status_msg_warn";
/// Transient status message: error severity.
pub const STATUS_MSG_ERR: &str = "status_msg_err";
/// Selected row background in overlays/sidebar lists.
pub const SELECTION_ROW: &str = "selection_row";

/// Diff view: per-file header bar (name, directory, `+a −r`).
pub const DIFF_FILE: &str = "diff_file";
/// Diff view: hunk separator row.
pub const DIFF_HUNK: &str = "diff_hunk";
/// Diff view: line-number gutter of context rows.
pub const DIFF_GUTTER: &str = "diff_gutter";
/// Diff view: added line (green wash).
pub const DIFF_ADDED: &str = "diff_added";
/// Diff view: removed line (red wash).
pub const DIFF_REMOVED: &str = "diff_removed";
/// Diff view: changed words inside an added line (stronger green).
pub const DIFF_ADDED_WORD: &str = "diff_added_word";
/// Diff view: changed words inside a removed line (stronger red).
pub const DIFF_REMOVED_WORD: &str = "diff_removed_word";
/// Diff view: gutter of an added line.
pub const DIFF_ADDED_GUTTER: &str = "diff_added_gutter";
/// Diff view: gutter of a removed line.
pub const DIFF_REMOVED_GUTTER: &str = "diff_removed_gutter";
/// Diff view: the empty counterpart of an unpaired row (side-by-side).
pub const DIFF_EMPTY: &str = "diff_empty";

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
