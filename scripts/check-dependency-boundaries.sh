#!/usr/bin/env bash
set -euo pipefail
check_absent() {
  local pattern="$1" excluded="$2"
  # Word-boundary-ish match: `crop::` must not fire on `tide_buffer_crop::`.
  if grep -R -n --include='*.rs' -E "(^|[^A-Za-z0-9_])$pattern" crates/ --exclude-dir="$excluded" --exclude-dir=tests; then
    echo "Boundary violation: $pattern outside $excluded"; exit 1
  fi
}
check_absent 'crop::' 'tide-buffer-crop'
check_absent 'pulldown_cmark::' 'tide-markdown-pulldown'
check_absent 'syntect::' 'tide-syntax-syntect'
# Ratatui is allowed in the render adapter, in the terminal adapter
# that owns the concrete terminal (CrosstermBackend), and in
# tide-bootstrap, the composition root that wires the adapter.
if grep -R -n --include='*.rs' -E '(^|[^A-Za-z0-9_])ratatui::' crates/ --exclude-dir=tide-render-ratatui --exclude-dir=tide-terminal-crossterm --exclude-dir=tide-bootstrap --exclude-dir=tests; then
  echo "Boundary violation: ratatui:: outside tide-render-ratatui/tide-terminal-crossterm/tide-bootstrap (composition root)"; exit 1
fi
check_absent 'crossterm::' 'tide-terminal-crossterm'
check_absent 'ignore::' 'tide-walker-ignore'
check_absent 'nucleo::' 'tide-search-nucleo'
check_absent 'notify::' 'tide-watch-notify'
check_absent 'arboard::' 'tide-clipboard-arboard'
echo "Dependency boundaries passed."
