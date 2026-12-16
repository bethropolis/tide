#!/usr/bin/env bash
# Tide installer: build the release binary and install it as `tide`.
#
# Usage:
#   scripts/install.sh [--prefix DIR] [--bindir DIR] [--system]
#                      [--bin PATH] [--uninstall] [--help]
#
# Defaults install to ~/.local/bin (override with PREFIX env or --prefix).
# Requires bash. Runs on Linux, macOS, and the BSDs (GNU and BSD
# userlands), and on Windows via Git Bash/MSYS2/Cygwin (installs
# tide.exe) or WSL. Native Windows cmd/PowerShell is not supported.
set -euo pipefail

# ---------------------------------------------------------------------------
# Presentation
# ---------------------------------------------------------------------------
if [[ -t 1 && -z "${NO_COLOR:-}" && "${TERM:-}" != "dumb" ]]; then
  RESET=$'\033[0m'
  BOLD=$'\033[1m'
  DIM=$'\033[2m'
  CYAN=$'\033[36m'
  GREEN=$'\033[32m'
  YELLOW=$'\033[33m'
  RED=$'\033[31m'
else
  RESET='' BOLD='' DIM='' CYAN='' GREEN='' YELLOW='' RED=''
fi

info() { printf '%s  %s%s\n' "${CYAN}•${RESET}" "$*" "${RESET}"; }
ok()   { printf '%s  %s\n' "${GREEN}✓${RESET}" "$*"; }
warn() { printf '%s  %s\n' "${YELLOW}!${RESET}" "$*" >&2; }
die()  { printf '%s  %s\n' "${RED}✗${RESET}" "$*" >&2; exit 1; }
STEP=0
step() {
  STEP=$((STEP + 1))
  printf '\n%s%s.%s %s\n' "${BOLD}${CYAN}" "$STEP" "${RESET}" "$1"
}

banner() {
  cat <<EOF
${CYAN}${BOLD}
  ████████╗██╗██████╗ ███████╗
  ╚══██╔══╝██║██╔══██╗██╔════╝
     ██║   ██║██║  ██║█████╗
     ██║   ██║██║  ██║██╔══╝
     ██║   ██║██████╔╝███████╗
     ╚═╝   ╚═╝╚═════╝ ╚══════╝
${RESET}  ${DIM}~ ~ ~ markdown-first terminal workspace — installer ~ ~ ~${RESET}
EOF
}

usage() {
  cat <<EOF
${BOLD}Usage:${RESET} scripts/install.sh [options]

${BOLD}Options:${RESET}
  --prefix DIR    Installation prefix (default: \$PREFIX or ~/.local)
  --bindir DIR    Binary directory (default: \$PREFIX/bin)
  --system        Install to /usr/local/bin
  --bin PATH      Install a prebuilt tide binary instead of building
  --uninstall     Remove tide from the binary directory
  -h, --help      Show this help

${BOLD}Examples:${RESET}
  scripts/install.sh
  scripts/install.sh --prefix /opt/tide
  scripts/install.sh --system
  scripts/install.sh --bin target/release/tide
  scripts/install.sh --uninstall

Windows: run this script in Git Bash/MSYS2/Cygwin (installs tide.exe) or WSL.
EOF
}

