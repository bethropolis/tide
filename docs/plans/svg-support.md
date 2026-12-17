# Plan: SVG support (rasterize, then reuse the image pipeline)

Status: PLAN ONLY — decisions answered by the user 2026-12-13 (see §7). All scope below ships in this work (nothing deferred except remote fetch, which stays off by policy).

## 0. Findings (code reading, 2026-12-13)
- Block images: Markdown `![alt](dest)` -> `view.rs::resolve_images` (local files only) -> injected `ImageLoader` (`tide-bootstrap`: `tide_image::load_scaled(path, max_w, 40)`) -> `DecodedPixels` (RGBA) -> layout slot -> `tide-render-ratatui::draw_pixel_slot` (half-blocks `▀`: fg = upper pixel, bg = lower pixel; 1 cell = 1 px wide x 2 px tall). Decode failure -> labelled card.
- An `.svg` today reaches `tide_image::load_scaled`, `image` can't decode it -> `Unsupported` -> card. Layout/app/render need no knowledge of SVG for the basic case.
- `draw_pixel_slot` **ignores alpha** and `DecodedPixels::pixel` returns opaque black outside bounds. Transparent regions (SVG backgrounds, transparent PNGs) therefore draw as black/garbage (**B21**, verify with a test first). The theme has **no body background colour** (Tide uses the terminal's default background; see `tide-theme/src/theme.rs` palette: text/code_bg/selection... only).
- `resolve_image_path` rejects `data:`; images are only resolved from `![]()` block images; opened non-Markdown files render as plain source; binary files are refused with a status (B01 fix).

## 1. Scope (all in this work)
1. **SVG rasterization** via embedded `resvg` (approved).
2. **Transparency done right (fixes B21 for PNG/GIF/WebP too)** — "theme background" semantics, see §2.3.
3. **`.svgz`** (gzip) support.
4. **`data:` image destinations**: `![](data:image/svg+xml;base64,…)`, `;utf8,<svg…>` / percent-encoded, and `data:image/png|jpeg|gif|webp;base64,…`.
5. **Raster images embedded inside SVGs** (`<image href="data:image/png;base64,…">`; data URIs only).
6. **Preview of an opened image file**: opening `x.svg`/`.svgz` (and raster `.png/.jpg/.jpeg/.gif/.webp/.bmp`, since it is the same mechanism and today they are refused as binary) shows the rendered image; a key toggles to XML source for SVG.
Remote URLs are never fetched (unchanged policy). Relative/`file:` hrefs inside SVGs are never read.

## 2. Design

### 2.1 Engine and dependencies (approved)
`resvg` 0.51 (Apache-2.0 OR MIT, rust-version 1.89; tiny-skia BSD-3-Clause; fonts via `fontdb`). Root `[workspace.dependencies]`:
`resvg = { version = "0.51", default-features = false, features = ["text", "system-fonts", "raster-images", "svgz"] }` — leaves out `memmap-fonts` (mmap). Optional dep of `tide-image`, cargo feature `svg` (on in `tide-bootstrap`). No `base64` crate: write a tiny RFC 4648 decoder (+ percent-decode) in `tide-image` with size caps. Document the reason in `docs/architecture/dependency-rules.md` and run the boundary script. Verify the final feature set with `cargo tree` (expect gif/image-webp/zune-jpeg from `raster-images`; check binary delta).

### 2.2 `tide-image` API
Keep `load_scaled(path, w, h)`. Add `load_scaled_bytes(bytes: &[u8], hint: Option<&str> /*ext or mime*/, w, h)`; both detect the format: extension/mime `svg`/`svg+xml`/`svgz`, else content sniff (skip BOM/whitespace; `<svg` within 4 KiB; gzip magic `1f 8b` then inner `<svg` => svgz), else the existing `image` path. Caps: `MAX_SVG_BYTES` 8 MiB compressed and 32 MiB after gunzip (zip-bomb guard), `MAX_DATA_URI_BYTES` 4 MiB, existing `MAX_PIXELS` on output.

### 2.3 Rendering + transparency ("theme background")
- Rasterize SVG **directly at the target size** (vector, exact pixels), fit into `max_w x max_h` with the existing `fitted_dimensions`, no upscale beyond intrinsic size, `tiny_skia::Pixmap` RGBA, **un-premultiply**, return RGBA **with alpha preserved** (no baked white).
- Compositing moves to the renderer (`draw_pixel_slot`) so it works for SVG and raster alike and follows the theme:
  - Both half-pixels (upper, lower) alpha < ~12%: draw nothing (cell reset) -> the **terminal's real background shows through**.
  - Upper opaque-ish, lower transparent: `▀` with fg = upper, bg = default (Reset). Upper transparent, lower opaque-ish: `▄` with fg = lower, bg = default.
  - Both visible: `▀` fg/bg as today.
  - Partial alpha (anti-aliased edges): blend over a new theme colour `image_backdrop` (dark/light variants in `tide-theme`, approximating the terminal bg; only used for partial alpha).
- Known limitation: SVGs authored with black strokes and no background are low-contrast on a dark terminal. Mitigation: config `editor.svg_background = "theme" (default, per your decision) | "white" | "black" | "#rrggbb"` — non-theme values are baked in by the rasterizer (opaque). Documented in README.
- `DecodedPixels::pixel` OOB stays opaque black (layout sampler), but add `alpha-aware` accessor; update the layout nearest-neighbour downscale to carry alpha (check `tide-layout` sampler).

### 2.4 SVG parsing safety (usvg `Options`)
`resources_dir = None`; **image href resolver accepts only `data:`** (raster data URIs decoded through `image`-compatible resvg path, same size caps) — `file:`, relative, `http(s)` hrefs rejected; font loading lazy (`OnceLock<fontdb::Database>`, system fonts only when the tree has `<text>`; on any failure text is skipped, no panic); XML entity/node limits at strictest (billion-laughs); output bounded by target size; no `<script>`/CSS `@import` execution (not supported by resvg; assert). Render on whatever thread the loader runs (see §4).

### 2.5 `data:` destinations (app layer)
- `view.rs::resolve_images/resolve_image_path`: accept `data:` destinations; produce an `ImageSource::{Path(PathBuf), Data{bytes: Arc<[u8]>, mime: Option<String>}}`. Decode happens in `tide-app` through a small helper (base64/percent) or in `tide-image` (preferred, keeps app free of parsing).
- `ImageLoader` type (`tide-app/types.rs`) becomes `Fn(&ImageSource, u32, u32) -> Result<DecodedPixels, String>`; `tide-bootstrap` wiring updated; **API break only inside the workspace** (check `tide-app` tests that build loaders).
- `ImageCacheEntry` key: path as today; for data sources key on `(len, 64-bit hash)` and verify bytes equal on hit (no stale collisions); the LRU bound (16) stays.
- Layout predicate `pending_image_slot` unchanged (it keys on the destination string exactly as written).

### 2.6 Opened image file preview
- `FileKind` gains `Image` (extensions: `svg`, `svgz`, `png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`). `open_file` / `App::new` do **not** `read_to_string` image kinds (raster is binary): the buffer is empty for rasters; for `svg`/`svgz` the XML text is loaded into the buffer for source view (svgz: show a status "compressed — preview only").
- `refresh` in **Preview** mode lays out a *synthetic* one-line document `![<file name>](<absolute path>)` (not the buffer), image-mode rules apply, read-only, no cursor semantics; Source mode = today's plain-source view (SVG only).
- Toggle: `p` in Normal mode (unbound today; Opus-checked keymap rule: Insert-safe chord not needed since the file is read-only — Insert is refused). Status hint `p: toggle preview/source`. Listed in the help overlay and READMEs.
- Opening an `.svg` defaults to Preview; failures (bad SVG, too large) show the card + status, `p` still shows source.
- Explorer/palette/session: path restore works; view mode is session-volatile (default Preview).

## 3. Files (indicative)
- `crates/platform/tide-image/{Cargo.toml,README.md,src/lib.rs,src/svg.rs,src/data_uri.rs}` (+ `svg` feature).
- Root `Cargo.toml`, `crates/application/tide-bootstrap/{Cargo.toml,src/lib.rs}` (loader wiring, feature).
- `crates/application/tide-app/src/{types.rs,view.rs,app.rs,edit.rs,input.rs}` (`ImageSource`, preview mode, `p`, `FileKind::Image`).
- `crates/markdown/tide-render-ratatui/src/draw.rs` (alpha-aware slot drawing, `▄`), `tide-render-model/src/model.rs` (alpha accessor), `tide-layout` (alpha-carrying downscale), `tide-theme/{theme.rs,style_name.rs}` (`image_backdrop`).
- `crates/extensibility/tide-config-model/-toml` (`editor.svg_background`), READMEs (images, config, keymap, file kinds), `docs/architecture/dependency-rules.md`.

## 4. Interactions / risks
- **Perf plan** (`docs/plans/performance.md`): images are decoded synchronously in `refresh`. SVG at <=140x40 px is cheap, but the first system-font load is not. v1: load fonts only when the SVG has text; later move image loading off the UI thread (Phase 2f). Measure first-frame (`scripts/bench/first-frame.py`, isolated `XDG_CONFIG_HOME`) and release-binary delta (baseline 5.16 MiB; target <= +3 MiB — estimate).
- **Empty-state/copy-on-select plan**: independent, but both touch `input.rs`/`view.rs`; sequence them, don't run in parallel.
- **Bug-fix pass** (uncommitted in the working tree) touches `edit.rs`, `view.rs`, `types.rs`: do not start until it is reviewed and committed.
- `p` key is free in Normal mode today (`handle_normal_char`); re-verify at implementation time.

## 5. Security checklist (tests required)
- SVG with `<image href="file:///tmp/secret.png">`, relative href, `xlink:href`, `http://…`: not loaded (assert output pixels are not the file's; no network).
- Entity expansion / deep nesting / huge `<filter>`: bounded time (< 1 s) or error.
- svgz zip-bomb (small gz inflating past the cap): rejected.
- `data:` URI: oversize, malformed base64, wrong mime, nested `data:` in SVG href beyond cap: errors, no panic.
- Giant/NaN/inf width/height; zero-size; garbage with `.svg` extension: `Unsupported`.
- Preview path never reads outside the opened path; `p` toggle cannot enable editing.

## 6. Tests
- `tide-image`: opaque rect pixel colours; transparent stays alpha 0; viewBox-only; fit/no-upscale; `.SVG` + sniffed extensionless; `.svgz`; data-URI loader (svg base64, svg utf8, png base64); embedded raster `<image data:>` renders; text SVG with/without fonts; §5 cases; feature-off build => `Unsupported`.
- Renderer: alpha cases (both transparent => cell reset; upper-only => `▀` bg Reset; lower-only => `▄`; partial alpha blends with `image_backdrop`); transparent PNG fixture (B21 regression).
- App: `![x](data:image/svg+xml;base64,…)` gets pixels via a fake loader; cache key behaviour for data sources; opening `.svg`/`.png` => Preview, no `read_to_string` error, no status error; `p` toggles source/preview; edits refused; session restore of an image path.
- Bootstrap integration: temp dir `doc.md` + `fig.svg` + `fig.svgz` + `data:` => slots have pixels with the real loader; `image_mode = "card"` still cards; `svg_background = "white"` bakes opaque.
- Gates: fmt, check, test, clippy `-D warnings`, `check-dependency-boundaries.sh`, release build size + first-frame bench.

## 7. Decisions (answered by user 2026-12-13)
1. **`resvg` approved** (embedded, behind cargo feature `svg`); no external converter.
2. **Transparent SVG background = theme background** -> implemented as terminal-default background showing through + theme `image_backdrop` for anti-aliased edges (§2.3); `editor.svg_background` override added as a safety valve for dark-terminal contrast.
3. **Later extras are in scope now**: `.svgz`, `data:image/svg+xml` links (and other `data:` images), SVGs embedding raster images, preview of an opened image file.
4. **Transparent-PNG handling (B21) is part of this work** (same alpha-aware renderer).
Open (small, assume defaults unless told otherwise): raster files (`.png`, `.jpg`…) also open in Preview (same mechanism, replaces today's "binary refused" status); toggle key `p`; remote fetch stays off.
