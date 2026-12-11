# Phase 0 Baseline Audit — 2026-12-11

Baseline for `tide-agent-implementation-guide.md` §2.3, audited against the
actual checkout before any Phase 1+ code changes. Every finding is labelled
**CONFIRMED**, **NOT PRESENT**, or **NOT YET VERIFIED** (source evidence only;
four parallel read-only audit slices + integrator-run verification gate).

## 1. Checkout identity

| Item | Value |
|---|---|
| Branch / HEAD | `dev` @ `c1e20d2` ("wip(automation): workspace persistence + config layering wiring"); tree clean at audit time |
| Toolchain | Rust/Cargo 1.100.0 (`rust-toolchain.toml`), edition 2024 |
| Workspace | 37 member crates (application 3, core 8, markdown 7, features 9, platform 6, extensibility 4); `cargo metadata` count CONFIRMED. `[workspace.dependencies]` centralises 19 externals + 35 internal path deps; `default-members = tide-cli` |
| `v1` | Frozen Go implementation, untouched |

## 2. Agent / ownership rules (AGENTS.md)

CONFIRMED: integrator owns root `Cargo.toml`/`Cargo.lock`, CI, shared
contracts; agents work in assigned crate directories on branches/worktrees;
domain crates must not depend on provider crates; provider types must not
leak through public APIs; provider selection belongs in `tide-bootstrap`;
no LSP/Tokio/plugin-runtime/TUI-framework without approval; coordinates are
never conflated (byte ranges / grapheme indexes / terminal cells).

## 3. Editing, input, focus (guide §2.3.3)

- **CONFIRMED non-modal conventional editing.** No `EditorMode`/`PaneFocus`
  types exist (grep: zero hits). Every printable char inserts directly
  (`tide-app/src/input.rs:80`); Enter inserts `\n`, Tab inserts `\t`.
- **CONFIRMED keymap today:** Ctrl+Q quit, Ctrl+S save, Ctrl+T task toggle,
  Alt+Enter copy-link, Ctrl+C/X/V clipboard, Ctrl+A select-all, Ctrl+Z undo,
  Ctrl+Y / Ctrl+Shift+Z redo, Ctrl+E explorer toggle, Ctrl+P palette,
  arrows/Home/End/PageUp/PageDown (Shift extends). Palette and explorer have
  their own handlers; dispatch is palette → Ctrl+E/P interception → explorer
  → document (`input.rs:142-166`).
- **⚠️ CONFIRMED contradiction — Esc quits at document level** (`input.rs:94`),
  documented as clean-exit in tide-cli. Guide §6.2/§13.2 mandate "Esc must
  never mean Quit". Esc closes things only when palette (Esc) or explorer
  (Esc) is open.
- **CONFIRMED — no focus model.** Custody is visibility-driven: while the
  sidebar is shown, Up/Down/Page keys always go to the explorer, and clicking
  the document does not release capture. Tab is text insertion, not pane
  switching. All non-navigation keys fall through to document editing while
  the sidebar is shown.
- **NOT PRESENT:** Ctrl+O/F/R/D/U, `g`/`G`, `h/j/k/l` navigation, word jumps.
  Navigation is modifier-blind (Ctrl+Home = visual-line Home).
- **CONFIRMED grapheme-aware movement/deletion** (byte-offset cursor snapped
  to grapheme boundaries), Shift-extension, collapse-on-plain-move.
  Session restore persists a **byte offset** snapped on restore
  (`tide-session` `DocumentViewState`), not a grapheme index — guide §2.1
  wording is accurate only in the weaker sense.
- **CONFIRMED hybrid source reveal:** layout takes `cursor: Option<usize>`;
  the block containing the cursor renders raw source, others rendered
  (`tide-layout/src/lib.rs:130,161`). Always active (app always passes
  `Some(cursor)`); **NOT PRESENT:** any `reveal_active_block` option or
  Normal/Insert distinction. HTML blocks always raw.
- **NOT PRESENT: cursor shape.** Renderer sets position only; cursor is
  never hidden/relocated when palette/explorer owns keys.
- **CONFIRMED §10.1 hot paths (worse than guide states):** one
  Left/Right/Backspace/Delete keystroke = **3 full-buffer clones**
  (handler + 2 in `refresh`); layout-cache key includes the cursor, so every
  move re-lays out (capacity-4 LRU). §5.4 cheap buffer APIs are **NOT PRESENT**
  in `tide-buffer-api`; `CropBuffer` line helpers exist but are inherent
  methods unreachable through the generic trait.

