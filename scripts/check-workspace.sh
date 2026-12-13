#!/usr/bin/env bash
set -euo pipefail
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
bash scripts/check-no-bundled-samples.sh
