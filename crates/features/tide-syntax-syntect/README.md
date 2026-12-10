# tide-syntax-syntect

`syntect`-backed implementation of the `tide-syntax-api`
`SyntaxHighlighter` contract (`SyntectHighlighter`). Highlighting uses
syntect's *parsing* layer (TextMate grammars via
`SyntaxSet`/`ParseState`) over its bundled default syntaxes: the scope
stack at each position is mapped to a Tide semantic style name. This
keeps colours a theme-layer concern, and `syntect` types never leave
this crate.

Syntect reports `usize` byte positions within each line; internal
line/segment arithmetic stays `usize` and is wrapped as `ByteOffset`
only at span construction (`SourceRange` ends). Emitted styles come
from `tide_syntax_api::style::*` constants only — this crate does not
depend on `tide-theme` (features must not depend on presentation);
the theme side mirrors those values in `style_name` with a parity test.
