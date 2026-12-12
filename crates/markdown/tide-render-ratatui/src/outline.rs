//! Outline-picker overlay drawing. Geometry comes from
//! `tide_render_model::palette_box` — the same values the app's
//! hit-testing uses — so clicks and pixels cannot drift.

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line as UiLine, Span as UiSpan},
    widgets::{Block, Borders, Paragraph},
};
use tide_render_model::{OutlineData, palette_box};
use tide_theme::{Theme, style_name};

use crate::style::to_ratatui;

/// Draws the document outline picker as a centred box over the body:
/// an `Outline` title line plus the `visible_window` heading slice,
/// indented two cells per level below the first and with the clamped
/// selected heading highlighted via the theme selection style (merged
/// over the base text style). Boxes too short for a border are drawn
/// borderless.
pub(crate) fn draw_outline(
    frame: &mut Frame,
    area: Rect,
    body_height: u16,
    theme: &Theme,
    outline: &OutlineData,
) {
    let b = palette_box(
        usize::from(area.width),
        usize::from(body_height),
        outline.items.len(),
    );
    let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
        u16::try_from(b.x),
        u16::try_from(b.y),
        u16::try_from(b.width),
        u16::try_from(b.height),
    ) else {
        return;
    };
    if width == 0 || height == 0 {
        return;
    }
    let box_area = Rect {
        x: area.x.saturating_add(x),
        y: area.y.saturating_add(y),
        width: width.min(area.width),
        height: height.min(body_height),
    };

    let base = to_ratatui(theme.style(style_name::TEXT));
    let title_style = to_ratatui(theme.style(style_name::HEADING3));
    let selected_style = to_ratatui(
        theme
            .style(style_name::TEXT)
            .overlay(theme.style(style_name::SELECTION)),
    );
    let mut lines: Vec<UiLine> = vec![UiLine::from(UiSpan::styled("Outline", title_style))];
    let (start, end) = outline.visible_window(b.capacity());
    let clamped_selected = outline.clamped_selected();
    for i in start..end {
        let Some(item) = outline.items.get(i) else {
            continue;
        };
        let indent = "  ".repeat(usize::from(item.level.saturating_sub(1)));
        let style = if i == clamped_selected {
            selected_style
        } else {
            base
        };
        lines.push(UiLine::from(UiSpan::styled(
            format!("{indent}{}", item.label),
            style,
        )));
    }

    if b.bordered() {
        let block = Block::default().borders(Borders::ALL);
        frame.render_widget(Paragraph::new(lines).block(block), box_area);
    } else {
        frame.render_widget(Paragraph::new(lines), box_area);
    }
}