## 4. Parser / document model (guide §2.3.4)

Provider: pulldown-cmark 0.13.6, defaults + runtime options
GFM/tables/strikethrough/tasklists/footnotes (`tide-markdown-pulldown`).
`BlockKind`: Heading, Paragraph, BlockQuote{level}, ListItem, CodeBlock,
TableCell, ThematicBreak, HtmlBlock, Other. `InlineKind`: Emphasis, Strong,
Strikethrough, Code, Link, Image, FootnoteReference.

| Feature | State | Evidence |
|---|---|---|
| Tables | **NOT PRESENT** (2-D bordered) | Cell-per-line layout, padding-only alignment, no borders/wrap-to-fit; **no table identity or row metadata** — grouping by adjacency (`tables.rs:48-56`), so adjacent tables merge. Over-wide cells render unpadded (no shrink/stacked fallback) |
| Blockquotes/alerts | **NOT PRESENT** | No `QuoteKind`; pulldown `BlockQuoteKind` discarded (`events.rs:190`); no NOTE/TIP/IMPORTANT/WARNING/CAUTION handling; renders literal `"> "` at any level. `ENABLE_GFM` is on, so the data is available upstream |
| HTML | **NOT PRESENT** (safe subset) | Block HTML = raw source lines (lossless). **Inline tags silently dropped** (`events.rs:281`) — `<u>x</u>` renders as `x`. No `<details>`/fold metadata. No execution path exists |
| Links | CONFIRMED (document layer) | `InlineSpan.destination/title` kept; Alt+Enter copies it. **NOT PRESENT** in render model — URL dropped at layout, only style name `"link"` survives |
| Images | CONFIRMED metadata only | Inline alt text styled as `"link"`. **NOT PRESENT:** block-level image, `ImageSlot`, `image` crate dep, any pixel/half-block rendering |
| Code blocks | **NOT PRESENT** (card) | Literal lines; language stored but rendered nowhere. Highlighting runs per block per layout pass (fresh Syntect parse, no content-hash cache); whole-layout LRU-4 keyed on cursor is the only mitigation |
| Inline composition | **NOT PRESENT** | Layout resolver is first-match-wins; Emphasis/Strong/Strikethrough/inline-Code stored by parser but **rendered in body style**. No strikethrough attribute exists. Render `Span` holds one style string — composition is structurally impossible today |

## 5. Render model, source maps, hit-testing (§2.3.5)

- **CONFIRMED provider-independent** render model (plain strings/SourceRanges;
  Ratatui isolated in `tide-render-ratatui`).
- **CONFIRMED synthetic elements use zero-length point ranges** (borders,
  prefixes, padding claim no editable extent). Exceptions: tab expansion
  duplicates the tab's range; parser fallback assigns whole event range to
  every grapheme when text ≠ source slice.
- **CONFIRMED invariants test-only:** `validate()` length checks exist but are
  called only from tests; production never validates. Stronger battery lives
  in pulldown-crate tests (bounds, boundaries, monotonicity).
- **NOT PRESENT indexed hit-testing:** `position_of_source` linearly scans
  from line 0 (twice in snapped variant); cell→source is O(line). No per-line
  index (§10.5 is Phase 6).
- **⚠️ CONFIRMED guide §3.2 width divergence — still true, worse than stated.**
  Scalar layer consolidated (`tide-text` wraps `unicode-width` 0.2, PUA pinned
  to 1). Grapheme layer diverges three ways: `tide-text` canonicalises on
  `max()` over scalars; `tide-layout` and `tide-hit-test` each carry a
  verbatim **`sum()`** copy; inside `tide-text`, `byte_to_display_col` (sum)
  disagrees with its inverse `display_col_to_byte` (max) for ZWJ/combining
  clusters. Layout/hit-test agree with each other (both sum), so round-trips
  pass while disagreeing with the canonical API — which has **zero**
  production callers outside `tide-text` tests.

## 6. Terminal backend (§2.3.6)

- **NOT PRESENT: any capability model.** No `TerminalCapabilities`, no
  probing, no TERM/COLORTERM reads in platform crates. Guide §4.1/§4.3 is
  entirely greenfield (Phase 4).
- **CONFIRMED present:** raw mode + alternate screen + bracketed paste +
  mouse capture (SGR via crossterm 0.29), event-poll with timeout, restore
  guard (Drop + start rollback + CLI finish-after-stop). Restore sets
  `DefaultUserShape` and shows cursor.
