# tide-syntax-syntect

`syntect`-backed implementation of the `tide-syntax-api`
`SyntaxHighlighter` contract (`SyntectHighlighter`). Highlighting uses
syntect's *parsing* layer (TextMate grammars via
`SyntaxSet`/`ParseState`) over its bundled default syntaxes: the scope
stack at each position is mapped to a Tide semantic style name. This
keeps colours a theme-layer concern, and `syntect` types never leave
this crate.
