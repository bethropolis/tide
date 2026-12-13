//! Fuzzy-palette overlay drawing. Geometry comes from
//! `tide_render_model::palette_box` — the same values the app's
//! hit-testing uses — so clicks and pixels cannot drift.

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line as UiLine, Span as UiSpan},
    widgets::{Block, Borders, Paragraph},
};
use tide_render_model::{PaletteData, palette_box};
use tide_theme::{Theme, style_name};

use crate::style::to_ratatui;

/// The indexing suffix shown on the prompt line (and, while no
/// items match yet, repeated as the first body line) — geometry-free
/// (lazy-explorer doc §3.4/Q9): the text lengthens the prompt line
/// only, which the paragraph truncates to the box width, so
/// `palette_box`/`capacity()` and the app's hit-testing never move.
fn indexing_suffix(palette: &PaletteData) -> String {
    format!("  (indexing… {} files)", palette.indexed_files)
}

/// Draws the fuzzy palette as a centred box over the body: a
/// `> query` prompt line plus the `visible_window` item slice, with
/// the clamped selected item highlighted via the theme selection
/// style (merged over the base text style). Boxes too short for a
/// border are drawn borderless. While the background index is in
/// flight the prompt carries an `indexing… N files` suffix, and an
/// empty match list repeats it dimmed as the first body line (no
/// item rows exist to hit-test in that case).
pub(crate) fn draw_palette(
    frame: &mut Frame,
    area: Rect,
    body_height: u16,
    theme: &Theme,
    palette: &PaletteData,
) {
    let b = palette_box(
        usize::from(area.width),
        usize::from(body_height),
        palette.items.len(),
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
    let selected_style = to_ratatui(
        theme
            .style(style_name::TEXT)
            .overlay(theme.style(style_name::SELECTION)),
    );
    let suffix = palette.indexing.then(|| indexing_suffix(palette));
    let prompt = match &suffix {
        Some(suffix) => format!("> {}{suffix}", palette.query),
        None => format!("> {}", palette.query),
    };
    let mut lines: Vec<UiLine> = vec![UiLine::from(UiSpan::styled(prompt, base))];
    if palette.indexing && palette.items.is_empty() {
        let dimmed = base.add_modifier(ratatui::style::Modifier::DIM);
        lines.push(UiLine::from(UiSpan::styled(
            format!(
                "> {}{}",
                palette.query,
                suffix.as_deref().unwrap_or_default()
            ),
            dimmed,
        )));
    }
    let (start, end) = palette.visible_window(b.capacity());
    let clamped_selected = palette.clamped_selected();
    for i in start..end {
        let Some(item) = palette.items.get(i) else {
            continue;
        };
        let style = if i == clamped_selected {
            selected_style
        } else {
            base
        };
        lines.push(UiLine::from(UiSpan::styled(item.clone(), style)));
    }

    if b.bordered() {
        let block = Block::default().borders(Borders::ALL);
        frame.render_widget(Paragraph::new(lines).block(block), box_area);
    } else {
        frame.render_widget(Paragraph::new(lines), box_area);
    }
}
