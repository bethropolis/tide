#!/usr/bin/env bash
set -euo pipefail
check_absent() {
  local pattern="$1" excluded="$2"
  if grep -R -n --include='*.rs' "$pattern" crates/ --exclude-dir="$excluded"; then
    echo "Boundary violation: $pattern outside $excluded"; exit 1
  fi
}
check_absent 'crop::' 'tide-buffer-crop'
check_absent 'pulldown_cmark::' 'tide-markdown-pulldown'
check_absent 'syntect::' 'tide-syntax-syntect'
check_absent 'ratatui::' 'tide-render-ratatui'
check_absent 'crossterm::' 'tide-terminal-crossterm'
check_absent 'ignore::' 'tide-walker-ignore'
check_absent 'nucleo::' 'tide-search-nucleo'
check_absent 'notify::' 'tide-watch-notify'
check_absent 'arboard::' 'tide-clipboard-arboard'
echo "Dependency boundaries passed."
