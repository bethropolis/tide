//! TypeScript / TSX support. syntect's bundled set has no TypeScript
//! grammar, so these hints reuse the JavaScript grammar and a small
//! overlay re-styles the TypeScript-only keywords and built-in type
//! names that the JavaScript grammar leaves plain or as variables.

use tide_syntax_api::{HighlightedSpan, style};

use super::{byte_range, push_span};

const KEYWORDS: &[&str] = &[
    "interface",
    "type",
    "enum",
    "namespace",
    "declare",
    "abstract",
    "implements",
    "readonly",
    "private",
    "protected",
    "public",
    "override",
    "satisfies",
    "keyof",
    "infer",
    "is",
    "as",
    "asserts",
    "module",
    "unique",
];

const TYPES: &[&str] = &[
    "string", "number", "boolean", "unknown", "never", "any", "void", "object", "symbol", "bigint",
];

/// Language hint (path or extension) → TypeScript family?
pub(crate) fn is_typescript_hint(hint: Option<&str>) -> bool {
    let Some(hint) = hint else { return false };
    let name = hint.trim().trim_start_matches('.').to_ascii_lowercase();
    let ext = name.rsplit('.').next().unwrap_or("");
    matches!(
        ext,
        "ts" | "tsx" | "mts" | "cts" | "typescript" | "typescriptreact"
    )
}

/// Re-styles TypeScript-only words inside spans the JS grammar left
/// plain. Spans keep exact coverage of the source.
pub(crate) fn overlay(spans: Vec<HighlightedSpan>, source: &str) -> Vec<HighlightedSpan> {
    let mut out: Vec<HighlightedSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.style != style::PLAIN && span.style != style::VARIABLE {
            out.push(span);
            continue;
        }
        let base = usize::from(span.range.start);
        let text = span.text.as_str();
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let start = at;
            if bytes[at].is_ascii_alphabetic() || bytes[at] == b'_' || bytes[at] == b'$' {
                while at < bytes.len()
                    && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_' || bytes[at] == b'$')
                {
                    at += 1;
                }
                let word = &text[start..at];
                // A property access (`.type`) or key (`type:`) is not a keyword.
                let after_dot = source[..base + start].ends_with('.');
                let before_colon = source[base + at..]
                    .trim_start_matches([' ', '\t'])
                    .starts_with(':');
                let token = if after_dot {
                    span.style.as_str()
                } else if KEYWORDS.contains(&word) && !before_colon {
                    style::KEYWORD
                } else if TYPES.contains(&word) {
                    style::TYPE
                } else {
                    span.style.as_str()
                };
                push_span(&mut out, byte_range(base + start, base + at), token, word);
            } else {
                at += 1;
                while at < bytes.len() && !text.is_char_boundary(at) {
                    at += 1;
                }
                push_span(
                    &mut out,
                    byte_range(base + start, base + at),
                    span.style.as_str(),
                    &text[start..at],
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints() {
        for hint in ["ts", "app.tsx", "src/a.mts", ".cts", "TypeScript"] {
            assert!(is_typescript_hint(Some(hint)), "{hint}");
        }
        assert!(!is_typescript_hint(Some("js")));
        assert!(!is_typescript_hint(None));
    }
}
