# Visual refresh — "Soft Ink / Purple"

Status: PLAN APPROVED (decisions below). Executor: OpenCode with parallel subagents. Rollback point: tag `pre-visual-refresh` = commit `0a5b301`
(`git reset --hard pre-visual-refresh` or `git revert` a phase commit).
Source brief: ChatGPT "Soft Ink / Purple" brief (dark-first, violet accent,
document is the hero, no new chrome).

## A. Architecture inspection (verified paths)

| Concern | Where |
|---|---|
| Semantic style names (~74 + syntax) | `crates/markdown/tide-theme/src/style_name.rs` |
| Palette struct + `build()` mapping palette -> every style name | `crates/markdown/tide-theme/src/theme.rs` (`Palette`, `build`, `Theme::dark/light`, `is_light`) |
| `Style` / attrs | `crates/markdown/tide-theme/src/style.rs` |
| Theme selection from config | `tide-bootstrap::theme_for_config` (`light` -> light; else dark) |
| Markdown decoration (quote bar, code border/lang, table borders, alerts, details) | `crates/markdown/tide-layout/src/lib.rs` (emits spans tagged with style names, e.g. `"table_border"`) |
| Span -> ratatui style, body, sidebar, status row, find/newfile prompt, empty state, scrollbars, dividers, images | `crates/markdown/tide-render-ratatui/src/draw.rs` (`draw`, `span_style`, `sidebar_lines`, `draw_sidebar_divider`, `draw_empty_state`, `newfile_prompt_line`) |
| Palette / outline / help overlays | `.../tide-render-ratatui/src/{palette,outline,help}.rs` (box = `Block::default().borders(Borders::ALL)`, no border style set) |
| Style conversion | `.../tide-render-ratatui/src/style.rs` |

Key facts:
- Current theme is already Catppuccin-Mocha-like (text `#CDD6F4`, purple `#CBA6F7`, base assumed `#1E1E2E`). The brief is an evolution, not a rewrite.
- **The renderer paints NO background of its own** (cells reset to terminal default). `image_backdrop` only *approximates* the terminal bg (dark `(30,30,46)`, light white) and drives `Theme::is_light()` plus contrast tests. So brief colours for "main/secondary/sidebar background" cannot take effect via theme data alone.
- Accent roles today are **blue** (H1/H2, list marker, link, mode_normal, explorer dir, pane_border_active, empty title/key). Purple is used only for keyword, inline code, quote bar, footnote, image, active file.
- Dark/light share one `Palette` struct, so both stay name-parity by construction (test `dark_light_name_parity_and_heading_names`). Contrast tests (4.5:1 text floor) use the base colours.

## B. Gap analysis

Already good / leave alone: grapheme + cell-width handling, image pixel/card drawing, scrollbars logic, link_runs, find/newfile prompt behaviour, help content, all key/mouse handling, `Theme` API shape, icon colours.

Colour-only gaps (theme-only):
- Headings: H1/H2 both blue-bold, H3 green, H4 green, H5/H6 yellow -> brief wants purple ladder (H1 strong purple bold, H2 purple, H3 lighter purple, H4 text bold, H5 secondary bold, H6 muted).
- Link, list_marker, mode_normal, pane_border_active, explorer_dir, empty_title/key: blue -> purple accent `#B4A0F5`.
- Borders (`code_border`, `table_border`, `details_border`, `pane_border`): muted -> dedicated border colour `#45435F`.
- Selection: currently blue bg + dark fg (loud) -> `#393053` bg + text fg.
- code_bg `(49,50,68)` -> `#242236`; explorer hover/selected -> subtle purple bg.
- Task checked: muted-but-readable (currently green); unchecked: purple accent.
- Light theme: whole palette -> brief light values (`#7956C7` accent, etc.).
- Syntax tokens: tone saturation down, keep >=4.5:1.

