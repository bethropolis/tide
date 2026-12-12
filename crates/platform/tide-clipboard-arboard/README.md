# tide-clipboard-arboard

`arboard`-backed implementation of `tide-clipboard-api`. `ArboardClipboard::new()`
is the probe: it constructs the platform backend up front and fails when none
is usable (e.g. headless hosts: `ClipboardNotSupported` maps to
`ClipboardError::Unavailable`; other construction failures, such as a locked/
occupied clipboard, map to `ClipboardError::Failed`). There is no separate
static `probe()`/`is_available()` anymore — once an instance exists, the
trait's `Clipboard::probe` (via `get_text`) is the probe.

Startup fallback therefore keys off construction: `tide-bootstrap` uses
`choose_clipboard(ArboardClipboard::new().is_ok())`, so any construction error
(headless *or* locked at startup) degrades to `MemoryClipboard`, and a second
`new()` failure after a successful probe also falls back. The backend handle
is kept alive for the adapter's lifetime; `arboard` types never escape.

## Dependencies

The `arboard` dependency sets `default-features = false`: this adapter only
uses text operations (`get_text`/`set_text`/`clear`), so arboard's default
`image-data` feature — which pulls in the `image` crate for clipboard image
APIs — stays out of the build. Phase 0 measured experiment (guide §10.7 /
phase0-contracts §10.2), measured on Linux against `dev` (`886a0cf`) with
`cargo tree --edges normal --prefix none | sort -u`:

- this crate's subtree: **42 → 27** unique packages (15 `cargo tree` lines
  leave it — 13 names, with `crc32fast` and `miniz_oxide` each present in
  two versions: `image 0.25.10`, `png`, `moxcms`, `pxfm`, `bytemuck`,
  `byteorder-lite`, `num-traits`, and the png chain `adler2`, `crc32fast`,
  `fdeflate`, `flate2`, `miniz_oxide`, `simd-adler32`); nothing is added.
- workspace graph: **240 → 229** unique packages. `image` leaves the
  workspace entirely — before the change its only path was
  `arboard → tide-clipboard-arboard → tide-bootstrap → tide-cli`
  (`cargo tree -i image`); after the change the package is unresolved.
- arboard's enabled features for this crate drop from
  `core-graphics,default,image,image-data,windows-sys` to none.
- `tide` release binary: 8,620,736 → 8,616,408 bytes (−4,328 B, −0.05%):
  essentially unchanged, because the image APIs were never called;
  the benefit is dependency graph and audit/compile surface, not size.

The feature choice is declared on this crate's dependency line for now and
should move into the root workspace manifest by the integrator (which also
regenerates `Cargo.lock`); the local `Cargo.lock` is deliberately left
untouched in this slice.
