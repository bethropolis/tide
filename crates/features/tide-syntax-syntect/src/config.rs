//! Token styles for TOML and simple key-value configuration files.

use tide_syntax_api::{HighlightedSpan, style};

use super::{byte_range, push_span};

pub(crate) fn highlight_config(source: &str, hint: Option<&str>) -> Option<Vec<HighlightedSpan>> {
    let hint = hint?
        .trim()
        .rsplit(['/', '\\'])
        .next()?
        .to_ascii_lowercase();
    let suffix = hint.rsplit('.').next()?;
    let toml = suffix == "toml"
        || matches!(
            hint.as_str(),
            "cargo.lock" | "poetry.lock" | "uv.lock" | "pipfile"
        );
    if !toml
        && !matches!(
            suffix,
            "ini" | "cfg" | "editorconfig" | "properties" | "env"
        )
    {
        return None;
    }
    let mut spans = Vec::new();
    let bytes = source.as_bytes();
    let mut open = Vec::new();
    let mut key = true;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let start = at;
        at += 1;
        let token = match byte {
            b'\n' => {
                key = open.is_empty();
                style::PLAIN
            }
            b' ' | b'\t' | b'\r' => style::PLAIN,
            b'#' | b';' if byte == b'#' || !toml => {
                while bytes.get(at).is_some_and(|&b| b != b'\n') {
                    at += 1;
                }
                style::COMMENT
            }
            b'"' | b'\'' => {
                at = quoted_end(bytes, start, byte, toml);
                if key { style::VARIABLE } else { style::STRING }
            }
            b'=' | b':' if byte == b'=' || !toml => {
                key = false;
                style::OPERATOR
            }
            b'[' | b'{' => {
                if !key || !open.is_empty() {
                    open.push(byte);
                }
                key |= byte == b'{';
                style::PUNCTUATION
            }
            b']' | b'}' => {
                if !open.is_empty() {
                    open.pop();
                    key = false;
                }
                style::PUNCTUATION
            }
            b',' => {
                key = open.last() == Some(&b'{');
                style::PUNCTUATION
            }
            b'.' if key => style::PUNCTUATION,
            _ => {
                while bytes.get(at).is_some_and(|b| {
                    !b.is_ascii_whitespace()
                        && !b"[]{}=,\"'#".contains(b)
                        && !(key && *b == b'.' || !toml && b":;".contains(b))
                }) {
                    at += 1;
                }
                let word = &source[start..at];
                if key {
                    style::VARIABLE
                } else if matches!(word, "true" | "false") {
                    style::CONSTANT
                } else if word
                    .trim_start_matches(['+', '-'])
                    .starts_with(|c: char| c.is_ascii_digit())
                    || matches!(word.trim_start_matches(['+', '-']), "inf" | "nan")
                {
                    style::NUMBER
                } else {
                    style::PLAIN
                }
            }
        };
        push_span(&mut spans, byte_range(start, at), token, &source[start..at]);
    }
    Some(spans)
}

fn quoted_end(bytes: &[u8], start: usize, quote: u8, toml: bool) -> usize {
    let delimiter = if toml && bytes.get(start..start + 3) == Some(&[quote; 3]) {
        3
    } else {
        1
    };
    let mut at = start + delimiter;
    while let Some(&b) = bytes.get(at) {
        if b == quote && (delimiter == 1 || bytes.get(at..at + 3) == Some(&[quote; 3])) {
            at += delimiter;
            if delimiter == 3 {
                for _ in 0..2 {
                    if bytes.get(at) == Some(&quote) {
                        at += 1;
                    }
                }
            }
            return at;
        }
        if b == b'\n' && delimiter == 1 {
            return at;
        }
        at += 1;
        if b == b'\\' && quote == b'"' && at < bytes.len() {
            at += 1;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_styles_tables_keys_multiline_values_and_comments() {
        let source = "[package]\nname = \"日本\"\nlines = \"\"\"a\n# string\"\"\" # comment\nvalues = { num = 1.5, on = true }\n";
        let spans = highlight_config(source, Some("Cargo.toml")).unwrap();
        assert_eq!(
            spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<String>(),
            source
        );
        for (text, token) in [
            ("package", style::VARIABLE),
            ("num", style::VARIABLE),
            ("1.5", style::NUMBER),
            ("true", style::CONSTANT),
            ("# string", style::STRING),
            ("# comment", style::COMMENT),
        ] {
            assert!(
                spans
                    .iter()
                    .any(|span| span.text.contains(text) && span.style == token),
                "{text}"
            );
        }
    }
}
