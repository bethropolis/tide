# Chrome polish: full-width footer, narrower margins, compact help

Source: user screenshots, 2026-12-17.

## 1. Full-width, padded footer
- [x] `crates/markdown/tide-render-model/src/lib.rs`: `status_rows` = `1 + pane_top(rows)` for rows > 1 (blank row above the text). Check `body_rows` cannot underflow; fix the doc comment.
- [x] `crates/markdown/tide-render-ratatui/src/draw.rs` (`draw_with_images`):
  - footer `x: area.x`, `width: area.width` (starts at column 0, under the sidebar);
  - render `Clear` before the footer `Block` (a styled Block does not erase symbols);
  - `sidebar_area` height stops at `body.bottom()`;
  - `draw_sidebar_divider` gets `body.bottom() - area.y`, not `area.height`; fix its doc comment;
  - keep the 2-column text inset; text row stays `status_area.y + top`.
- [x] Short terminals (< 20 rows): footer stays 1 row, full width.
- [x] `tide-app/src/mouse.rs`: no logic change expected (rows >= `body_rows()` are already ignored); verify.
- [x] Tests: `tall_frame_insets_the_panes_and_footer` (draw.rs ~2020, expects body bottom 22 and a divider in the footer), the 60x4 divider test (draw.rs ~2475), `tall_terminal_mouse_coordinates_account_for_pane_and_footer_padding` (tests.rs ~3938).

## 2. Narrower document margins
- [x] `crates/application/tide-app/src/view.rs` `set_document_padding`, wide branch (`!plain_text && width > 96`): replace the 92-column centred measure with `pad = ((width - 92) / 2).clamp(2, 8)`, `left_padding = right_padding = pad`.
- [x] Update the doc comment, any test pinning the old padding, and any README that states the 92-column measure.
- Effect: at about 178 columns each side goes from about 43 blank columns to 8; lines get correspondingly longer.

## 3. Compact, centred help
- [x] `tide-render-model/src/overlay.rs`: add `help_box(terminal_width, body_height, row_count, content_width) -> PaletteBox`, export it from `lib.rs`.
  - width = `content_width + 6` (2 border, 2 padding each side), clamped to the terminal width;
  - height = `row_count + 3`, clamped to `body_height`;
  - x, y centred. Leave `palette_box` unchanged.
  - Callers compute `content_width` = max key width + 2 + max action width with `tide_text::display_width` (`tide-render-model` has no `tide-text` dependency; do not add one).
- [x] Switch BOTH callers: `tide-render-ratatui/src/help.rs` and `tide-app/src/help.rs` `help_visible_rows`.
- [x] `help.rs` (render): add `pane_top` to the box y (currently one row high on tall terminals); indent title and rows by 2 columns, keeping the selected-row fill full width.
- [x] `tide-app/src/help.rs` `HELP_ROWS`, shorten:
  - Ctrl+C: `Copy; quit if no selection (2× if unsaved)`
  - i a I A o O: `Enter Insert (Normal)`
  - Enter: `Fold details / open link (Normal)`
  - p: `Image preview / source (Normal)`
  - b: `Dynamic badges on/off (workspace)`
  - Esc: `Normal mode; deselect; close overlay`
- [x] Update `border_surface_and_selected_row_use_overlay_styles` geometry; add `help_box` tests (normal, narrow, zero size).

## Out of scope
- Palette and outline geometry (they share the same one-row y offset; fix separately).
- Terminal window padding around Tide (a terminal setting).