Needs render-adapter changes:
- No painted surfaces: sidebar bg (`#181825`), statusbar bg, overlay box bg, editor bg. Needs `bg` painting in `draw.rs` sidebar/status/overlays (and optional full-body bg).
- Overlay boxes have unstyled borders -> apply `pane_border`/new `overlay_border` style; selected row uses selection/accent bg.
- Status line: single `STATUS_BAR` style; brief wants separate styling for filename / `[+]` (accent) / mode / position (muted) / transient messages (semantic colours). Needs new style names + span splitting in status construction (status text is built in `tide-app` view/`draw.rs`; confirm exact site before editing).
- Quote bar/left border exists (`QUOTE_BAR`); verify glyph and italic-muted body.

Layout changes: none required. Do NOT touch `tide-layout` geometry (4k-line lib, windowing, hit-test depend on it). Nested-list marker differentiation (bullet glyph per depth) and code-block line numbers / lang label are layout-emitted: treat as optional Phase 6, only if layout already emits depth/line-number spans; otherwise defer.

## C. Classification

| Change | Class |
|---|---|
| New palette (dark + light), heading ladder, accent swap, borders, selection, code bg, tasks, syntax tone | theme-only |
| New style names: `surface`, `surface_alt`/`sidebar_bg`, `overlay_border`, `status_file`, `status_modified`, `status_position`, `status_msg_{ok,warn,err}`, `selection_row`, badge pills | theme-only (add to `style_name.rs` + `build`; parity + count in `entries: [..; 74]` array must be bumped) |
| Paint sidebar/status/overlay backgrounds; style overlay borders; status line segmentation | render-adapter |
| Optional editor-wide background paint | render-adapter, behind config (see D phase 5) |
| Per-depth list markers, code line numbers | layout (optional, deferred) |

## D. Phases (each independently committable + revertable)

Every phase ends with: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `bash scripts/check-dependency-boundaries.sh`. One commit per phase. Do not commit/push unless told.

**Phase 1 — Dark palette (theme-only).**
Files: `tide-theme/src/theme.rs` (+ `Palette` fields: add `accent`, `accent2`, `border`, `secondary`, `sidebar_bg`; keep existing), tests in same file.
Change: remap per section B colour gaps using brief dark values; headings ladder; selection `#393053`/text; code_bg `#242236`; keep `image_backdrop` `(30,30,46)`.
Result: purple-accented Markdown on the user's existing terminal bg; zero renderer change.
Risks: contrast tests (muted `#6C7086` fails 4.5:1 -> keep lightened muted ~`(140,145,170)` or adjust test floor deliberately and document), `tide-layout` tests that assert style names (unchanged names -> safe), snapshot-ish tests in `tide-render-ratatui` asserting colours.
Tests: `cargo test -p tide-theme -p tide-render-ratatui -p tide-layout`.

**Phase 2 — Light palette (theme-only).**
Files: `theme.rs`. Brief light values; set `image_backdrop` `#FAF9FC` so `is_light()` stays true (luminance check) and contrast tests use it.
Risks: 4.5:1 floor on `#9690A3` muted (fails vs `#FAF9FC`; darken to ~`#7A748A`), warning `#94651C` ok.
Tests: theme contrast tests, `is_light` test.

**Phase 3 — New semantic names (theme-only data).**
Files: `style_name.rs`, `theme.rs` (`entries` array size, parity test), keep `tide-syntax-api` parity test green.
Add names listed in section C; initially map to existing look so nothing changes visually until Phase 4 consumes them.

**Phase 4 — Render-adapter polish.**
Files: `tide-render-ratatui/src/{draw,palette,outline,help}.rs` (+ `style.rs` if needed).
Changes: (a) overlay borders use `overlay_border` style + box bg; selected row accent bg; (b) sidebar background + hover/selected-row purple bg, quiet root footer (muted); (c) status line split into styled spans: filename (text), `[+]` (accent), mode (`mode_normal`/`mode_insert`), position (muted), transient message (semantic colour); keep ONE row; (d) find bar/newfile prompt use accent for query.
Constraints: do not alter geometry helpers (`body_rect`, palette box rows tests at 40x10 must still pass), width via existing truncate helpers, never panic on 1-row/tiny frames (existing tests).
Tests: `cargo test -p tide-render-ratatui`; add tests asserting style names/colours of status segments.

