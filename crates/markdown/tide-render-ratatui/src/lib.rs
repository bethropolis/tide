//! Draws the Tide render model using Ratatui.
//!
//! This is an output adapter only: it owns no document or layout state. All
//! it does is translate [`tide_render_model::RenderModel`] spans (styled via
//! [`tide_theme::Theme`]) into terminal cells, reserving the last row for a
//! status line supplied by the application.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line as UiLine, Span as UiSpan},
    widgets::Paragraph,
};
use tide_render_model::RenderModel;
use tide_theme::{Style as TideStyle, Theme};
use tide_types::SourceRange;
use unicode_segmentation::UnicodeSegmentation;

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
    out
}

/// Draws `model` into `frame`.
///
/// - `scroll_line` is the first visible model line.
/// - `cursor` is an optional model `(line, column)` in terminal cells.
/// - `status` is drawn on the reserved last row.
pub fn draw(
    frame: &mut Frame,
    model: &RenderModel,
    theme: &Theme,
    scroll_line: usize,
    cursor: Option<(usize, usize)>,
    status: &str,
) {
    draw_with_selection(frame, model, theme, scroll_line, cursor, status, None);
}

/// Like [`draw`], but graphemes whose source range intersects `selection`
/// are drawn reversed (highlighted). `None` (or an empty range) draws no
/// highlight.
pub fn draw_with_selection(
    frame: &mut Frame,
    model: &RenderModel,
    theme: &Theme,
    scroll_line: usize,
    cursor: Option<(usize, usize)>,
    status: &str,
    selection: Option<SourceRange>,
) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let body_height = area.height.saturating_sub(1).max(1);
    let body = Rect {
        height: body_height,
        ..area
    };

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
            let base = ratatui_style(theme.style(&span.style));
            let highlighted = selection.filter(|range| !range.is_empty());
            match highlighted {
                None => spans.push(UiSpan::styled(span.text.clone(), base)),
                Some(range) => {
                    // Split per grapheme so only selected graphemes reverse.
                    for (i, grapheme) in span.text.graphemes(true).enumerate() {
                        let source = span.grapheme_sources.get(i).copied();
                        let selected =
                            source.is_some_and(|s| s.start < range.end && range.start < s.end);
                        let style = if selected {
                            base.add_modifier(Modifier::REVERSED)
                        } else {
                            base
                        };
                        spans.push(UiSpan::styled(grapheme.to_owned(), style));
                    }
                }
            }
        }
        ui_lines.push(UiLine::from(spans));
    }
    frame.render_widget(Paragraph::new(ui_lines), body);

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
        let x = area.x
            + u16::try_from(column)
                .unwrap_or(u16::MAX)
                .min(area.width - 1);
        let y = area.y + u16::try_from(line - scroll_line).unwrap_or(u16::MAX);
        if y < area.y + body_height {
            frame.set_cursor_position(Position { x, y });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use tide_render_model::{Line, RenderModel, Span};
    use tide_types::{Revision, SourceRange};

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
            .draw(|f| draw(f, &model, &Theme::dark(), 0, Some((0, 5)), "saved"))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let text: String = (0..20)
            .map(|x| buffer[(x, 0)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert!(text.contains("Hello"), "row0: {text:?}");
        let status: String = (0..20)
            .map(|x| buffer[(x, 3)].symbol().chars().next().unwrap_or(' '))
            .collect();
        assert!(status.contains("saved"), "status row: {status:?}");
        assert_eq!(buffer[(5, 0)].symbol(), " ");
    }

    #[test]
    fn selection_highlights_graphemes_reversed() {
        let backend = TestBackend::new(20, 4);
        let mut terminal = Terminal::new(backend).expect("terminal");
        let mut model = RenderModel::new(Revision::INITIAL, 20);
        // "héllo": grapheme sources are byte ranges; select "él" (bytes 1..4).
        model.lines = vec![Line::with_spans(vec![Span {
            text: "héllo".to_owned(),
            style: "text".to_owned(),
            grapheme_sources: vec![
                SourceRange { start: 0, end: 1 },
                SourceRange { start: 1, end: 3 },
                SourceRange { start: 3, end: 4 },
                SourceRange { start: 4, end: 5 },
                SourceRange { start: 5, end: 6 },
            ],
        }])];
        let selection = SourceRange { start: 1, end: 4 };
        terminal
            .draw(|f| draw_with_selection(f, &model, &Theme::dark(), 0, None, "", Some(selection)))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let reversed = |x: u16| buffer[(x, 0)].modifier.contains(Modifier::REVERSED);
        assert!(!reversed(0), "h must not be highlighted");
        assert!(reversed(1), "é must be highlighted");
        assert!(reversed(2), "l must be highlighted");
        assert!(!reversed(3), "second l must not be highlighted");
    }
}
