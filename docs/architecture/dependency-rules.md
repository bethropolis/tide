# Dependency rules

1. Domain crates must not depend on provider implementation crates.
2. Provider-specific types must not appear in public Tide domain APIs.
3. Every replaceable provider implements a Tide-owned contract.
4. Provider selection belongs in `tide-bootstrap`.
5. Provider adapters have independent conformance tests.
6. Optional providers must not become mandatory dependencies.
7. Avoid duplicate frameworks for one responsibility.
8. New dependencies require a documented reason.
9. Versions are centrally managed in the root manifest.

Provider boundaries: crop/tide-buffer-crop; pulldown-cmark/tide-markdown-pulldown;
syntect/tide-syntax-syntect; Ratatui/tide-render-ratatui; Crossterm/tide-terminal-crossterm;
ignore/tide-walker-ignore; Nucleo/tide-search-nucleo; notify/tide-watch-notify;
arboard/tide-clipboard-arboard.
