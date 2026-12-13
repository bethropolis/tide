#!/usr/bin/env bash
# Guard: sample documents and test fixtures must never be bundled
# into the shipped binary or installer (Task 3, §1.6). Fails if:
#   1. any non-test Rust source pulls a file from `samples/` or a
#      `fixtures/` directory via include_str!/include_bytes!
#      (test-only includes belong in `tests.rs` files or `tests/`
#      directories, which are skipped here), or
#   2. scripts/install.sh references `samples/` at all (it must
#      copy the binary and nothing else), or
#   3. any Cargo.toml package `include` list mentions `samples/`.
set -euo pipefail

cd "$(dirname "$0")/.."

fail=0

# 1. include_str!/include_bytes! of samples/fixtures in src files.
while IFS= read -r -d '' file; do
  case "$file" in
    */tests.rs | */tests/* | *tests_*.rs) continue ;;
  esac
  hits="$(grep -nE 'include_(str|bytes)!\s*\(' "$file" | grep -E 'samples/|fixtures/' || true)"
  if [[ -n "$hits" ]]; then
    echo "FAIL: $file bundles a sample/fixture file into the binary:"
    echo "$hits"
    fail=1
  fi
done < <(find crates -name '*.rs' -path '*/src/*' -print0)

# 2. Installer must not ship samples.
if grep -q 'samples/' scripts/install.sh; then
  echo "FAIL: scripts/install.sh references samples/ — the installer must copy only the binary"
  fail=1
fi

# 3. Cargo publish include lists must not mention samples/.
while IFS= read -r -d '' manifest; do
  if grep -qE '^[[:space:]]*include[[:space:]]*=.*samples/' "$manifest"; then
    echo "FAIL: $manifest includes samples/ in a published package"
    fail=1
  fi
done < <(find crates -name 'Cargo.toml' -print0)

if [[ "$fail" -ne 0 ]]; then
  exit 1
fi
echo "No bundled samples/fixtures found."
