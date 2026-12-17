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
# New providers documented in docs/architecture/dependency-rules.md:
# tide-badge-curl is the sole curl provider and is selected only by
# the tide-bootstrap composition root; resvg stays inside tide-image's
# svg feature; serde_json is only for badge JSON parsing; flate2 only
# for capped SVGZ streaming.
if grep -R -n --include='*.rs' -E '(^|[^A-Za-z0-9_])tide_badge_curl::' crates/ --exclude-dir=tide-badge-curl --exclude-dir=tide-bootstrap --exclude-dir=tests; then
  echo "Boundary violation: tide_badge_curl:: outside tide-badge-curl/tide-bootstrap (composition root)"; exit 1
fi
# tide-vcs-git is the sole git provider, selected only in tide-bootstrap.
if grep -R -n --include='*.rs' -E '(^|[^A-Za-z0-9_])tide_vcs_git::' crates/ --exclude-dir=tide-vcs-git --exclude-dir=tide-bootstrap --exclude-dir=tests; then
  echo "Boundary violation: tide_vcs_git:: outside tide-vcs-git/tide-bootstrap (composition root)"; exit 1
fi
# tide-vcs-github is the sole GitHub provider, selected only in tide-bootstrap.
if grep -R -n --include='*.rs' -E '(^|[^A-Za-z0-9_])tide_vcs_github::' crates/ --exclude-dir=tide-vcs-github --exclude-dir=tide-bootstrap --exclude-dir=tests; then
  echo "Boundary violation: tide_vcs_github:: outside tide-vcs-github/tide-bootstrap (composition root)"; exit 1
fi
check_absent 'resvg::' 'tide-image'
check_absent 'serde_json::' 'tide-badge-curl'
check_absent 'flate2::' 'tide-image'
echo "Dependency boundaries passed."