**Phase 5 — CUT.** Painted editor background is out of scope (user decision 2026-12-13): Tide keeps using the terminal's own background; `image_backdrop` stays the approximation. No config key, no body bg painting. (Sidebar/status/overlay surface fills in Phase 4 remain, they are local fills, not a global paint.)

**Phase 6 — Layout niceties (APPROVED).**
Findings: `tide-layout/src/lib.rs` already emits a sourceless `line_number` gutter for plain-text/code files (~L866-940) and has a list-bullet progression test (`list_bullet_progression_and_ordered_prefixes`, ~L3389). So this phase is mostly styling + verification, not new geometry.
Files: `tide-layout/src/lib.rs` (only if a gap is found), theme names `line_number`, `list_marker`, `code_lang`.
Do: (a) confirm nested-list markers differ per depth and restyle via theme (muted purple ladder); (b) confirm fenced code blocks in Markdown show a muted language label (`code_lang`) and, if line numbers are wanted there, add them as sourceless spans with `"line_number"` style following the existing gutter pattern; (c) NO change to source-range mapping: new spans must have empty `grapheme_sources` so hit-test/cursor mapping, windowed layout and `tide-hit-test` stay correct.
Risks: width/wrapping math, windowed-layout height estimates (`height.rs`), hit-test column offsets, 4k-line `lib.rs` tests. Run `cargo test -p tide-layout -p tide-hit-test -p tide-app`.
Gate: if (b) line numbers in fenced blocks require touching height/windowing code, STOP and report instead of forcing it.

**Phase 7 — Docs.** Update `tide-theme/README.md`, `README.md` theme section; mention light/dark in config docs.

## E. Acceptance criteria
- Dark: headings H1..H6 visibly stepped; accent consistently purple; no blue accent left except syntax `function`/info alerts.
- Light: ~~all text tokens >= 4.5:1 on `image_backdrop`; `Theme::is_light()` true~~ **MOOT — Phase 2 cancelled 2026-12-14 (dark-only, §H below). There is no `Theme::light()`; `theme = "light"` falls back to dark. `Theme::is_light()` remains only as generic machinery for custom themes.**
- Tables/code blocks/quotes render with the new border/bg styles at 80 and 40 cols; no layout test changes.
- Explorer: subtle bg, purple selected row, collapsed by default unchanged, icons toggle still works.
- Status line: still exactly one row; `[+]` accent.
- All 5 overlays share border + selection style.
- Narrow terminals (<= 20 cols, 1-row) and CJK/emoji cases: existing degenerate-size and wide-grapheme tests pass unchanged.
- Whole workspace: fmt, clippy `-D warnings`, tests (1416 baseline, 0 failed), boundary script, all green. No new dependencies.
- No key/mouse behaviour changes; no `tide-layout` geometry changes.

## Open decisions for the user
(all resolved)
1. Painted editor background: OUT (Phase 5 cut).
2. Contrast: match the brief (`#6C7086` muted). Relax the 4.5:1 floor ONLY for the muted/decorative tokens (muted, comment, line_number, explorer_guide, rule, borders); body text, headings, links, status and selection keep 4.5:1. Do this as its own commit ("theme: brief muted colour + relaxed muted floor") so it can be reverted alone if it looks bad.
3. Phase 6 layout niceties: IN.

## F. Parallel execution plan (OpenCode subagents)
Work is split so agents touch DISJOINT files; run Wave 1 in parallel, then integrate, then Wave 2.

Wave 1 (parallel, independent files):
- Agent A — `tide-theme/src/theme.rs`: Phase 1 + 2 (dark + light palettes, contrast-test adjustments per decision 2). Owns the `Palette` struct.
- Agent B — `tide-theme/src/style_name.rs`: Phase 3 new names ONLY (constants + doc comments). Must land before Agent A/C use them, so A defines mapping for them after merge (see integration).
- Agent C — `tide-render-ratatui/src/{palette,outline,help}.rs`: overlay borders/selected row (Phase 4a), coded against the new names from B (agree on exact names first, listed in section C).
- Agent D — `tide-layout` audit (read-only first): Phase 6 findings report (what exists for bullets/code-lang/line numbers) — no edits until A–C merge.
- Agent E — docs: `tide-theme/README.md`, `README.md` (Phase 7), drafted last.

