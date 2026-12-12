#!/bin/sh
# Code files render as plain source with a line-number gutter and
# syntax highlighting, and open read-only in Normal mode.
set -eu

greet() {
    name="${1:-world}"
    printf 'hello, %s\n' "$name"
}

for who in tide world; do
    greet "$who"
done
