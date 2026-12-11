# Phase 0 Contract Proposals — 2026-12-11

Status: **PROPOSED** (integrator draft from `baseline-audit.md` §11; owner
acceptance required before shared contracts land — guide §12 Phase 0 exit
gate). Decided by owner 2026-12-11: empty unnamed buffer starts in **Insert**
mode; grapheme-width semantics chosen by test battery (§9 below).

## 1. Mode / focus (Phase 1; types land in Phase 0)

Current: no mode/focus state; custody is sidebar-visibility-driven
(`baseline-audit.md` §3).

Proposed (owned by `tide-app`, public):

```rust
pub enum EditorMode { Normal, Insert }
pub enum PaneFocus { Document, Explorer }
```

- `App` gains `mode: EditorMode`, `focus: PaneFocus` (orthogonal; palette /
  find overlays remain separate state, §6.1).
- Starting mode: bound file (existing, restored, or named path) → `Normal`;
  **empty unnamed buffer (`path() == None`) → `Insert`** (owner decision).
- Keymap adoption (§6.2) with these reconciliations vs today:
  - **Esc never quits** (breaking change from `input.rs:94`): Insert+Esc →
    Normal; Normal+Esc → clear selection / dismiss find / close overlay.
    Ctrl+Q remains the quit key; tide-cli docs updated.
  - Tab: Normal → switch pane focus; Insert → insert `\t`. BackTab likewise.
  - Explorer-focused (Normal): arrows/hjkl/Page keys navigate, Enter/Space
    activate, Esc → focus Document (does not close), Ctrl+E toggles (close →
    focus Document). Printable non-navigation keys while explorer-focused:
    **open question** — proposal: ignored (status hint), never edits buffer.
  - Click document → focus Document + place cursor (mode unchanged);
    click explorer → focus Explorer. Hiding explorer while focused → focus
    Document.
  - Contextual Enter/Space in Normal: task toggle → details fold → link
    follow → else enter Insert on current block.
- Printable keys in Normal never insert (breaking vs current behaviour;
  covered by §6.4 tests).

## 2. Reveal / cursor (Phases 1–2; option lands Phase 0)

- `LayoutOptions` gains `reveal_active_block: bool`. App sets it from mode:
  Insert → true (active block source-revealed), Normal → false (all rendered).
  The existing `cursor: Option<usize>` layout parameter is retained.
- Cursor shape: `tide-terminal-api` gains
  `pub enum TerminalCursorShape { Block, Bar, Underline, Hidden }` and
  `Terminal::set_cursor_shape(shape)` (default-method via a no-op for
  adapters). Crossterm adapter maps Block/Bar to `SetCursorStyle::Steady*`;
  restore already resets to `DefaultUserShape`. App/renderer requests:
  Normal+Document → Block, Insert+Document → Bar, explorer-focused or
  palette-open → Hidden (document cursor), with Ratatui cursor position
  suppressed in the Hidden case. Capability gating is Phase 4
  (`cursor_style` in §6); shapes degrade to default cursor when unsupported.

## 3. Document model (Phase 0 types; features Phase 2–3)

In `tide-document`:

- `QuoteKind { Plain, Note, Tip, Important, Warning, Caution }`;
  `BlockKind::BlockQuote { level, kind: QuoteKind }`. Pulldown adapter maps
  `BlockQuoteKind` (present because `ENABLE_GFM` is on) instead of discarding
  it; a fixture test must lock whether `[!NOTE]` marker text is suppressed
  upstream or must be stripped adapter-side.
- Table identity: `TableCellInfo { header, align, column, table_id: u32,
  row: u32 }` where `table_id` is the table's ordinal within one parse
  (deterministic, **non-persistent** — layout grouping only; this kills the
  adjacency-merge hazard in `baseline-audit.md` §4).
- Block image / details / HTML inline kinds: **shapes sketched, fields land
  with their phases** (§7.5/§8) to avoid speculative API: block image as
  `BlockKind::ImageBlock` carrying destination/title with alt text from the
  inline span and the span's exact `SourceRange`; details grouping metadata
  carrying a parse-local `details_id` + nesting depth. Escalate to full
  contracts at Phase 3/4 entry.

## 4. Render model (Phase 0 types; composition Phase 2)

In `tide-render-model`:

- `Span { text, styles: Vec<String>, destination: Option<String>,
  grapheme_sources }` — replaces single `style: String`. Styles are ordered
  weakest→strongest; `tide-render-ratatui` folds them with
  `tide_theme::Style::overlay` (attribute union exists today). Layout emits
  **all** matching inline kinds per grapheme (no first-match); precedence
  conflicts are resolved by documented ordering (task marker suppression
  remains an exception). `destination` carries the hyperlink URL for the
  Phase 4 OSC 8 adapter pass; the app (not the renderer) owns activation.
- Structured sidebar rows:
  `SidebarRow { segments: Vec<(String /*text*/, String /*style*/)> ,
  is_dir: bool, is_active: bool, is_modified: bool }` in the overlay model,
  replacing `Vec<String>`. Directory/active/modified styling comes from
  theme tokens (§7); hover/selected remain view-layer overlays.
- `ImageSlot` (Phase 4 sketch, no fields land now):
  `{ source: SourceRange, destination: String, alt: String,
  visual_rows: u16, cols: (u16, u16) }` — no image bytes / protocol IDs in
  the render model, per guide §5.3.

## 5. Buffer inspection API (Phase 0 trait change; Phase 6 uses)

Add to `tide-buffer-api::TextBuffer` with **default implementations** over
the existing snapshot methods (non-breaking for other implementors):