# ---------------------------------------------------------------------------
# Arguments
# ---------------------------------------------------------------------------
PREFIX="${PREFIX:-${HOME:+$HOME/.local}}"
BINDIR=""
SYSTEM=0
PREBUILT=""
UNINSTALL=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      [[ $# -ge 2 ]] || die "--prefix requires a directory"
      PREFIX="$2"; shift 2 ;;
    --bindir)
      [[ $# -ge 2 ]] || die "--bindir requires a directory"
      BINDIR="$2"; shift 2 ;;
    --bin)
      [[ $# -ge 2 ]] || die "--bin requires a path"
      PREBUILT="$2"; shift 2 ;;
    --system)
      SYSTEM=1; PREFIX="/usr/local"; shift ;;
    --uninstall)
      UNINSTALL=1; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      die "unknown option: $1 (try --help)" ;;
  esac
done

[[ -n "$PREFIX" ]] || die "no install prefix: set HOME, PREFIX, or pass --prefix DIR"
case "$PREFIX" in
  /*) ;;
  *) PREFIX="$PWD/$PREFIX" ;;
esac
BINDIR="${BINDIR:-$PREFIX/bin}"
case "$BINDIR" in
  /*) ;;
  *) BINDIR="$PWD/$BINDIR" ;;
esac

# Windows shells (Git Bash/MSYS2/Cygwin) build tide.exe; WSL reports
# Linux and correctly gets the plain tide binary for use in the distro.
EXE=""
case "$(uname -s 2>/dev/null)" in
  MINGW*|MSYS*|CYGWIN*) EXE=".exe" ;;
esac
TARGET="$BINDIR/tide$EXE"

# Repository root (parent of this script's directory).
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"

# ---------------------------------------------------------------------------
# Uninstall
# ---------------------------------------------------------------------------
banner
if [[ "$UNINSTALL" -eq 1 ]]; then
  step "Uninstall"
  if [[ -e "$TARGET" ]]; then
    rm -f "$TARGET" || die "could not remove $TARGET (permission denied?)"
    ok "removed $TARGET"
  else
    warn "nothing to remove: $TARGET does not exist"
  fi
  printf '\n%s\n' "${GREEN}${BOLD}✓ Uninstalled.${RESET}"
  exit 0
fi

# ---------------------------------------------------------------------------
# Install
# ---------------------------------------------------------------------------
step "Plan"
info "source:  $REPO_ROOT"
if [[ -n "$PREBUILT" ]]; then
  info "binary:  $PREBUILT (prebuilt)"
else
  info "build:   cargo build --release -p tide-cli"
fi
info "install: $TARGET"
if [[ "$SYSTEM" -eq 1 && ! -w "$BINDIR" && ! -e "$BINDIR" ]]; then
  warn "$BINDIR may not be writable — re-run with sudo for a system install"
fi

BINARY=""
if [[ -n "$PREBUILT" ]]; then
  step "Locate prebuilt binary"
  # Relative --bin paths are tried against the caller's directory first
  # (normal shell semantics), then against the repository root.
  if [[ "$PREBUILT" != /* && ! -f "$PREBUILT" && -f "$REPO_ROOT/$PREBUILT" ]]; then
    PREBUILT="$REPO_ROOT/$PREBUILT"
  fi
  [[ -f "$PREBUILT" ]] || die "no such file: $PREBUILT"
  [[ -x "$PREBUILT" ]] || die "not executable: $PREBUILT"
  # Absolute-path canonicalization (no `realpath`: not portable) so the
  # copy below needs no `--` operand separator.
  BINARY="$(cd "$(dirname -- "$PREBUILT")" && pwd)/${PREBUILT##*/}"
  ok "found $BINARY"
else
  step "Check toolchain"
  command -v cargo >/dev/null 2>&1 \
    || die "cargo not found — install Rust first: https://www.rustup.rs"
  ok "cargo: $(command -v cargo)"
  step "Build (release)"
  (cd "$REPO_ROOT" && cargo build --release -p tide-cli) \
    || die "build failed (see cargo output above)"
  BINARY="$REPO_ROOT/target/release/tide$EXE"
  [[ -x "$BINARY" ]] || die "build reported success but $BINARY is missing"
  ok "built $BINARY"
fi

step "Install"
mkdir -p "$BINDIR" \
  || die "could not create $BINDIR (permission denied? try --prefix ~/.local or --system with sudo)"
TMP_TARGET="$BINDIR/.tide.tmp.$$"
cp "$BINARY" "$TMP_TARGET" \
  || die "could not copy binary into $BINDIR (permission denied?)"
# No `--` separators in this step: every operand is an absolute path, so
# none can look like an option. (BSD chmod stops option parsing at its
# mode operand, so `chmod 755 -- file` is read as a filename there.)
chmod 755 "$TMP_TARGET"
mv "$TMP_TARGET" "$TARGET"
ok "installed $TARGET"

step "Verify"
VERSION="$("$TARGET" --version 2>/dev/null | head -n 1 || true)"
if [[ -n "${VERSION:-}" ]]; then
  ok "runs: $VERSION"
else
  die "installed binary did not answer --version"
fi

case ":$PATH:" in
  *":$BINDIR:"*) ;;
  *)
    warn "$BINDIR is not on your PATH"
    info "add it with:  export PATH=\"$BINDIR:\$PATH\""
    ;;
esac

printf '\n%s\n' "${GREEN}${BOLD}✓ Tide is installed.${RESET}"
printf '  Run it with:  %stide [file.md]%s   (Ctrl+C quits; see README for shortcuts)\n' "${BOLD}" "${RESET}"
