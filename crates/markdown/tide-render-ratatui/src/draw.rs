//! Frame drawing: body, sidebar, palette hook, status row, cursor.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    text::{Line as UiLine, Span as UiSpan},
    widgets::Paragraph,
};
use tide_render_model::{OverlayData, RenderModel, Span, sidebar_width, visible_window};
use tide_theme::{Style, Theme, style_name};

use crate::palette::draw_palette;
use crate::style::to_ratatui;

/// Per-frame drawing inputs other than the model/theme. Replaces the
/// former 7-positional-parameter `draw` signature; adding a field
/// later is not a signature change.
#[derive(Debug, Clone, Copy)]
pub struct FrameParams<'a> {
    /// First visible model line.
    pub scroll_line: usize,
    /// Optional model `(line, column)` cursor, in terminal cells.
    pub cursor: Option<(usize, usize)>,
    /// Status text for the reserved last row.
    pub status: &'a str,
    /// Sidebar/palette overlay state.
    pub overlay: &'a OverlayData,
}

/// Draws `model` into `frame` (see crate docs). Degenerate frames
/// (0 cells, 1 row/column, scroll past the end, cursor off-screen)
/// draw what fits and never panic.
pub fn draw(frame: &mut Frame, model: &RenderModel, theme: &Theme, params: &FrameParams<'_>) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    // Last row is the status line — except on a 1-row frame, where
    // the body takes the only row and the status is skipped.
    let body_height = area.height.saturating_sub(1).max(1);
    let overlay = params.overlay;

    let sidebar_w = sidebar_width(usize::from(area.width), !overlay.sidebar.is_empty());
    let sidebar_w = u16::try_from(sidebar_w).unwrap_or(0);
    let body = Rect {
        x: area.x.saturating_add(sidebar_w),
        width: area.width.saturating_sub(sidebar_w),
        height: body_height,
        ..area
    };

    if sidebar_w > 0 {
        let sidebar_area = Rect {
            width: sidebar_w,
            height: body_height,
            ..area
        };
        // Window so the selected row is always drawn (formerly only
        // the first `body_height` rows were drawn, hiding a deep
        // selection below the fold).
        let selected = overlay
            .sidebar_selected
            .min(overlay.sidebar.len().saturating_sub(1));
        let (start, end) =
            visible_window(overlay.sidebar.len(), selected, 0, usize::from(body_height));
        let lines = sidebar_lines(overlay, start, end, theme, selected);
        frame.render_widget(Paragraph::new(lines), sidebar_area);
    }

    let mut ui_lines: Vec<UiLine> = Vec::with_capacity(body_height as usize);
    // skip/take (not `scroll_line + row` indexing): no overflow or
    // out-of-bounds possibility for any scroll_line, incl. usize::MAX.
    for line in model
        .lines
        .iter()
        .skip(params.scroll_line)
        .take(usize::from(body_height))
    {
        let mut spans: Vec<UiSpan> = Vec::new();
        for span in &line.spans {
            if span.text.is_empty() {
                continue;
            }
            spans.push(UiSpan::styled(
                span.text.clone(),
                to_ratatui(span_style(theme, span)),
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
        let status_style = to_ratatui(theme.style(style_name::STATUS_BAR));
        frame.render_widget(
            Paragraph::new(params.status.to_owned()).style(status_style),
            status_area,
        );
    }

    if let Some((line, column)) = params.cursor
        && body.width > 0
        && let Some(row) = line.checked_sub(params.scroll_line)
        && row < usize::from(body_height)
    {
        let x = body.x.saturating_add(
            u16::try_from(column)
                .unwrap_or(u16::MAX)
                .min(body.width - 1),
        );
        let y = area
            .y
            .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        if y < area.y.saturating_add(body_height) && x < area.x.saturating_add(area.width) {
            frame.set_cursor_position(Position { x, y });
        }
    }
}

/// Resolves a model span's composed styles, weakest to strongest
/// (`styles[0]` is weakest; otherwise `style == styles.last()`).
/// An empty `styles` falls back to the single `style` field.
/// Folding via [`Style::overlay`] unions attributes and lets later
/// foreground/background win when set. Layout currently emits
/// `styles == ["selection"]` for selected runs, so those fold to
/// exactly the selection style — the previous look, unchanged.
fn span_style(theme: &Theme, span: &Span) -> Style {
    let mut styles = span.styles.iter();
    let Some(first) = styles.next() else {
        return theme.style(&span.style);
    };
    styles.fold(theme.style(first), |acc, next| {
        acc.overlay(theme.style(next))
    })
}

fn sidebar_lines(
    overlay: &OverlayData,
    start: usize,
    end: usize,
    theme: &Theme,
    selected: usize,
) -> Vec<UiLine<'static>> {
    (start..end)
        .filter_map(|i| overlay.sidebar.get(i).map(|row| (i, row)))
        .map(|(i, row)| {
            let selection = theme.style(style_name::SELECTION);
            let spans: Vec<UiSpan<'static>> = row
                .segments
                .iter()
                .map(|(text, style_name)| {
                    let mut style = theme.style(style_name);
                    if i == selected {
                        style = style.overlay(selection);
                    }
                    UiSpan::styled(text.clone(), to_ratatui(style))
                })
                .collect();
            UiLine::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use tide_render_model::{Line, PaletteData, SidebarRow, Span};
    use tide_theme::Theme;
    use tide_types::{ByteOffset, Revision, SourceRange};

    fn params<'a>(overlay: &'a OverlayData) -> FrameParams<'a> {
        FrameParams {
            scroll_line: 0,
            cursor: None,
            status: "",
            overlay,
        }
    }

    fn row_text(buffer: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buffer[(x, y)].symbol().chars().next().unwrap_or(' '))
            .collect()
    }

    fn draw_with(
        backend: TestBackend,
        model: &RenderModel,
        theme: &Theme,
        params: &FrameParams<'_>,
    ) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| draw(f, model, theme, params))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    fn model_with(lines: Vec<Line>, width: usize) -> RenderModel {
        let mut m = RenderModel::new(Revision::INITIAL, width);
        m.lines = lines;
        m
    }

    fn span(text: &str, style: &str) -> Span {
        Span::with_sources(
            text,
            style,
            (0..text.chars().count())
                .map(|i| SourceRange::point(ByteOffset(i)))
                .collect(),
        )
    }

    #[test]
    fn draws_spans_and_status() {
        let model = model_with(
            vec![
                Line::with_spans(vec![span("Hello", "heading1")]),
                Line::new(),
            ],
            20,
        );
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.cursor = Some((0, 5));
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        assert!(row_text(&buffer, 0, 20).contains("Hello"));
        assert!(row_text(&buffer, 3, 20).contains("saved"));
    }

    #[test]
    fn selection_style_maps_to_explicit_background() {
        // Layout turns selected graphemes into "selection" spans; the
        // theme now defines that as fg-on-bg (no REVERSED anywhere).
        let model = model_with(
            vec![Line::with_spans(vec![
                span("h", "text"),
                Span::with_sources(
                    "él",
                    "selection",
                    vec![
                        SourceRange {
                            start: ByteOffset(1),
                            end: ByteOffset(3),
                        },
                        SourceRange {
                            start: ByteOffset(3),
                            end: ByteOffset(4),
                        },
                    ],
                ),
                span("lo", "text"),
            ])],
            20,
        );
        let overlay = OverlayData::default();
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let sel_bg = Theme::dark().style(style_name::SELECTION).background;
        assert_eq!(
            buffer[(1, 0)].bg,
            ratatui::style::Color::Rgb(
                sel_bg.expect("bg").0,
                sel_bg.expect("bg").1,
                sel_bg.expect("bg").2
            )
        );
        assert_eq!(buffer[(2, 0)].bg, buffer[(1, 0)].bg);
        assert_ne!(buffer[(0, 0)].bg, buffer[(1, 0)].bg);
        assert!(
            !buffer[(1, 0)]
                .modifier
                .contains(ratatui::style::Modifier::REVERSED)
        );
    }

    #[test]
    fn composed_styles_fold_weakest_to_strongest() {
        use ratatui::style::{Color, Modifier};
        use tide_theme::{Attributes, Style};

        // Built-in `emphasis`/`strong` share a foreground, so give
        // emphasis a distinct one: the cell fg then proves the
        // strongest (last) style wins, not just that both applied.
        let theme = Theme::dark()
            .with_style(
                style_name::EMPHASIS,
                Style::fg((1, 2, 3)).with_attributes(Attributes::ITALIC),
            )
            .with_style(
                style_name::STRONG,
                Style::fg((4, 5, 6)).with_attributes(Attributes::BOLD),
            );
        let mut composed = span("hi", style_name::STRONG);
        composed.styles = vec![
            style_name::EMPHASIS.to_owned(),
            style_name::STRONG.to_owned(),
        ];
        let model = model_with(vec![Line::with_spans(vec![composed])], 20);
        let overlay = OverlayData::default();
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &params(&overlay));
        assert_eq!(buffer[(0, 0)].symbol(), "h");
        assert_eq!(buffer[(1, 0)].symbol(), "i");
        for x in 0..2_u16 {
            let cell = &buffer[(x, 0)];
            assert!(
                cell.modifier.contains(Modifier::BOLD | Modifier::ITALIC),
                "cell {x} modifier {:?} must union BOLD+ITALIC",
                cell.modifier
            );
            assert_eq!(cell.fg, Color::Rgb(4, 5, 6));
        }
    }

    #[test]
    fn empty_styles_falls_back_to_style_field() {
        use ratatui::style::{Color, Modifier};

        let mut fallback = span("hi", style_name::STRONG);
        fallback.styles = Vec::new();
        let model = model_with(vec![Line::with_spans(vec![fallback])], 20);
        let overlay = OverlayData::default();
        let theme = Theme::dark();
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &params(&overlay));
        assert_eq!(buffer[(0, 0)].symbol(), "h");
        let strong_fg = theme
            .style(style_name::STRONG)
            .foreground
            .expect("strong fg");
        let cell = &buffer[(0, 0)];
        assert!(cell.modifier.contains(Modifier::BOLD));
        assert!(!cell.modifier.contains(Modifier::ITALIC));
        assert_eq!(cell.fg, Color::Rgb(strong_fg.0, strong_fg.1, strong_fg.2));
    }

    #[test]
    fn sidebar_shifts_body_windows_to_selection_and_highlights_it() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md"), SidebarRow::plain("b.md")],
            sidebar_selected: 1,
            palette: None,
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row0 = row_text(&buffer, 0, 60);
        assert!(row0.contains("a.md") && row0.contains("BODY"), "{row0:?}");
        assert!(row0.find("BODY").expect("body") >= 10, "{row0:?}");
        // Selected sidebar row carries the selection background.
        let sel_bg = Theme::dark()
            .style(style_name::SELECTION)
            .background
            .expect("bg");
        assert_eq!(
            buffer[(0, 1)].bg,
            ratatui::style::Color::Rgb(sel_bg.0, sel_bg.1, sel_bg.2)
        );
        assert_ne!(buffer[(0, 0)].bg, buffer[(0, 1)].bg);

        // Deep selection: 20 rows, height 4 (body 3) — selected row
        // must be in the drawn window (windowed, not first-rows-only).
        let deep = OverlayData {
            sidebar: (0..20)
                .map(|i| SidebarRow::plain(format!("row-{i:02}.md")))
                .collect(),
            sidebar_selected: 15,
            palette: None,
        };
        let buffer = draw_with(
            TestBackend::new(40, 4),
            &model,
            &Theme::dark(),
            &params(&deep),
        );
        let all: String = (0..4u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.contains("row-15.md"),
            "selected sidebar row missing:\n{all}"
        );
    }

    #[test]
    fn palette_draws_prompt_items_and_highlights_clamped_selection() {
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            sidebar: Vec::new(),
            sidebar_selected: 0,
            palette: Some(PaletteData {
                query: "alp".to_owned(),
                items: vec!["alpha.md".to_owned(), "beta.md".to_owned()],
                // Out-of-range selection: window clamps to last item
                // and highlighting must follow the clamp.
                selected: 99,
                scroll_offset: 0,
            }),
        };
        let buffer = draw_with(
            TestBackend::new(40, 10),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all: String = (0..10u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.contains("> alp") && all.contains("alpha.md") && all.contains("beta.md"),
            "\n{all}"
        );
        let sel_bg = Theme::dark()
            .style(style_name::SELECTION)
            .background
            .expect("bg");
        let mut beta_selected = false;
        for y in 0..10u16 {
            if let Some(x) = row_text(&buffer, y, 40).find("beta.md") {
                beta_selected = buffer[(u16::try_from(x).unwrap_or(0), y)].bg
                    == ratatui::style::Color::Rgb(sel_bg.0, sel_bg.1, sel_bg.2);
            }
        }
        assert!(beta_selected, "clamped selected item must be highlighted");
    }

    #[test]
    fn palette_box_rows_at_40x10_match_shared_geometry() {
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
        let buffer = draw_with(
            TestBackend::new(40, 10),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert!(row_text(&buffer, 1, 40).contains('┌'));
        assert!(row_text(&buffer, 2, 40).contains("> "));
        assert!(row_text(&buffer, 3, 40).contains("alpha.md"));
        assert!(row_text(&buffer, 4, 40).contains("beta.md"));
        assert!(row_text(&buffer, 5, 40).contains("gamma.md"));
        assert!(row_text(&buffer, 6, 40).contains('└'));
        assert_eq!(buffer[(8, 3)].symbol(), "│");
    }

    #[test]
    fn tiny_terminals_and_extreme_scroll_do_not_panic() {
        for width in 1_u16..=3 {
            for height in 1_u16..=3 {
                let model = model_with(
                    vec![Line::with_spans(vec![span("BODY", "text")])],
                    usize::from(width),
                );
                let overlay = OverlayData {
                    sidebar: vec![SidebarRow::plain("a.md"), SidebarRow::plain("b.md")],
                    sidebar_selected: 1,
                    palette: Some(PaletteData {
                        query: "a".to_owned(),
                        items: (0..5).map(|i| format!("item-{i}.md")).collect(),
                        selected: 4,
                        scroll_offset: 3,
                    }),
                };
                let mut p = params(&overlay);
                p.cursor = Some((0, 0));
                p.status = "st";
                let _ = draw_with(TestBackend::new(width, height), &model, &Theme::dark(), &p);
            }
        }
        // Width 1: sidebar yields the only cell to the body.
        let model = model_with(vec![Line::with_spans(vec![span("B", "text")])], 1);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md")],
            sidebar_selected: 0,
            palette: None,
        };
        let buffer = draw_with(
            TestBackend::new(1, 2),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 0, 1), "B");
        // scroll_line = usize::MAX would overflow `scroll + row`.
        let model = model_with(vec![Line::with_spans(vec![span("Hello", "text")])], 20);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.scroll_line = usize::MAX;
        p.cursor = Some((0, 9999));
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        assert_eq!(row_text(&buffer, 0, 20).trim(), "");
    }

    #[test]
    fn single_row_terminal_draws_body_without_status_row() {
        let model = model_with(vec![Line::with_spans(vec![span("Hello", "text")])], 10);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(10, 1), &model, &Theme::dark(), &p);
        let row0 = row_text(&buffer, 0, 10);
        assert!(
            row0.contains("Hello") && !row0.contains("saved"),
            "{row0:?}"
        );
    }
}
