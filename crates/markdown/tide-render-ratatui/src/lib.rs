//! Draws the Tide render model using Ratatui.
//!
//! This is an output adapter only: it owns no document or layout state. All
//! it does is translate [`tide_render_model::RenderModel`] spans (styled via
//! [`tide_theme::Theme`]) into terminal cells, reserving the last row for a
//! status line supplied by the application.
//!
//! Selection highlighting is layout's job: spans intersecting the
//! selection already carry the `"selection"` style (which the theme
//! defines as reversed) by the time they reach this adapter.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line as UiLine, Span as UiSpan},
    widgets::{Block, Borders, Paragraph},
};
use tide_render_model::{OverlayData, RenderModel};
use tide_theme::{Style as TideStyle, Theme};

fn ratatui_style(style: TideStyle) -> Style {
    let mut out = Style::default();
    if let Some((r, g, b)) = style.foreground {
        out = out.fg(ratatui::style::Color::Rgb(r, g, b));
    }
    if style.bold {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.italic {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.dim {
        out = out.add_modifier(Modifier::DIM);
    }
    if style.underline {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    if style.reversed {
        out = out.add_modifier(Modifier::REVERSED);
    }
    out
}

/// Draws `model` into `frame`.
///
/// - `scroll_line` is the first visible model line.
/// - `cursor` is an optional model `(line, column)` in terminal cells.
/// - `status` is drawn on the reserved last row.
/// - `overlay` carries the optional explorer sidebar (drawn in a left
///   column, shifting the body right) and fuzzy palette (drawn as a
///   centered box over the body).
pub fn draw(
    frame: &mut Frame,
    model: &RenderModel,
    theme: &Theme,
    scroll_line: usize,
    cursor: Option<(usize, usize)>,
    status: &str,
    overlay: &OverlayData,
) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let body_height = area.height.saturating_sub(1).max(1);

    // Sidebar: left column of 28 cells, capped at a third of the width
    // so the body always keeps the majority of the row.
    let sidebar_width = if overlay.sidebar.is_empty() {
        0
    } else {
        let third = area.width / 3;
        let wanted = third.clamp(1, 28);
        wanted.min(area.width.saturating_sub(1).max(1))
    };

    let body = Rect {
        x: area.x + sidebar_width,
        width: area.width.saturating_sub(sidebar_width),
        height: body_height,
        ..area
    };

    if sidebar_width > 0 {
        let sidebar_area = Rect {
            width: sidebar_width,
            height: body_height,
            ..area
        };
        let base = ratatui_style(theme.style("text"));
        let lines: Vec<UiLine> = overlay
            .sidebar
            .iter()
            .enumerate()
            .take(body_height as usize)
            .map(|(i, text)| {
                let style = if i == overlay.sidebar_selected {
                    base.add_modifier(Modifier::REVERSED)
                } else {
                    base
                };
                UiLine::from(UiSpan::styled(text.clone(), style))
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), sidebar_area);
    }

    let mut ui_lines: Vec<UiLine> = Vec::with_capacity(body_height as usize);
    for row in 0..body_height as usize {
        let Some(line) = model.lines.get(scroll_line + row) else {
            break;
        };
        let mut spans: Vec<UiSpan> = Vec::new();
        for span in &line.spans {
            if span.text.is_empty() {
                continue;
            }
            spans.push(UiSpan::styled(
                span.text.clone(),
                ratatui_style(theme.style(&span.style)),
            ));
        }
        ui_lines.push(UiLine::from(spans));
    }
    frame.render_widget(Paragraph::new(ui_lines), body);

    if let Some(palette) = &overlay.palette {
        draw_palette(frame, area, body_height, theme, palette);
    }

    if area.height > 1 {
        let status_area = Rect {
            y: area.y + area.height - 1,
            height: 1,
            ..area
        };
        let status_style = ratatui_style(theme.style("statusbar"));
        frame.render_widget(
            Paragraph::new(status.to_owned()).style(status_style),
            status_area,
        );
    }

    if let Some((line, column)) = cursor
        && line >= scroll_line
        && line < scroll_line + body_height as usize
    {
        let x = body.x
            + u16::try_from(column)
                .unwrap_or(u16::MAX)
                .min(body.width.saturating_sub(1));
        let y = area.y + u16::try_from(line - scroll_line).unwrap_or(u16::MAX);
        if y < area.y + body_height {
            frame.set_cursor_position(Position { x, y });
        }
    }
}

/// Draws the fuzzy palette as a centered box (~60% of the width, ~40% of
/// the body height) with a `> query` prompt line and the item list.
fn draw_palette(
    frame: &mut Frame,
    area: Rect,
    body_height: u16,
    theme: &Theme,
    palette: &tide_render_model::PaletteData,
) {
    let width = ((u32::from(area.width) * 60) / 100).max(1);
    // ~40% of the body height, grown when needed to fit the prompt,
    // items, and borders (never exceeding the body).
    let needed = u32::try_from(palette.items.len() + 3).unwrap_or(u32::MAX);
    let height = ((u32::from(body_height) * 40) / 100).max(needed).max(1);
    let width = u16::try_from(width).unwrap_or(area.width).min(area.width);
    let height = u16::try_from(height)
        .unwrap_or(body_height)
        .min(body_height);
    let x = area.x + (area.width.saturating_sub(width) / 2);
    let y = area.y + (body_height.saturating_sub(height) / 2);
    let box_area = Rect {
        x,
        y,
        width,
        height,
    };

    let base = ratatui_style(theme.style("text"));
    let mut lines: Vec<UiLine> = vec![UiLine::from(UiSpan::styled(
        format!("> {}", palette.query),
        base,
    ))];
    // Inner height minus the prompt line bounds the visible items; the
    // window honours `scroll_offset` while guaranteeing the selected
    // item is drawn.
    let capacity = usize::from(height.saturating_sub(3));
    let (start, end) = palette.visible_window(capacity);
    for i in start..end {
        let Some(item) = palette.items.get(i) else {
            continue;
        };
        let style = if i == palette.selected {
            base.add_modifier(Modifier::REVERSED)
        } else {
            base
        };
        lines.push(UiLine::from(UiSpan::styled(item.clone(), style)));
    }

    let block = Block::default().borders(Borders::ALL);
    frame.render_widget(Paragraph::new(lines).block(block), box_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use tide_render_model::{Line, PaletteData, RenderModel, Span};
    use tide_types::{Revision, SourceRange};

    fn row_text(buffer: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
            .collect()
    }

    #[test]
    fn draws_spans_and_status() {
        let backend = TestBackend::new(20, 4);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 20);
        model.lines = vec![
            Line::with_spans(vec![Span {
                text: "Hello".to_owned(),
                style: "heading1".to_owned(),
                grapheme_sources: (0..5).map(SourceRange::point).collect(),
            }]),
            Line::new(),
        ];
        terminal
            .draw(|f| {
                draw(
                    f,
                    &model,
                    &Theme::dark(),
                    0,
                    Some((0, 5)),
                    "saved",
                    &OverlayData::default(),
                )
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let text = row_text(&buffer, 0, 20);
        assert!(text.contains("Hello"), "row0: {text:?}");
        let status = row_text(&buffer, 3, 20);
        assert!(status.contains("saved"), "status row: {status:?}");
        assert_eq!(buffer[(5, 0)].symbol(), " ");
    }

    #[test]
    fn selection_style_maps_to_reversed() {
        // Layout splits selected graphemes into "selection" spans; the
        // theme defines that style as reversed, and the adapter must map
        // `reversed` onto Modifier::REVERSED.
        let backend = TestBackend::new(20, 4);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 20);
        model.lines = vec![Line::with_spans(vec![
            Span {
                text: "h".to_owned(),
                style: "text".to_owned(),
                grapheme_sources: vec![SourceRange { start: 0, end: 1 }],
            },
            Span {
                text: "él".to_owned(),
                style: "selection".to_owned(),
                grapheme_sources: vec![
                    SourceRange { start: 1, end: 3 },
                    SourceRange { start: 3, end: 4 },
                ],
            },
            Span {
                text: "lo".to_owned(),
                style: "text".to_owned(),
                grapheme_sources: vec![
                    SourceRange { start: 4, end: 5 },
                    SourceRange { start: 5, end: 6 },
                ],
            },
        ])];
        terminal
            .draw(|f| {
                draw(
                    f,
                    &model,
                    &Theme::dark(),
                    0,
                    None,
                    "",
                    &OverlayData::default(),
                )
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let reversed = |x: u16| buffer[(x, 0)].modifier.contains(Modifier::REVERSED);
        assert!(!reversed(0), "h must not be highlighted");
        assert!(reversed(1), "é must be highlighted");
        assert!(reversed(2), "l must be highlighted");
        assert!(!reversed(3), "second l must not be highlighted");
    }

    #[test]
    fn sidebar_shifts_body_and_reverses_selected() {
        let backend = TestBackend::new(60, 4);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 60);
        model.lines = vec![Line::with_spans(vec![Span {
            text: "BODY".to_owned(),
            style: "text".to_owned(),
            grapheme_sources: (0..4).map(SourceRange::point).collect(),
        }])];
        let overlay = OverlayData {
            sidebar: vec!["a.md".to_owned(), "b.md".to_owned()],
            sidebar_selected: 1,
            palette: None,
        };
        terminal
            .draw(|f| draw(f, &model, &Theme::dark(), 0, None, "", &overlay))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let row0 = row_text(&buffer, 0, 60);
        assert!(row0.contains("a.md"), "sidebar row0: {row0:?}");
        assert!(row0.contains("BODY"), "body row0: {row0:?}");
        // Body is shifted right of the sidebar's left column.
        let body_x = row0.find("BODY").expect("body present");
        assert!(body_x >= 10, "body must be shifted right: {row0:?}");
        let row1 = row_text(&buffer, 1, 60);
        assert!(row1.contains("b.md"), "sidebar row1: {row1:?}");
        assert!(
            buffer[(0, 1)].modifier.contains(Modifier::REVERSED),
            "selected sidebar row must be reversed"
        );
        assert!(
            !buffer[(0, 0)].modifier.contains(Modifier::REVERSED),
            "unselected sidebar row must not be reversed"
        );
    }

    #[test]
    fn palette_draws_prompt_items_and_reverses_selected() {
        let backend = TestBackend::new(40, 10);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            sidebar: Vec::new(),
            sidebar_selected: 0,
            palette: Some(PaletteData {
                query: "alp".to_owned(),
                items: vec!["alpha.md".to_owned(), "beta.md".to_owned()],
                selected: 1,
                scroll_offset: 0,
            }),
        };
        terminal
            .draw(|f| draw(f, &model, &Theme::dark(), 0, None, "", &overlay))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let all: String = (0..10u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("> alp"), "prompt missing:\n{all}");
        assert!(all.contains("alpha.md"), "item missing:\n{all}");
        assert!(all.contains("beta.md"), "item missing:\n{all}");
        // Selected item ("beta.md", second item line inside the box) is
        // reversed; find its row by scanning for the text.
        let mut selected_reversed = false;
        let mut unselected_reversed = false;
        for y in 0..10u16 {
            let row = row_text(&buffer, y, 40);
            if let Some(x) = row.find("beta.md") {
                selected_reversed = buffer[(u16::try_from(x).unwrap_or(0), y)]
                    .modifier
                    .contains(Modifier::REVERSED);
            }
            if let Some(x) = row.find("alpha.md") {
                unselected_reversed = buffer[(u16::try_from(x).unwrap_or(0), y)]
                    .modifier
                    .contains(Modifier::REVERSED);
            }
        }
        assert!(selected_reversed, "selected palette item must be reversed");
        assert!(
            !unselected_reversed,
            "unselected palette item must not be reversed"
        );
    }

    #[test]
    fn palette_box_rows_at_40x10_match_app_hit_geometry() {
        // `tide-app` hit-tests palette clicks against this same box:
        // at 40x10 (body height 9) with 3 items the box is 24x6 at
        // (8, 1) — border row 1, prompt row 2, items on rows 3..=5,
        // bottom border row 6. Pin the rows here so renderer and
        // hit-testing cannot drift apart.
        let backend = TestBackend::new(40, 10);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            sidebar: Vec::new(),
            sidebar_selected: 0,
            palette: Some(PaletteData {
                query: String::new(),
                items: vec![
                    "alpha.md".to_owned(),
                    "beta.md".to_owned(),
                    "gamma.md".to_owned(),
                ],
                selected: 1,
                scroll_offset: 0,
            }),
        };
        terminal
            .draw(|f| draw(f, &model, &Theme::dark(), 0, None, "", &overlay))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        assert!(
            row_text(&buffer, 1, 40).contains('┌'),
            "top border on row 1: {}",
            row_text(&buffer, 1, 40)
        );
        assert!(
            row_text(&buffer, 2, 40).contains("> "),
            "prompt on row 2: {}",
            row_text(&buffer, 2, 40)
        );
        assert!(row_text(&buffer, 3, 40).contains("alpha.md"));
        assert!(row_text(&buffer, 4, 40).contains("beta.md"));
        assert!(row_text(&buffer, 5, 40).contains("gamma.md"));
        assert!(
            row_text(&buffer, 6, 40).contains('└'),
            "bottom border on row 6: {}",
            row_text(&buffer, 6, 40)
        );
        // Box left edge at column 8 (24 wide, centred in 40).
        assert_eq!(buffer[(8, 3)].symbol(), "│");
        assert!(!row_text(&buffer, 3, 8).contains("alpha.md"));
    }

    #[test]
    fn palette_draws_windowed_slice_around_selected() {
        let backend = TestBackend::new(40, 10);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            sidebar: Vec::new(),
            sidebar_selected: 0,
            palette: Some(PaletteData {
                query: String::new(),
                items: (0..10).map(|i| format!("item-{i}.md")).collect(),
                selected: 9,
                scroll_offset: 0,
            }),
        };
        terminal
            .draw(|f| draw(f, &model, &Theme::dark(), 0, None, "", &overlay))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let all: String = (0..10u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        // The window slid so the selected last item is visible, even
        // though `scroll_offset` still points at the first item.
        assert!(all.contains("item-9.md"), "selected item missing:\n{all}");
        assert!(
            !all.contains("item-0.md"),
            "first item must scroll off:\n{all}"
        );
        assert!(
            all.contains("item-8.md"),
            "neighbouring item missing:\n{all}"
        );
    }

    #[test]
    fn tiny_terminal_widths_do_not_panic_with_sidebar_and_palette() {
        // Sidebar width clamp at 1..=3 cells: the sidebar takes at
        // most width-1 (or 1 cell at width 1), the palette box clamps
        // to the area, and drawing must simply complete.
        for width in 1_u16..=3 {
            for height in 1_u16..=3 {
                let backend = TestBackend::new(width, height);
                let mut terminal = Terminal::new(backend).expect("terminal");
                let mut model = RenderModel::new(Revision::INITIAL, usize::from(width));
                model.lines = vec![Line::with_spans(vec![Span {
                    text: "BODY".to_owned(),
                    style: "text".to_owned(),
                    grapheme_sources: (0..4)
                        .map(|i| SourceRange {
                            start: i,
                            end: i + 1,
                        })
                        .collect(),
                }])];
                let overlay = OverlayData {
                    sidebar: vec!["a.md".to_owned(), "b.md".to_owned()],
                    sidebar_selected: 1,
                    palette: Some(PaletteData {
                        query: "a".to_owned(),
                        items: (0..5).map(|i| format!("item-{i}.md")).collect(),
                        selected: 4,
                        scroll_offset: 3,
                    }),
                };
                terminal
                    .draw(|f| draw(f, &model, &Theme::dark(), 0, Some((0, 0)), "st", &overlay))
                    .unwrap_or_else(|e| panic!("{width}x{height} draw failed: {e}"));
            }
        }
    }

    #[test]
    fn tiny_width_sidebar_leaves_body_visible_at_width_3() {
        // At width 3 the sidebar clamps to a single cell (a third of
        // the width), leaving the remaining columns for the body.
        let backend = TestBackend::new(3, 2);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 3);
        model.lines = vec![Line::with_spans(vec![Span {
            text: "BO".to_owned(),
            style: "text".to_owned(),
            grapheme_sources: (0..2)
                .map(|i| SourceRange {
                    start: i,
                    end: i + 1,
                })
                .collect(),
        }])];
        let overlay = OverlayData {
            sidebar: vec!["a.md".to_owned()],
            sidebar_selected: 0,
            palette: None,
        };
        terminal
            .draw(|f| draw(f, &model, &Theme::dark(), 0, None, "", &overlay))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let row0 = row_text(&buffer, 0, 3);
        assert!(
            row0.contains("BO"),
            "body must survive the 1-cell sidebar: {row0:?}"
        );
    }

    #[test]
    fn single_row_terminal_draws_body_without_status_row() {
        // Height 1: the status row is skipped entirely and the body
        // occupies the only row.
        let backend = TestBackend::new(10, 1);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 10);
        model.lines = vec![Line::with_spans(vec![Span {
            text: "Hello".to_owned(),
            style: "text".to_owned(),
            grapheme_sources: (0..5)
                .map(|i| SourceRange {
                    start: i,
                    end: i + 1,
                })
                .collect(),
        }])];
        terminal
            .draw(|f| {
                draw(
                    f,
                    &model,
                    &Theme::dark(),
                    0,
                    None,
                    "saved",
                    &OverlayData::default(),
                )
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let row0 = row_text(&buffer, 0, 10);
        assert!(row0.contains("Hello"), "row0: {row0:?}");
        assert!(
            !row0.contains("saved"),
            "status must not overwrite the body: {row0:?}"
        );
    }

    #[test]
    fn scroll_past_end_and_huge_cursor_column_do_not_panic() {
        let backend = TestBackend::new(20, 4);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 20);
        model.lines = vec![Line::with_spans(vec![Span {
            text: "Hello".to_owned(),
            style: "text".to_owned(),
            grapheme_sources: (0..5)
                .map(|i| SourceRange {
                    start: i,
                    end: i + 1,
                })
                .collect(),
        }])];
        // Scroll far past the model: nothing drawn, no panic.
        terminal
            .draw(|f| {
                draw(
                    f,
                    &model,
                    &Theme::dark(),
                    999,
                    None,
                    "",
                    &OverlayData::default(),
                )
            })
            .expect("draw scrolled past end");
        let buffer = terminal.backend().buffer().clone();
        assert_eq!(row_text(&buffer, 0, 20).trim(), "", "no lines past the end");
        // Cursor column far past the body width clamps into the body.
        terminal
            .draw(|f| {
                draw(
                    f,
                    &model,
                    &Theme::dark(),
                    0,
                    Some((0, 9999)),
                    "",
                    &OverlayData::default(),
                )
            })
            .expect("draw with huge cursor column");
        let buffer = terminal.backend().buffer().clone();
        assert!(row_text(&buffer, 0, 20).contains("Hello"));
    }

    #[test]
    fn all_style_attributes_map_to_ratatui_modifiers() {
        let theme = Theme::dark().with_style(
            "allattrs",
            TideStyle {
                foreground: Some((10, 20, 30)),
                bold: true,
                italic: true,
                dim: true,
                underline: true,
                reversed: true,
            },
        );
        let backend = TestBackend::new(10, 3);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 10);
        model.lines = vec![Line::with_spans(vec![Span {
            text: "A".to_owned(),
            style: "allattrs".to_owned(),
            grapheme_sources: vec![SourceRange { start: 0, end: 1 }],
        }])];
        terminal
            .draw(|f| draw(f, &model, &theme, 0, None, "", &OverlayData::default()))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let modifier = buffer[(0, 0)].modifier;
        for expected in [
            Modifier::BOLD,
            Modifier::ITALIC,
            Modifier::DIM,
            Modifier::UNDERLINED,
            Modifier::REVERSED,
        ] {
            assert!(
                modifier.contains(expected),
                "missing {expected:?} in {modifier:?}"
            );
        }
        assert_eq!(
            buffer[(0, 0)].fg,
            ratatui::style::Color::Rgb(10, 20, 30),
            "foreground must map through as RGB"
        );
    }
}