- **NOT PRESENT:** Kitty keyboard enhancement flags, synchronized output,
  OSC 8, OSC 52, Kitty graphics, Sixel, cursor-shape API, focus events
  (dropped by design in `tide-terminal-api` events).
- **CONFIRMED truecolour unconditional:** theme `Rgb` always converts to
  `Color::Rgb`; no depth detection/fallback (256-colour behaviour
  **NOT YET VERIFIED**).
- **NOT PRESENT: panic hook.** Restore-on-panic relies on `Drop` during
  unwind only — runtime behaviour **NOT YET VERIFIED**. No `[profile]`
  section anywhere (all Cargo defaults).

## 7. Explorer, watcher, workspace (§2.3.7)

- **CONFIRMED model structured, projection plain:** `ExplorerFlatEntry`
  model vs app `Vec<String>` sidebar built in `view.rs:36-67`, rendered with
  one whole-line style (TEXT/SELECTION only). **NOT PRESENT:** styled spans,
  dir/active/modified/hover flags, header row, divider, any `EXPLORER_*`
  theme tokens. Nerd Font icons: config-off only, no fallback glyphs.
- **CONFIRMED selection-following window exists** (shared `visible_window`,
  offset derived from selection) — the old "no scroll window" limitation is
  fixed. **NOT PRESENT:** independent `explorer_scroll_offset` (wheel moves
  selection ±1), divider drag-resize (width = term_width/3 clamped 1..=28),
  hover (Move events ignored by app). Click mapping correctly translates
  through the selection-derived window; activation = second click on the
  already-selected row (no timed double-click); sidebar stays open on open.
- **CONFIRMED watcher:** notify adapter watches the **active file's parent,
  non-recursively**; `WatchFilter` machinery exists but bootstrap wires
  accept-all; coalescing is per-iteration drain at the 200 ms poll (no 75 ms
  debounce). Dirty-buffer protection CONFIRMED. CLI refresh is gated on
  `app.path().is_some()` (no refresh for directory/no-file launches) and
  rebuilds from `explorer_tree().root()` (startup root preserved).
- **CONFIRMED workspace persistence now wired end-to-end** (snapshot commit):
  bootstrap loads restored roots non-fatally, startup root moved to front;
  CLI saves on clean exit. **NOT PRESENT:** multi-tree explorer UI
  (`workspace.rs` doc comment says so explicitly; `add_workspace_root` has
  no UI caller). Explorer root policy: explicit dir → itself (empty buffer),
  explicit file → parent, no-arg → cwd regardless of restored doc.

## 8. Dependencies, themes, config (§2.3.8)

- **nucleo 0.5** (defaults; no upstream features to disable): sole consumer
  `tide-search-nucleo` uses only the synchronous `Pattern`/`Matcher` subset;
  pulls `rayon` + `parking_lot` solely for the unused async pool.
  `nucleo-matcher 0.3.1` present transitively. §10.7 switch **NOT APPLIED**
  but code shape already matches it; API equivalence NOT YET VERIFIED.
- **arboard 3** defaults ON → pulls `image 0.25.10` (png-only on Linux) for
  `image-data`, unused (text-only clipboard). `default-features = false`
  switch **NOT APPLIED**; benefit unmeasured.
- **TOML not duplicated:** `toml 1.2.3` (parse/serde) + `toml_edit 0.25`
  (comment-preserving render) share one parser core; no `serde_toml`/`figment`.
- **Terminal:** ratatui 0.30.2 (`default-features=false`, crossterm),
  crossterm 0.29 defaults. syntect 5.3 trimmed; pulldown defaults include
  unused `getopts` CLI dep (removal NOT YET VERIFIED); notify 9, ignore 0.4,
  crop 0.4.3, unicode-segmentation 1.14, unicode-width 0.2 (tide-text only).
- **Release profile: NOT PRESENT** (no `[profile.*]`; defaults apply).
- **Themes:** 31 semantic keys, dark+light parity-tested; `themes/` dir
  empty (no file themes). Vs guide §5.1's 39 proposed tokens: **1/39 present**
  (LINK). Plain underline representable; coloured/styled underline and
  strikethrough attributes **NOT PRESENT** in `tide-theme::Style`.
  Contrast tests **NOT PRESENT**.
- **Config:** 5 keys (`tab_width`, `scroll_off`, `file_icons`, `theme`,
  `log_level`) all wired since snapshot (layered defaults → user → `--config`
  in tide-cli, with tests). `image_mode` **NOT PRESENT**. `log_level` reaches
  the tracing subscriber but there are **zero emit sites** in Tide code.