```rust
fn line_count(&self) -> usize;
fn line_range(&self, line: usize) -> Option<SourceRange>;
fn line_col_at(&self, at: ByteOffset) -> (usize /*line*/, usize /*grapheme col*/);
fn grapheme_before(&self, at: ByteOffset) -> Option<ByteOffset>;
fn grapheme_after(&self, at: ByteOffset) -> Option<ByteOffset>;
fn slice_around(&self, at: ByteOffset, radius: usize) -> SourceRange; // bytes, clamped
```

`CropBuffer` overrides with rope-native implementations (line helpers exist
as inherent methods today). App hot paths (cursor move/delete/line-col)
migrate in Phase 6; behaviour must be identical — §6.4 grapheme tests are
the regression net.

## 6. Terminal capabilities (Phase 0 shape; detection Phase 4)

In `tide-terminal-api` (pure data, no provider types):

```rust
pub enum Support { Yes, No, Unknown }
pub struct TerminalCapabilities {
    pub true_color: Support, pub styled_underlines: Support,
    pub synchronized_output: Support, pub kitty_keyboard: Support,
    pub cursor_style: Support, pub osc8_hyperlinks: Support,
    pub osc52_clipboard: Support, pub kitty_graphics: Support,
    pub sixel: Support, pub mouse_sgr: Support,
    pub focus_events: Support, pub bracketed_paste: Support,
    pub unicode_width_profile: UnicodeWidthProfile,
}
```

Detection is adapter-owned (crossterm crate: env hints TERM/COLORTERM/
TERM_PROGRAM as hints only + bounded-timeout protocol queries, malformed/
timeout → `Unknown`), cached once per session, injected by `tide-bootstrap`.
Config overrides land with Phase 4 (`[terminal]` table proposal).
Fallback policy: guide §4.2 table adopted as-is.

## 7. Theme / style tokens (phased landing)

Adopt guide §5.1 token list, landed per phase: Phase 1 `MODE_NORMAL`,
`MODE_INSERT`; Phase 2 `EMPHASIS`, `STRONG`, `STRIKETHROUGH`, `INLINE_CODE`,
`IMAGE`, `QUOTE_BAR`, `ALERT_*`, `CODE_BORDER`, `CODE_BG`, `CODE_LANG`,
`TABLE_BORDER`; Phase 3 `DETAILS_*`, `KBD`; Phase 5 `PANE_BORDER*`,
`EXPLORER_*`, `ICON_*`; Phase 7 `SEARCH_*`. Style additions now:
`Attributes::STRIKETHROUGH` bit; `Style.underline_color: Option<Rgb>` and
`Style.underline_style: UnderlineStyle { Plain, Curly, Dotted, Dashed,
Double }` with renderer degradation (plain underline if unsupported).
Contrast: WCAG-ratio test helper in `tide-theme` tests over every token's
fg against its effective bg (theme bg when `None`), threshold 4.5:1 text
tokens / 3:1 decorative.

## 8. Explorer state (Phase 5; fields land Phase 0)

App-owned: `explorer_scroll_offset: usize`, `sidebar_width: Option<u16>`
(None = current formula width/3 clamped 1..=28), `explorer_hover:
Option<usize>`. Wheel over explorer adjusts **offset only** (selection
unchanged — behaviour change from today); keyboard navigation ensures the
selection is visible by adjusting offset; click hit-test translates through
offset; offsets clamp on refresh/resize/collapse. Divider drag targets the
1-cell boundary column beside the sidebar; clamp proposal: min 8, max
60% of terminal width. Width override is session-volatile (no persistence,
per guide §9.4 deferral).

## 9. Grapheme-width semantics (owner decision: battery decides)

Acceptance battery in `tide-text` tests before any migration: ZWJ sequence
(family emoji → 2 cells), regional-indicator flag pair (→ 2), emoji +
skin-tone modifier (→ 2), combining sequence e+U+0301 (→ 1), wide CJK
(→ 2), Nerd Font PUA (→ 1, existing pin). Candidate definitions evaluated
against the battery: current `max()`-over-scalars, current `sum()` copies,
and `unicode-width` string width applied to the grapheme cluster. Winner
becomes the single `tide_text::grapheme_display_width`; layout/hit-test
copies deleted; `byte_to_display_col` redefined as sum of grapheme widths
so it is the true inverse of `display_col_to_byte`.

## 10. Dependency decisions (measured, worktree experiments)

Phase 0 slices (integrator reviews numbers before root manifest changes):

1. `nucleo` → `nucleo-matcher` in `tide-search-nucleo` (code already uses
   only the sync subset); expect `rayon` + `parking_lot` to leave the tree.
2. `arboard` with `default-features = false` (text-only use); expect the
   `image`/`moxcms`/`png` chain to leave the tree.
3. Release profile: `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`
   — measured for size/build-time. **No `panic = "abort"`** until a panic
   hook + restore-under-panic test exists (Phase 6 proposal).
4. pulldown-cmark `default-features = false` feasibility (drop `getopts`;
   confirm parser-only use needs no default features).

## 11. Watcher contract (Phases 5–6)

Watch target becomes the explorer root (recursive) instead of the active
file's parent; `WatchFilter` instantiated with `.git`/`target`/
`node_modules` exclusions; CLI drain gains the ~75 ms debounce and runs
regardless of bound-file state (removing the `app.path()` gating);
dirty-buffer protection and coalescer semantics unchanged. Cross-platform
rename/delete/atomic-save tests required before default enablement.

## Acceptance

Owner acceptance of §§1–11 (with the §1 explorer-focused-printables open
question resolved) closes Phase 0. The integrator then lands the shared
contract changes (§§2–6, §9 winner) as dedicated commits; crate agents pick
up phase work against merged contracts only.
