//! Help-overlay drawing. Geometry comes from
//! `tide_render_model::palette_box` — the same values the app pages
//! with — so pixels and the selection window cannot drift.

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line as UiLine, Span as UiSpan},
    widgets::{Block, Borders, Paragraph},
};
use tide_render_model::{HelpData, palette_box};
use tide_text::display_width;
use tide_theme::{Theme, style_name};

use crate::style::to_ratatui;

/// Draws the static keymap help as a centred box over the body: a
/// `Keys` title line plus the `visible_window` row slice, keys in
/// `empty_key` aligned to the widest key, actions in `empty_hint`,
/// and the selected row highlighted via the theme selection style
/// (merged over the key style). Overflow pages (the app owns
/// paging keys); boxes too short for a border are drawn borderless.
pub(crate) fn draw_help(
    frame: &mut Frame,
    area: Rect,
    body_height: u16,
    theme: &Theme,
    help: &HelpData,
) {
    let b = palette_box(
        usize::from(area.width),
        usize::from(body_height),
        help.rows.len(),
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

    let key_style = to_ratatui(theme.style(style_name::EMPTY_KEY));
    let hint_style = to_ratatui(theme.style(style_name::EMPTY_HINT));
    let title_style = to_ratatui(theme.style(style_name::HEADING3));
    let selected_key = to_ratatui(
        theme
            .style(style_name::EMPTY_KEY)
            .overlay(theme.style(style_name::SELECTION)),
    );
    let selected_hint = to_ratatui(
        theme
            .style(style_name::EMPTY_HINT)
            .overlay(theme.style(style_name::SELECTION)),
    );
    let key_width = help
        .rows
        .iter()
        .map(|(key, _)| display_width(key))
        .max()
        .unwrap_or(0);
    let mut lines: Vec<UiLine> = vec![UiLine::from(UiSpan::styled("Keys", title_style))];
    let (start, end) = help.visible_window(b.capacity());
    let clamped_selected = help.clamped_selected();
    for i in start..end {
        let Some((key, action)) = help.rows.get(i) else {
            continue;
        };
        let (k_style, a_style) = if i == clamped_selected {
            (selected_key, selected_hint)
        } else {
            (key_style, hint_style)
        };
        let pad = key_width.saturating_sub(display_width(key));
        lines.push(UiLine::from(vec![
            UiSpan::styled(key.clone(), k_style),
            UiSpan::styled(" ".repeat(pad + 2), a_style),
            UiSpan::styled(action.clone(), a_style),
        ]));
    }

    if b.bordered() {
        let block = Block::default().borders(Borders::ALL);
        frame.render_widget(Paragraph::new(lines).block(block), box_area);
    } else {
        frame.render_widget(Paragraph::new(lines), box_area);
    }
}