- **`forbid(unsafe_code)`:** functionally complete via workspace lints (all
  37 manifests), zero unsafe blocks; textual attribute present in 25/37
  crates (missing in markdown/render/terminal/application set).

## 9. Verification gate at `c1e20d2` (integrator-run, §13.1)

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | pass |
| `cargo test --workspace` | **582 passed, 0 failed** |
| `cargo clippy --workspace --all-targets -- -D warnings` | pass |
| `bash scripts/check-dependency-boundaries.sh` | pass |

## 10. Guide-vs-checkout discrepancy register

1. **Esc quits** today (§3) — guide §6.2 mandates never; deliberate Phase 1 change.
2. **Workspace persistence is wired** (§7) — guide §2.1 "library layer" understates; `.sift.toml` corrected in the same commit as this report.
3. **Config layering is wired** (§8) — guide §2.2 "library only" outdated for the 5 existing fields.
4. **Width divergence worse than §3.2 states** (§5) — includes intra-`tide-text` inconsistency.
5. **Inline HTML dropped, not raw** (§4) — §2.2 understates.
6. **Image style does not exist** (§4) — aliased to LINK; §2.2 "metadata/style" overstates.
7. **Session cursor = byte offset snapped**, not grapheme index (§3) — §2.1 weakly accurate.
8. **Explorer window exists** (selection-following, §7) — independent offset still absent; guide silent either way.

No §2.2 gap has been closed since the guide's snapshot; items 2–3 above are
the only baseline movements, both from the pre-guide automation snapshot.

## 11. Phase 0 contract decisions required (exit gate: reviewed + accepted)

No feature implementation until these are agreed (guide §12 Phase 0):

1. **Mode/focus contract** — `EditorMode`/`PaneFocus` types + ownership crate;
   start mode (existing file → Normal; unnamed empty → ?); Esc-never-quit
   change; Tab semantics per mode; click-focus rules; adoption of §6.2 keymap
   (incl. `i/a/I/A/o/O`, Ctrl+D/U, `g/G`, contextual Enter/Space) noting
   printable-keys-never-insert is breaking vs today.
2. **Reveal/cursor contract** — `reveal_active_block` layout option; cursor
   shape API in `tide-terminal-api` (block Normal / bar Insert), hidden when
   overlay/pane owns keys.
3. **Document-model additions** — `QuoteKind` on blockquote (consume
   pulldown `BlockQuoteKind`, verify `[!NOTE]` suppression by test);
   table identity + row (deterministic per parse); block-image and
   details metadata shapes (full HTML subset lands Phase 3, shapes agreed now).
4. **Render-model additions** — composed styles (span carries layered style
   names merged by renderer vs structured attributes); `Span` hyperlink
   destination (for Phase 4 OSC 8); structured sidebar rows
   (spans + dir/active/modified/hover/selected flags); `ImageSlot` sketch.
5. **Buffer-inspection API** — promote cheap accessors into `TextBuffer`
   (trait change, integrator lands first) vs revision-keyed snapshot.
6. **Terminal-capability contract** — `TerminalCapabilities` shape in
   `tide-terminal-api`, detection ownership (adapter vs bootstrap), config
   overrides, fallback policy per guide §4.2. Implementation is Phase 4.
7. **Theme/style contract** — adopt §5.1 token list phased (Phase 2/5);
   strikethrough attribute; underline colour/style fields with graceful
   degradation; contrast-test approach.
8. **Explorer state contract** — `explorer_scroll_offset`, sidebar width
   override + divider drag bounds, hover row; wheel = scroll (not selection).
9. **Grapheme-width semantics** — pick one definition (recommend: single
   `tide-text` grapheme-width based on terminal behaviour for ZWJ/flag/
   combining clusters, with a test battery) and delete layout/hit-test copies;
   fix `byte_to_display_col`/`display_col_to_byte` inverse consistency.
10. **Dependency decisions (measured)** — `nucleo` → `nucleo-matcher`
    migration (drops rayon/parking_lot); arboard `default-features=false`
    (drops image-data chain); release profile (thin LTO, strip,
    codegen-units=1; **no** `panic="abort"` until panic-restore is proven —
    add panic-hook proposal to Phase 6); pulldown `default-features` trim test.
11. **Watcher contract** — recursive explorer-root watch + exclusion filters
    replacing accept-all; remove/adjust `app.path()` refresh gating
    (Phase 5/6, cross-platform tests first).
