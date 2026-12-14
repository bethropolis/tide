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
/// and the selected row highlighted via the `selection_row`
/// background (merged over the key/hint styles, so their
/// foregrounds are kept). The box border uses `overlay_border`;
/// the box fill is the `surface` base style, patched under the row
/// spans so they keep their own colours. Overflow pages (the app
/// owns paging keys); boxes too short for a border are drawn
/// borderless.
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
            .overlay(theme.style(style_name::SELECTION_ROW)),
    );
    let selected_hint = to_ratatui(
        theme
            .style(style_name::EMPTY_HINT)
            .overlay(theme.style(style_name::SELECTION_ROW)),
    );
    let surface_style = to_ratatui(theme.style(style_name::SURFACE));
    let border_style = to_ratatui(theme.style(style_name::OVERLAY_BORDER));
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
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .style(surface_style);
        frame.render_widget(Paragraph::new(lines).block(block), box_area);
    } else {
        frame.render_widget(Paragraph::new(lines).style(surface_style), box_area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, style::Color};
    use tide_theme::{Attributes, Style};

    /// Distinctive colours per token so a resolution mix-up (border
    /// vs fill vs selected row) cannot pass by coincidence.
    fn theme() -> Theme {
        Theme::dark()
            .with_style(
                style_name::OVERLAY_BORDER,
                Style::new(Some((1, 2, 3)), None, Attributes::empty()),
            )
            .with_style(
                style_name::SURFACE,
                Style::new(None, Some((4, 5, 6)), Attributes::empty()),
            )
            .with_style(
                style_name::SELECTION_ROW,
                Style::new(None, Some((7, 8, 9)), Attributes::empty()),
            )
    }

    #[test]
    fn border_surface_and_selected_row_use_overlay_styles() {
        let theme = theme();
        let help = HelpData {
            rows: vec![
                ("Ctrl+N".to_owned(), "New file".to_owned()),
                ("Ctrl+C".to_owned(), "Quit".to_owned()),
                ("F1".to_owned(), "Help".to_owned()),
            ],
            selected: 1,
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(40, 10)).expect("terminal");
        let area = Rect {
            x: 0,
            y: 0,
            width: 40,
            height: 10,
        };
        terminal
            .draw(|f| draw_help(f, area, 10, &theme, &help))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        // 40 wide, body height 10, 3 rows: palette_box is 24x6 at
        // (8, 2); title on y=3, rows from y=4.
        assert_eq!(
            buffer[(8, 2)].fg,
            Color::Rgb(1, 2, 3),
            "border corner uses overlay_border fg"
        );
        assert_eq!(
            buffer[(30, 3)].bg,
            Color::Rgb(4, 5, 6),
            "empty interior uses surface bg"
        );
        assert_eq!(buffer[(9, 5)].symbol(), "C");
        assert_eq!(
            buffer[(9, 5)].bg,
            Color::Rgb(7, 8, 9),
            "selected row uses selection_row bg"
        );
        assert_eq!(
            buffer[(9, 5)].fg,
            to_ratatui(theme.style(style_name::EMPTY_KEY))
                .fg
                .expect("key style has an fg"),
            "selected row keeps key fg"
        );
        assert_eq!(
            buffer[(9, 4)].bg,
            Color::Rgb(4, 5, 6),
            "unselected row keeps surface bg"
        );
    }
}