Integration step (single agent, sequential): merge B -> A (wire new names into `build`, bump `entries` array length, parity tests) -> C.

Wave 2 (parallel after integration):
- Agent F — `tide-render-ratatui/src/draw.rs`: sidebar bg/hover/selected row, status-line segmentation, find/newfile accent (Phase 4b-d).
- Agent G — `tide-layout` Phase 6 edits (only if D found gaps), tests in layout/hit-test.
- Agent H — verification: runs the full command set, renders kitchen-sink in dark and light, writes a before/after note.

Rules: shared file `theme.rs` has ONE owner at a time; agents must not run `cargo fmt` over files they don't own; each agent runs `cargo test -p <its crates>` and the final integrator runs the full workspace gate. No commits/push unless told.

## G. Wave-2 verification note (2026-12-13, Worker H)

> **Superseded in part 2026-12-14:** the light-theme PASS claims,
> light render row, and 1456-test count below predate the dark-only
> decision (§H). Dark-side findings, the Phase 5 cut, and the §G
> deferrals remain valid; current claimed count is `bridge.md` §7
> (1455, uncommitted tree).

Verification only — no source fixes in this lane, no commit/push.
Baseline figures in §E/bridge (1416) are superseded; actuals below
are measured on the landed Waves 1–2 tree (uncommitted).

### Gate (actuals, `mise exec -- cargo …`)

| Step | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0, no diffs |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0 |
| `cargo test --workspace` | exit 0 — 1456 passed, 0 failed, 0 ignored, 82 suites; no failure names to report |
| `bash scripts/check-dependency-boundaries.sh` | exit 0 — "Dependency boundaries passed." |
| `bash scripts/check-workspace.sh` | exit 0 — cross-checks identically: 1456 passed, 0 failed, 82 suites |

### Render check (dark/light, release binary)

Method: `cargo build --release -p tide-cli` (exit 0). Prescribed
`scripts/bench/first-frame.py` run for dark (temp `XDG_CONFIG_HOME`,
cwd `$HOME`, absolute binary path): 713 ms / 6061 B, then 10 ms /
6091 B, 23 ms / 6091 B. That script discards its capture buffer
(timing/bytes only), so sequence counts come from an equivalent
inline PTY capture (same fork + 40×140 winsize + `TERM=xterm-256color`
+ Ctrl+Q quit, plus `COLORTERM=truecolor`), saving raw frame bytes
and counting true-colour sequences. Launch state: directory cwd with
files, empty unnamed buffer (empty-state title/keys + explorer
visible). Light config: `$XDG_CONFIG_HOME/tide/config.toml` with
`theme = "light"` in a temp XDG dir (first attempt; no fallback needed).

| Frame | Bytes | Dark accent fg `38;2;180;160;245` | Light accent fg `38;2;121;86;199` | Dark sidebar bg `48;2;24;24;37` | Light sidebar bg `48;2;243;240;248` |
|---|---|---|---|---|---|
| Dark, temp workdir | 5092 | 7 | 0 | 45 | 0 |
| Light, temp workdir | 5209 | 0 | 7 | 0 | 45 |
| Dark, `$HOME` (matches prescribed first-frame 6091 B) | 6091 | 21 | 0 | 71 | 0 |

Verdict: PASS both themes — frames are sane KB-sized (not the 355 B
bogus shape), each theme's accent/sidebar sequences are present and
the other theme's are absent. No missing-accent finding.

### §E acceptance checklist

- Dark headings/accent, blue exceptions — PASS with note. Evidence:
  `soft_ink_purple_palette_remap` (theme.rs:980) asserts the H1–H6
  ladder, accent roles (link/markers/mode/pane/explorer/empty/task),
  and blue surviving only for syntax `function`/info alert; recorded
  nuance: the pre-existing Markdown file-icon colour also stays blue
  (theme.rs palette comment). Render: dark accent counts above.
- Light contrast + `is_light()` — PASS. Evidence:
  `text_tokens_meet_wcag_aa_contrast_on_effective_background`
  (theme.rs:1085; strict tokens ≥4.5:1 both themes, light muted
  asserted ≥4.5:1, borders relaxed as hairlines) and
  `builtin_themes_classify_by_name_and_luminance` (theme.rs:917).
