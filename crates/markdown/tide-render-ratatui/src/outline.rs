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
/// selected heading highlighted via the `selection_row` background
/// (merged over the base text style, so its foreground is kept). The
/// box border uses `overlay_border`; the box fill is the `surface`
/// base style, patched under the heading spans so they keep their
/// own colours. Boxes too short for a border are drawn borderless.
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
            .overlay(theme.style(style_name::SELECTION_ROW)),
    );
    let surface_style = to_ratatui(theme.style(style_name::SURFACE));
    let border_style = to_ratatui(theme.style(style_name::OVERLAY_BORDER));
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
    use tide_render_model::OutlineItem;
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
        let outline = OutlineData {
            items: vec![
                OutlineItem {
                    label: "Heading".to_owned(),
                    level: 1,
                },
                OutlineItem {
                    label: "Sub".to_owned(),
                    level: 2,
                },
            ],
            selected: 0,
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
            .draw(|f| draw_outline(f, area, 10, &theme, &outline))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        // 40x10 with 2 items: palette_box is 24x5 at (8, 2); title on
        // y=3, first heading on y=4.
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
        assert_eq!(buffer[(9, 4)].symbol(), "H");
        assert_eq!(
            buffer[(9, 4)].bg,
            Color::Rgb(7, 8, 9),
            "selected row uses selection_row bg"
        );
        assert_eq!(
            buffer[(9, 4)].fg,
            to_ratatui(theme.style(style_name::TEXT))
                .fg
                .expect("text style has an fg"),
            "selected row keeps text fg"
        );
        assert_eq!(
            buffer[(9, 5)].bg,
            Color::Rgb(4, 5, 6),
            "unselected row keeps surface bg"
        );
    }
}
