//! Small hand-written Dockerfile highlighter (syntect's default
//! syntaxes have no Dockerfile grammar). Instructions at the start of
//! a logical line are keywords, `#` lines are comments, quoted strings,
//! `$VAR` / `${VAR}` references and `--flag` options are recognised.
//! Every byte of the source is covered by exactly one span.

use tide_syntax_api::{HighlightedSpan, style};

use super::{byte_range, push_span};

const INSTRUCTIONS: &[&str] = &[
    "FROM",
    "RUN",
    "CMD",
    "LABEL",
    "MAINTAINER",
    "EXPOSE",
    "ENV",
    "ADD",
    "COPY",
    "ENTRYPOINT",
    "VOLUME",
    "USER",
    "WORKDIR",
    "ARG",
    "ONBUILD",
    "STOPSIGNAL",
    "HEALTHCHECK",
    "SHELL",
];

pub(crate) fn is_dockerfile_hint(hint: Option<&str>) -> bool {
    let Some(hint) = hint else { return false };
    let name = hint
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    name == "dockerfile"
        || name == "containerfile"
        || name.starts_with("dockerfile.")
        || name.ends_with(".dockerfile")
}

pub(crate) fn highlight_dockerfile(source: &str) -> Vec<HighlightedSpan> {
    let mut spans = Vec::new();
    let bytes = source.as_bytes();
    let mut at = 0;
    // Start of a logical line (previous physical line did not end in `\`).
    let mut line_start = true;
    while let Some(&byte) = bytes.get(at) {
        let start = at;
        at += 1;
        let token = match byte {
            b'\n' => style::PLAIN,
            b' ' | b'\t' | b'\r' => style::PLAIN,
            b'#' if line_is_blank_before(bytes, start) => {
                while bytes.get(at).is_some_and(|&b| b != b'\n') {
                    at += 1;
                }
                style::COMMENT
            }
            b'"' | b'\'' => {
                while let Some(&b) = bytes.get(at) {
                    if b == b'\n' {
                        break;
                    }
                    at += 1;
                    if b == byte {
                        break;
                    }
                    if b == b'\\' && byte == b'"' && at < bytes.len() && bytes[at] != b'\n' {
                        at += 1;
                    }
                }
                style::STRING
            }
            b'$' => {
                if bytes.get(at) == Some(&b'{') {
                    while bytes.get(at).is_some_and(|&b| b != b'\n') {
                        at += 1;
                        if bytes[at - 1] == b'}' {
                            break;
                        }
                    }
                } else {
                    while bytes
                        .get(at)
                        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    {
                        at += 1;
                    }
                }
                style::VARIABLE
            }
            b'-' if bytes.get(at) == Some(&b'-')
                && bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic) =>
            {
                while bytes
                    .get(at)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
                {
                    at += 1;
                }
                style::CONSTANT
            }
            b'\\' => style::PUNCTUATION,
            b if b.is_ascii_alphabetic() => {
                while bytes
                    .get(at)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    at += 1;
                }
                let word = &source[start..at];
                let from_line = source[..start].rsplit('\n').next().is_some_and(|l| {
                    l.trim_start()
                        .get(..4)
                        .is_some_and(|f| f.eq_ignore_ascii_case("from"))
                });
                if (line_start && INSTRUCTIONS.contains(&word.to_ascii_uppercase().as_str()))
                    || (word.eq_ignore_ascii_case("as") && from_line)
                {
                    style::KEYWORD
                } else {
                    style::PLAIN
                }
            }
            b if b.is_ascii_digit() => {
                while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                }
                style::NUMBER
            }
            _ => {
                // Consume any UTF-8 continuation bytes so spans stay on
                // char boundaries.
                while bytes.get(at).is_some_and(|b| (b & 0xC0) == 0x80) {
                    at += 1;
                }
                style::PLAIN
            }
        };
        // Track logical-line starts: a newline not preceded by `\` ends a
        // logical line; blanks and comments do not change the state.
        match byte {
            b'\n' => {
                let before = source[..start].trim_end_matches([' ', '\t', '\r']);
                line_start = !before.ends_with('\\');
            }
            b' ' | b'\t' | b'\r' => {}
            _ if token == style::COMMENT => {}
            _ => line_start = false,
        }
        push_span(&mut spans, byte_range(start, at), token, &source[start..at]);
    }
    spans
}

/// True when only blanks precede `at` on its physical line.
fn line_is_blank_before(bytes: &[u8], at: usize) -> bool {
    bytes[..at]
        .iter()
        .rev()
        .take_while(|&&b| b != b'\n')
        .all(|b| matches!(b, b' ' | b'\t'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockerfile_styles_instructions_comments_strings_and_variables() {
        let source = "# base\nFROM node:20 AS build\nRUN echo \"hi $USER\" \\\n  && npm ci --omit=dev\nENV PORT=${PORT}\n";
        let spans = highlight_dockerfile(source);
        assert_eq!(
            spans.iter().map(|s| s.text.as_str()).collect::<String>(),
            source
        );
        for (text, token) in [
            ("# base", style::COMMENT),
            ("FROM", style::KEYWORD),
            ("AS", style::KEYWORD),
            ("RUN", style::KEYWORD),
            ("ENV", style::KEYWORD),
            ("\"hi $USER\"", style::STRING),
            ("--omit", style::CONSTANT),
            ("${PORT}", style::VARIABLE),
        ] {
            assert!(
                spans.iter().any(|s| s.text == text && s.style == token),
                "{text}"
            );
        }
        // `npm` on a continuation line is not an instruction.
        assert!(
            !spans
                .iter()
                .any(|s| s.text == "npm" && s.style == style::KEYWORD)
        );
    }

    #[test]
    fn dockerfile_hints() {
        assert!(is_dockerfile_hint(Some("Dockerfile")));
        assert!(is_dockerfile_hint(Some("docker/Dockerfile.dev")));
        assert!(is_dockerfile_hint(Some("app.dockerfile")));
        assert!(is_dockerfile_hint(Some("dockerfile")));
        assert!(!is_dockerfile_hint(Some("rs")));
        assert!(!is_dockerfile_hint(None));
    }

    #[test]
    fn non_ascii_text_stays_on_char_boundaries() {
        let source = "RUN echo café ☃\n";
        let spans = highlight_dockerfile(source);
        assert_eq!(
            spans.iter().map(|s| s.text.as_str()).collect::<String>(),
            source
        );
    }
}
