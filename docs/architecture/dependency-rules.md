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

Dev-only profiling dependencies (approved 2026-12-13, never in
release builds):
- `dhat`: heap profiling for the startup/large-document memory work;
  an optional dependency of `tide-cli` behind the off-by-default
  `dhat-heap` feature.
- `criterion`: micro-benchmarks (parse/layout/refresh on generated
  documents) in crates' `[dev-dependencies]` benches.

Provider boundaries: crop/tide-buffer-crop; pulldown-cmark/tide-markdown-pulldown;
syntect/tide-syntax-syntect; Ratatui/tide-render-ratatui; Crossterm/tide-terminal-crossterm;
ignore/tide-walker-ignore; Nucleo/tide-search-nucleo; notify/tide-watch-notify;
arboard/tide-clipboard-arboard.

SVG rendering (approved 2026-12-13, see `docs/plans/svg-support.md`):
- `resvg` 0.51 (with its `usvg`/`tiny-skia`/`fontdb` stack):
  rasterizes SVG/SVGZ documents, which the `image` crate cannot
  decode. It is an **optional** dependency of `tide-image` behind
  that crate's off-by-default `svg` feature (enabled only by the
  `tide-bootstrap` composition root, per rule 4/6); `resvg` types
  appear in no public Tide API — callers see `DecodedImage` RGBA
  with alpha preserved. We consume `tiny_skia` through resvg's
  re-export, so no separate `tiny-skia` workspace dependency
  exists. `default-features = false` with features
  `text`/`system-fonts`/`raster-images`/`svgz` (no `memmap-fonts`).
  Note usvg carries its own transitive `data-url`/`base64` crates
  for parsing embedded data URIs; Tide's own code takes no
  `base64` dependency — `tide-image` ships a tiny capped RFC 4648
  decoder (`src/data_uri.rs`) for the paths Tide controls.
- `flate2` 1: streaming gzip for capped `.svgz` decompression in
  `tide-image` (same optional `svg` feature). usvg's whole-buffer
  `decompress_svgz` allocates before a post-check and can be fooled by
  a forged ISIZE trailer; Tide reads the gzip stream through a
  `take(cap + 1)` limiter instead. No other crate depends on
  `flate2` directly (enforced by `scripts/check-dependency-boundaries.sh`).

Badge fetching (approved 2026-12-13, see `docs/plans/badges-and-html-headers.md` §4/§5):
- `serde_json` 1: parses the small dynamic-badge JSON documents
  (`{label, message, color, ...}`) returned by allow-listed badge
  hosts. It is a dependency of the `tide-badge-curl` provider adapter
  only; the pure `tide-badge` domain crate and the `tide-badge-api`
  contract take no serde dependency. `serde` (with `derive`) was
  already a workspace dependency. `curl` itself is a system tool
  invoked by argv, not a crate dependency.