- Tables/code/quotes at 80/40 cols — PASS with note. Evidence:
  tide-layout tests pass in the gate (incl. fenced-card test at
  width 40 and indented card at width 20, lib.rs:3471/3539; table
  test at width 80). Note: Phase 6 (approved after §E was written)
  adds sourceless gutter spans inside code cards — geometry tests
  pass unchanged; the gutter is new span content, not new geometry
  (asserted sourceless at lib.rs:3482).
- Explorer — PASS. Evidence: `sidebar_selected_row_uses_selection_row_and_sidebar_fill`
  (draw.rs:1541), `hover_bg` field both themes (theme.rs:296/357),
  sidebar-bg sequence counts above, file-icon toggle tests in
  tide-app suite (gate), collapsed-by-default tests unchanged.
- Status line one row, `[+]` accent — PASS. Evidence: segmentation
  in draw.rs (filename→`status_file`, `[+]`→`status_modified`,
  position→`status_position`, draw.rs:505/584/1314) with
  `status_modified` = accent bold (theme.rs:121); draw tests pass.
- Five overlays share border + selection — PASS for the boxed
  overlays, with note. Evidence: palette/outline/help tests assert
  `overlay_border` corners + `selection_row` selected rows
  (palette.rs:164/175, outline.rs:151/162, help.rs:161/172).
  Find/newfile are prompt bars, not boxes: they take the accent
  query via `empty_key` (draw.rs:1454/1503 tests).
- Narrow (≤20 cols, 1-row) + CJK/emoji — PASS. Evidence: degenerate
  and wide-grapheme tests pass unchanged in the full gate
  (tide-text/tide-layout/tide-render-ratatui suites).
- Workspace green, no new deps — PASS. Gate table above; boundary
  script pass; pre-verification `git diff --name-only` listed no
  Cargo manifests.
- No key/mouse or layout-geometry changes — PASS with note.
  Evidence: diff name-only contains no tide-app/tide-cli/tide-hit-test
  files; layout changes are Phase-6 sourceless spans only
  (rendered.rs depth markers, source_lines/lib gutter), with
  hit-test/layout suites green.

### Phase completion summary

P1/P2/P3/P4a/P4b–d/P6/P7 done. P5 CUT confirmed: grep over `crates/`
for `editor_background|body_background|background_paint|paint_background|global_bg`
returns only the pre-existing test name
`is_light_thresholds_on_editor_background_luminance` (theme.rs:951);
no global-bg config key exists (the only `*_background` config key
is the pre-existing, unrelated `editor.svg_background`), and
theme.rs:414 records that the renderer paints no editor background.

### Deferred (carried forward, not decided here)

- Structured status severity plumbing touchpoints (from F report):
  `status_msg_ok/warn/err` tokens are mapped and draw segmentation
  parses the status text in-draw; plumbing a structured severity
  through remains future work at the touchpoints F recorded.
- `surface` == `sidebar_bg`: both style names share the single
  `sidebar_bg` palette field this wave (theme.rs:138–145) until a
  dedicated surface field is justified.
- Root-footer-is-header decision note (from F): carried forward as
  recorded by F; not re-decided in this verification lane.

### Docs reconciled in this lane

`tide-theme/README.md` (landed light/dark hexes, heading ladders,
list-marker ladder, fenced-code line numbers, shared
surface/sidebar field, overlay_border=border, hover_bg tints,
light-muted contrast note), root `README.md` theme bullet (palette
anchors), and this note. Files edited by Worker H: exactly those
three; all other tree dirtiness pre-existed Waves 1–2.

## H. Decision log (2026-12-14)
- **Dark-only.** No light theme, by user decision. Phase 2 (light palette) is CANCELLED, not deferred. `Theme::light()` removal, `theme_for_config` always returning dark, and `theme = "light"` falling back to dark are ACCEPTED as intended behaviour.
- Leftovers (harmless, optional cleanup later): `Theme::is_light` / `ColorScheme::Light` are unreachable from config; a `theme = "light"` config gives no warning.
