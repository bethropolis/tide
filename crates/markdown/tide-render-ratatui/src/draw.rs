//! Frame drawing: body, sidebar, palette hook, status row, cursor.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Color,
    text::{Line as UiLine, Span as UiSpan},
    widgets::{Block, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState},
};
use tide_render_model::{
    AVATAR_COL, AVATAR_COLS, AVATAR_ROWS, DecodedPixels, EmptyStateData, ImageSlot,
    NewFilePromptData, OverlayData, RenderModel, SidebarCell, SidebarRow, Span, TabItem, body_rows,
    body_top, pane_top, sidebar_cells, sidebar_inset, sidebar_rows, sidebar_split,
    sidebar_width_sized, status_rows,
};
use tide_text::GraphemeIndex;
use tide_theme::{Attributes, Style, Theme, style_name};

use crate::help::draw_help;
use crate::outline::draw_outline;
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
    /// Status text for the footer.
    pub status: &'a str,
    /// Sidebar/palette overlay state.
    pub overlay: &'a OverlayData,
}

/// The body rectangle [`draw`] renders the document into: the
/// frame minus the top gutter, footer, and visible sidebar. Shared with the
/// composition root so post-draw presenters (OSC 8 link runs) use
/// exactly the geometry the renderer drew with.
#[must_use]
pub fn body_rect(area: Rect, sidebar_visible: bool) -> Rect {
    body_rect_with_width(area, sidebar_visible, None)
}

/// Like [`body_rect`], but with an explicit (divider-dragged)
/// sidebar width: `explicit` is clamped by
/// `tide_render_model::sidebar_width_sized` to
/// `SIDEBAR_MIN_WIDTH..=terminal_width / 2` (shrinking on narrow
/// terminals, `0` when hidden or on a 1-cell terminal); `None`
/// selects the automatic width.
#[must_use]
pub fn body_rect_with_width(area: Rect, sidebar_visible: bool, explicit: Option<usize>) -> Rect {
    let rows = usize::from(area.height);
    let sidebar_w = sidebar_width_sized(usize::from(area.width), sidebar_visible, explicit);
    let sidebar_w = u16::try_from(sidebar_w).unwrap_or(0);
    Rect {
        x: area.x.saturating_add(sidebar_w),
        width: area.width.saturating_sub(sidebar_w),
        y: area.y.saturating_add(body_top(rows) as u16),
        height: body_rows(rows) as u16,
    }
}

/// Draws `model` into `frame` (see crate docs). Degenerate frames
/// (0 cells, 1 row/column, scroll past the end, cursor off-screen)
/// draw what fits and never panic.
pub fn draw(frame: &mut Frame, model: &RenderModel, theme: &Theme, params: &FrameParams<'_>) {
    draw_with_images(frame, model, theme, params, false);
}

/// A fully visible image to present through the terminal's native protocol.
pub struct NativeImage<'a> {
    pub x: u16,
    pub y: u16,
    pub cols: u16,
    pub rows: u16,
    pub pixels: &'a DecodedPixels,
}

/// Placements of the sidebar avatars that are fully inside the entry
/// window (`area` is the whole frame). Borrowed from `overlay`.
#[must_use]
pub fn sidebar_avatar_images<'a>(
    overlay: &'a OverlayData,
    area: Rect,
    sidebar_w: u16,
) -> Vec<NativeImage<'a>> {
    if sidebar_w == 0 || overlay.sidebar_avatars.is_empty() {
        return Vec::new();
    }
    let terminal_rows = usize::from(area.height);
    let inset = sidebar_inset(usize::from(sidebar_w), terminal_rows) as u16;
    let content_y = area.y + pane_top(terminal_rows) as u16;
    let (main_rows, _) = sidebar_split(
        sidebar_rows(terminal_rows),
        !overlay.sidebar_strip.is_empty(),
    );
    let capacity = main_rows.saturating_sub(1);
    let len = overlay.sidebar_len();
    let start = overlay.sidebar_scroll.min(len.saturating_sub(capacity));
    let end = start.saturating_add(capacity).min(len);
    overlay
        .sidebar_avatars
        .iter()
        .filter(|avatar| avatar.row >= start && avatar.row + usize::from(AVATAR_ROWS) <= end)
        .map(|avatar| NativeImage {
            x: area.x + inset + AVATAR_COL,
            y: content_y + 1 + (avatar.row - start) as u16,
            cols: AVATAR_COLS,
            rows: AVATAR_ROWS,
            pixels: &avatar.pixels,
        })
        .collect()
}

/// Draws the frame and returns images whose cells were kept clear for a presenter.
pub fn draw_with_images<'a>(
    frame: &mut Frame,
    model: &'a RenderModel,
    theme: &Theme,
    params: &FrameParams<'_>,
    native: bool,
) -> Vec<NativeImage<'a>> {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return Vec::new();
    }
    let overlay = params.overlay;

    let body = body_rect_with_width(
        area,
        !overlay.sidebar.is_empty(),
        overlay.explicit_sidebar_width,
    );
    let body_height = body.height;
    let top = body.y - area.y;
    let sidebar_w = body.x.saturating_sub(area.x);

    if sidebar_w > 0 {
        draw_sidebar(frame, theme, overlay, area, body, sidebar_w);
    }

    let mut ui_lines: Vec<UiLine> = Vec::with_capacity(body_height as usize);
    // skip/take (not `scroll_line + row` indexing): no overflow or
    // out-of-bounds possibility for any scroll_line, incl. usize::MAX.
    // `scroll_line` is absolute; a windowed model's slice starts at
    // `line_offset`, so the skip is relative to it (§2.6). A scroll
    // above the slice saturates to the slice start (the app's hull
    // policy keeps the visible window materialized, so this only
    // affects hand-built models).
    let skip = params.scroll_line.saturating_sub(model.line_offset);
    for line in model.lines.iter().skip(skip).take(usize::from(body_height)) {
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

    // Divider in the sidebar's last column (`body.x - 1`), drawn
    // after both Paragraphs (the sidebar paragraph may have written
    // that column; the body starts at `body.x`, so there is no
    // overlap with body content) and before image slots (which
    // start at `>= body.x`). The last sidebar column is therefore
    // reserved for the divider. The palette modal, drawn later,
    // still covers the centre.
    if sidebar_w > 0 {
        draw_sidebar_divider(
            frame,
            theme,
            area,
            body,
            body.bottom() - area.y,
            // Hovering the grab zone lights the divider like focus does:
            // a cue that works in terminals without pointer shapes.
            overlay.sidebar_focused || overlay.divider_hover,
        );
    }

    // Tab bar: the top gutter row above the editor pane (taller
    // terminals). Drawn before overlays so modals still cover it.
    if top > 0 && !overlay.tabs.is_empty() {
        draw_tab_bar(frame, theme, area, body, &overlay.tabs);
    }

    // Scrollbars are drawn after both Paragraphs and the divider so
    // their reserved columns win over the text beneath, and before
    // image slots/palette so those overlays can still cover them.
    // The scrollbar tracks the whole (virtual) document, not the
    // materialized slice (§2.6/§4.3).
    draw_body_scrollbar(
        frame,
        theme,
        body,
        model.virtual_line_count(),
        params.scroll_line,
    );
    if sidebar_w > 0 {
        draw_explorer_scrollbar(frame, theme, area, body, body_height, overlay);
    }

    // Image slots overlay their (blank) placeholder lines after the
    // body text and before the palette, so the palette still draws
    // on top of a slot it covers.
    let native =
        native && overlay.palette.is_none() && overlay.outline.is_none() && overlay.help.is_none();
    let images = draw_image_slots(frame, model, theme, params.scroll_line, body, native);

    // The empty state draws in the (blank) body under any modal;
    // the application only builds it with no modal open, and the
    // guard here keeps that true even for hand-built overlays.
    if let Some(empty) = &overlay.empty_state
        && overlay.palette.is_none()
        && overlay.outline.is_none()
        && overlay.help.is_none()
    {
        draw_empty_state(frame, body, theme, empty);
    }

    if let Some(palette) = &overlay.palette {
        draw_palette(frame, area, body_height, theme, palette);
    }
    // Both are modal overlays and only one can be open; drawing the
    // outline after the palette keeps the order deterministic anyway.
    if let Some(outline) = &overlay.outline {
        draw_outline(frame, area, body_height, theme, outline);
    }
    if let Some(help) = &overlay.help {
        draw_help(frame, area, body_height, theme, help);
    }

    if area.height > 1 {
        let status_area = Rect {
            x: area.x,
            y: body.bottom(),
            width: area.width,
            height: status_rows(usize::from(area.height)) as u16,
        };
        // Base style fills the footer and its padding;
        // segments patch their own fg over it and unset bgs
        // inherit the surface fill.
        let status_style = to_ratatui(theme.style(style_name::STATUS_BAR));
        let inset = if top > 0 && status_area.width >= 20 {
            2
        } else {
            0
        };
        let status_content = Rect {
            x: status_area.x + inset,
            y: status_area.y + pane_top(usize::from(area.height)) as u16,
            width: status_area.width - 2 * inset,
            height: 1,
        };
        let status_width = usize::from(status_content.width);
        // `Clear` first: a styled block alone keeps the symbols beneath.
        frame.render_widget(ratatui::widgets::Clear, status_area);
        frame.render_widget(Block::default().style(status_style), status_area);
        // The find bar and the new-file prompt own the status row
        // while open (each overrides the document status text for
        // that frame; the prompt wins if both are somehow set — the
        // application keeps them exclusive). On a 1-row frame there
        // is no status row, so neither is drawn.
        let status_line = if let Some(prompt) = &overlay.newfile {
            newfile_prompt_line(prompt, status_width, theme)
        } else {
            match &overlay.find {
                Some(find) => {
                    // Query takes the accent (`empty_key` is
                    // accent fg, bold, in both built-ins); the
                    // [n/m] segment stays `text` below.
                    let mut spans = vec![UiSpan::styled(
                        format!("/{}", find.query),
                        to_ratatui(theme.style(style_name::EMPTY_KEY)),
                    )];
                    if find.match_count > 0 {
                        let position = find
                            .current
                            .map_or(0, |index| (index.saturating_add(1)).min(find.match_count));
                        spans.push(UiSpan::styled(
                            format!("  [{position}/{}]", find.match_count),
                            to_ratatui(theme.style(style_name::TEXT)),
                        ));
                    } else {
                        spans.push(UiSpan::styled(
                            "  [no matches]".to_owned(),
                            to_ratatui(theme.style(style_name::TEXT)),
                        ));
                    }
                    UiLine::from(spans)
                }
                None => match default_status_segments(params.status) {
                    Some(segments) => document_status(&segments, status_width, theme),
                    // Anything else (transient messages, errors,
                    // watcher notices): whole-line single span
                    // over the surface base, as before.
                    None => UiLine::from(params.status.to_owned()),
                },
            }
        };
        frame.render_widget(
            Paragraph::new(status_line).style(status_style),
            status_content,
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
        let y = body
            .y
            .saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        frame.set_cursor_position(Position { x, y });
    }
    images
}

/// Generic one-line fallback when the application supplied no
/// mode-specific `one_line` (plan §5, Insert-safe chords).
const EMPTY_STATE_ONE_LINE_FALLBACK: &str = "Tide — Ctrl+N new file · F1 help · Ctrl+C quit";

// Block-letter wordmark (same shape as the installer banner): solid `█`
// faces with box-drawing outline/shadow characters. Every glyph is one cell.
const TIDE_WORDMARK: [&str; 6] = [
    "████████╗██╗██████╗ ███████╗",
    "╚══██╔══╝██║██╔══██╗██╔════╝",
    "   ██║   ██║██║  ██║█████╗  ",
    "   ██║   ██║██║  ██║██╔══╝  ",
    "   ██║   ██║██████╔╝███████╗",
    "   ╚═╝   ╚═╝╚═════╝ ╚══════╝",
];
const TIDE_WORDMARK_WIDTH: usize = 28;

fn shortcut_icon(key: &str) -> &'static str {
    match key {
        "Ctrl+P" => "",
        "Ctrl+E" => "",
        "Ctrl+N" => "",
        "Type" | "i" => "",
        "F1" => "",
        "Ctrl+C" => "󰗼",
        _ => "",
    }
}

/// Draws the empty-state landing block centred in `body` (plan
/// §1.2/§5): title, tagline, aligned shortcut hints, and dim footer.
/// The block-letter wordmark needs room for all the hints and footer.
/// Narrow or short bodies use the plain title or the one-line fallback.
fn draw_empty_state(frame: &mut Frame, body: Rect, theme: &Theme, data: &EmptyStateData) {
    if body.width == 0 || body.height == 0 {
        return;
    }
    let body_w = usize::from(body.width);
    let body_h = usize::from(body.height);
    let title_style = to_ratatui(theme.style(style_name::EMPTY_TITLE));
    let tagline_style = to_ratatui(theme.style(style_name::EMPTY_TAGLINE));
    let key_style = to_ratatui(theme.style(style_name::EMPTY_KEY));
    let hint_style = to_ratatui(theme.style(style_name::EMPTY_HINT));

    if body_h < data.hints.len() + 5 || body_w < 36 {
        let text = if data.one_line.is_empty() {
            EMPTY_STATE_ONE_LINE_FALLBACK.to_owned()
        } else {
            data.one_line.clone()
        };
        let visible = truncate_to_width(&text, body_w);
        let w = tide_text::display_width(&visible);
        let x = body
            .x
            .saturating_add(u16::try_from(body_w.saturating_sub(w) / 2).unwrap_or(0));
        let y = body.y.saturating_add(body.height / 2);
        let area = Rect {
            x,
            y,
            width: u16::try_from(w).unwrap_or(0).min(body.width),
            height: 1,
        };
        if area.width > 0 {
            frame.render_widget(
                Paragraph::new(UiLine::from(UiSpan::styled(visible, hint_style))),
                area,
            );
        }
        return;
    }

    let key_width = data
        .hints
        .iter()
        .map(|(key, _)| tide_text::display_width(key))
        .max()
        .unwrap_or(0)
        .min(body_w / 3);
    // Title/tagline/footer are centred on the body width (the hint
    // block below is centred as a block; both share the body centre).
    let centre_line = |text: &str, style: ratatui::style::Style| -> UiLine<'static> {
        let visible = truncate_to_width(text, body_w);
        let w = tide_text::display_width(&visible);
        let pad = body_w.saturating_sub(w) / 2;
        UiLine::from(vec![
            UiSpan::raw(" ".repeat(pad)),
            UiSpan::styled(visible, style),
        ])
    };

    let mut lines: Vec<UiLine<'static>> = Vec::new();
    if data.title == "Tide"
        && body_h >= TIDE_WORDMARK.len() + data.hints.len() + 5
        && body_w >= TIDE_WORDMARK_WIDTH
    {
        // Solid faces take the title accent; the outline/shadow glyphs
        // take the quieter heading colour.
        let outline = to_ratatui(theme.style(style_name::HEADING1));
        let indent = " ".repeat((body_w - TIDE_WORDMARK_WIDTH) / 2);
        for row in TIDE_WORDMARK {
            let mut spans = vec![UiSpan::raw(indent.clone())];
            let chars: Vec<char> = row.chars().collect();
            for run in chars.chunk_by(|a, b| (*a == '█', *a == ' ') == (*b == '█', *b == ' ')) {
                let text: String = run.iter().collect();
                match run[0] {
                    ' ' => spans.push(UiSpan::raw(text)),
                    '█' => spans.push(UiSpan::styled(text, title_style)),
                    _ => spans.push(UiSpan::styled(text, outline)),
                }
            }
            lines.push(UiLine::from(spans));
        }
        lines.push(UiLine::from(""));
    } else {
        lines.push(centre_line(&data.title, title_style));
    }
    lines.push(centre_line(&data.tagline, tagline_style));
    lines.push(UiLine::from(""));
    let menu_width = body_w.min(42);
    let hint_pad = (body_w - menu_width) / 2;
    let label_style = to_ratatui(theme.style(style_name::TEXT));
    let icon_style = to_ratatui(theme.style(style_name::HEADING3));
    let icon_width = if data.icons {
        data.hints
            .iter()
            .map(|(key, _)| tide_text::display_width(shortcut_icon(key)))
            .max()
            .unwrap_or(0)
            + 2
    } else {
        0
    };
    let room = menu_width.saturating_sub(icon_width + key_width + 3);
    let loose = body_h >= lines.len() + 2 + data.hints.len().saturating_mul(2).saturating_sub(1);
    for (index, (key, desc)) in data.hints.iter().enumerate() {
        if loose && index > 0 {
            lines.push(UiLine::from(""));
        }
        let icon = if data.icons { shortcut_icon(key) } else { "" };
        let label = truncate_to_width(desc, room);
        let key = truncate_to_width(key, key_width);
        let gap = menu_width.saturating_sub(
            icon_width + tide_text::display_width(&label) + tide_text::display_width(&key),
        );
        lines.push(UiLine::from(vec![
            UiSpan::raw(" ".repeat(hint_pad)),
            UiSpan::styled(icon, icon_style),
            UiSpan::raw(" ".repeat(icon_width.saturating_sub(tide_text::display_width(icon)))),
            UiSpan::styled(label, label_style),
            UiSpan::raw(" ".repeat(gap)),
            UiSpan::styled(key, key_style),
        ]));
    }
    lines.push(UiLine::from(""));
    // The root footer ("<root> — empty folder") is already the
    // quiet muted line: `hint_style` is `empty_hint` (muted fg).
    lines.push(centre_line(&data.footer, hint_style));

    let block_h = lines.len();
    let start_row = body_h.saturating_sub(block_h) / 2;
    let area = Rect {
        y: body.y.saturating_add(u16::try_from(start_row).unwrap_or(0)),
        height: u16::try_from(block_h.min(body_h)).unwrap_or(0),
        ..body
    };
    if area.height > 0 {
        frame.render_widget(Paragraph::new(lines), area);
    }
}

/// One visible hyperlink run, in terminal cells, ready to hand to a
/// presenter (e.g. OSC 8 in `tide-terminal-crossterm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRun {
    /// Terminal cell column of the first linked character
    /// (absolute, i.e. includes any sidebar offset via the body rect).
    pub x: u16,
    /// Terminal cell row of the linked text.
    pub y: u16,
    /// Visible link text, truncated grapheme-safely to the body width.
    pub text: String,
    /// Link destination, exactly as carried by the span.
    pub destination: String,
}

/// Collects the hyperlink runs visible in `body` (a ratatui rect in
/// absolute terminal cells) for the frame whose first model line is
/// `scroll_line`.
///
/// Columns accumulate by grapheme display width (`tide_text`), so a
/// wide grapheme shifts following runs by its cell width. A span
/// produces a run only when it has a destination and non-empty
/// text; the run text is truncated grapheme-safely to the remaining
/// body width, and spans starting at or past the body's right edge
/// are skipped (as is a run whose truncation leaves no grapheme
/// fitting the remaining cells).
#[must_use]
pub fn link_runs(model: &RenderModel, scroll_line: usize, body: Rect) -> Vec<LinkRun> {
    let mut runs = Vec::new();
    if body.width == 0 || body.height == 0 {
        return runs;
    }
    let body_width = usize::from(body.width);
    // `scroll_line` is absolute; skip relative to the slice offset
    // exactly as the body Paragraph does (§2.6).
    let skip = scroll_line.saturating_sub(model.line_offset);
    for (row, line) in model
        .lines
        .iter()
        .skip(skip)
        .take(usize::from(body.height))
        .enumerate()
    {
        let mut col = 0_usize;
        for span in &line.spans {
            let width = tide_text::display_width(&span.text);
            if let Some(destination) = &span.destination
                && !span.text.is_empty()
                && col < body_width
            {
                let text = truncate_to_width(&span.text, body_width - col);
                if !text.is_empty() {
                    runs.push(LinkRun {
                        x: body
                            .x
                            .saturating_add(u16::try_from(col).unwrap_or(u16::MAX)),
                        y: body
                            .y
                            .saturating_add(u16::try_from(row).unwrap_or(u16::MAX)),
                        text,
                        destination: destination.clone(),
                    });
                }
            }
            col = col.saturating_add(width);
        }
    }
    runs
}

/// `text` truncated to at most `max_width` terminal cells, cut only
/// at grapheme boundaries (a grapheme wider than the remaining
/// cells is dropped whole). Zero-width graphemes are kept.
fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(text.len().min(max_width.saturating_mul(4)));
    let mut used = 0_usize;
    for i in 0..tide_text::grapheme_count(text) {
        let start = tide_text::grapheme_to_byte(text, GraphemeIndex(i)).get();
        let end = tide_text::grapheme_to_byte(text, GraphemeIndex(i + 1)).get();
        let Some(grapheme) = text.get(start..end) else {
            break;
        };
        let width = tide_text::grapheme_display_width(grapheme);
        if used.saturating_add(width) > max_width {
            break;
        }
        used = used.saturating_add(width);
        out.push_str(grapheme);
    }
    out
}

/// Anchor the mode at the left and coordinates at the right. Give up
/// shortcuts and directory prefixes before sacrificing the filename.
fn document_status(segments: &[(&str, &str)], width: usize, theme: &Theme) -> UiLine<'static> {
    let style = |name| to_ratatui(theme.style(name));
    let mut parts = segments.iter().copied();
    let (file, _) = parts.next().expect("parsed filename");
    let modified = parts
        .clone()
        .next()
        .is_some_and(|(_, name)| name == style_name::STATUS_MODIFIED);
    let marker = if modified {
        parts.next();
        " [+]"
    } else {
        ""
    };
    let (position, _) = parts.next().expect("parsed coordinates");
    let (mode, token) = parts.next().expect("parsed mode");
    let hint = parts.next().map_or("", |(text, _)| text);
    let badge = if width < 18 {
        format!(" {} ", mode.trim().chars().next().unwrap_or_default())
    } else {
        format!(" {} ", mode.trim())
    };
    let mut badge_style = style(token);
    if let (Some(accent), Some(ink)) = (badge_style.fg, style(style_name::STATUS_BAR).bg) {
        badge_style = badge_style.fg(ink).bg(accent);
    }
    let available = width.saturating_sub(tide_text::display_width(&badge) + marker.len() + 1);
    let mut spans = vec![UiSpan::styled(badge, badge_style), UiSpan::raw(" ")];
    let muted = style(style_name::STATUS_POSITION);
    let right = if available >= position.len() + 10 + tide_text::display_width(hint) {
        format!("{position} ")
    } else {
        String::new()
    };
    let budget = available.saturating_sub(right.len());
    let file_budget = budget
        .saturating_sub(tide_text::display_width(hint))
        .max(budget.min(9));
    let name = truncate_query_tail(file, file_budget);
    let room = budget.saturating_sub(tide_text::display_width(&name));
    spans.push(UiSpan::styled(name, style(style_name::STATUS_FILE)));
    spans.push(UiSpan::styled(marker, style(style_name::STATUS_MODIFIED)));
    let extra = if !hint.is_empty() {
        truncate_to_width(hint, room)
    } else if room >= 30 {
        "Ctrl+P Files   F1 Help".to_owned()
    } else if room >= 14 {
        "F1 Help".to_owned()
    } else {
        String::new()
    };
    let gap = room.saturating_sub(tide_text::display_width(&extra));
    if !hint.is_empty() {
        spans.push(UiSpan::styled(extra, muted));
        spans.push(UiSpan::raw(" ".repeat(gap)));
    } else {
        spans.push(UiSpan::raw(" ".repeat(gap)));
        spans.push(UiSpan::styled(extra, muted));
    }
    spans.push(UiSpan::styled(right, muted));
    UiLine::from(spans)
}

/// Strict segmentation of the application default status string
/// (built by `tide-app`'s `default_status` in view.rs):
/// `"{name}{modified}  Ln {line}, Col {col}  {mode}{plain_hint}{image_hint}{badge_hint}"`
/// where `name` is the path display or `"[No Name]"`, `modified` is
/// `" [+]"` or empty, `mode` is `"NORMAL"`/`"INSERT"`, the hints are
/// `"  [plain: …]"`, `"  [image …]"` and `"  Badges: …"` suffixes.
///
/// Returns `(text, style_name)` slices of `status` whose texts
/// concatenate byte-for-byte to `status` (spacing included in the
/// segment texts): filename → `status_file`, `" [+]"` →
/// `status_modified`, `"  Ln .., Col .."` → `status_position`,
/// mode → `mode_normal`/`mode_insert`, and any hints suffix →
/// `status_position`.
///
/// Strictness is the contract: anything that is not exactly this
/// shape — transient messages (`"Saved"`), errors, a path that
/// makes a delimiter occur more than once, non-canonical numbers
/// (zero / leading zeros), an unknown suffix shape — yields
/// `None`, and the caller renders the whole line as one span over
/// the surface base. Slicing uses `.get` at ASCII-delimiter
/// boundaries only, so no input (empty, huge, unicode) can panic.
fn default_status_segments(status: &str) -> Option<Vec<(&str, &'static str)>> {
    // Ambiguity guard: the generated string contains each
    // delimiter exactly once; more means a user path (or a
    // transient message) happens to embed the pattern.
    if status.matches("  Ln ").count() != 1 {
        return None;
    }
    if status.matches("  NORMAL").count() + status.matches("  INSERT").count() != 1 {
        return None;
    }
    let pos_start = status.find("  Ln ")?;
    let (prefix, rest) = (status.get(..pos_start)?, status.get(pos_start..)?);
    // `"  Ln {digits}, Col {digits}  {mode}{suffix}"` — every
    // index below walks ASCII only, so `.get` slices stay on
    // char boundaries (and simply yield `None` if not).
    let bytes = rest.as_bytes();
    let mut i = "  Ln ".len();
    let ln_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let line = rest.get(ln_start..i)?;
    if !valid_status_number(line) {
        return None;
    }
    let after_line = rest.get(i..)?;
    if !after_line.starts_with(", Col ") {
        return None;
    }
    i += ", Col ".len();
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let col = rest.get(col_start..i)?;
    if !valid_status_number(col) {
        return None;
    }
    let tail = rest.get(i..)?;
    let (mode_name, mode_len) = if tail.starts_with("  NORMAL") {
        (style_name::MODE_NORMAL, "  NORMAL".len())
    } else if tail.starts_with("  INSERT") {
        (style_name::MODE_INSERT, "  INSERT".len())
    } else {
        return None;
    };
    let mode_end = i + mode_len;
    let (position, mode, suffix) = (
        rest.get(..i)?,
        rest.get(i..mode_end)?,
        rest.get(mode_end..)?,
    );
    // Hints suffix, when present, is one of the generated shapes.
    if !suffix.is_empty() && !suffix.starts_with("  [") && !suffix.starts_with("  Badges:") {
        return None;
    }
    // Filename segment, plus the optional modified marker that
    // sits immediately before the position delimiter.
    let (file, modified) = match prefix.strip_suffix(" [+]") {
        Some(name) => (name, Some(prefix.get(name.len()..)?)),
        None => (prefix, None),
    };
    if file.is_empty() {
        return None;
    }
    let mut segments = vec![(file, style_name::STATUS_FILE)];
    if let Some(marker) = modified {
        segments.push((marker, style_name::STATUS_MODIFIED));
    }
    segments.push((position, style_name::STATUS_POSITION));
    segments.push((mode, mode_name));
    if !suffix.is_empty() {
        segments.push((suffix, style_name::STATUS_POSITION));
    }
    Some(segments)
}

/// A `Ln`/`Col` number as `default_status` prints it: decimal,
/// at least 1, no leading zeros. Lexical only (no parse), so an
/// arbitrarily long digit run cannot overflow or panic.
fn valid_status_number(digits: &str) -> bool {
    !digits.is_empty()
        && digits != "0"
        && !(digits.len() > 1 && digits.starts_with('0'))
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The status-row line for the new-file / Save-As prompt: the label,
/// a space, the query tail that fits, and a `█` block cursor at the
/// end of the query (the application hides the real terminal cursor
/// while a modal prompt is open, so the block is drawn as text).
/// The label segment stays `text`; the query/entry segment and its
/// cursor block take the accent (`empty_key`, accent fg in both
/// built-ins) — the same split as the find bar.
///
/// The query is edited only at its end (append / Backspace), so
/// when it overflows the row the visible window is its *tail*,
/// prefixed with `…` when anything was dropped; cutting is
/// grapheme-safe (a grapheme wider than the remaining cells is
/// dropped whole, as in [`truncate_to_width`]). One cell is always
/// reserved for the cursor block. Degenerate widths (label alone
/// filling the row, or a 1-cell row) truncate the label instead and
/// never panic.
fn newfile_prompt_line(prompt: &NewFilePromptData, width: usize, theme: &Theme) -> UiLine<'static> {
    let label_style = to_ratatui(theme.style(style_name::TEXT));
    let query_style = to_ratatui(theme.style(style_name::EMPTY_KEY));
    if width == 0 {
        return UiLine::from("");
    }
    let label = format!("{} ", prompt.label);
    let label_width = tide_text::display_width(&label);
    if label_width.saturating_add(1) > width {
        // No room for even the cursor cell after the label: show as
        // much label as fits, ending in the (accent) cursor block.
        let budget = width.saturating_sub(1);
        return UiLine::from(vec![
            UiSpan::styled(truncate_to_width(&label, budget), label_style),
            UiSpan::styled("█", query_style),
        ]);
    }
    let query_budget = width - label_width - 1;
    let entry = format!("{}█", truncate_query_tail(&prompt.query, query_budget));
    UiLine::from(vec![
        UiSpan::styled(label, label_style),
        UiSpan::styled(entry, query_style),
    ])
}

/// `query` fitted to `max_width` cells from the *end* (see
/// [`newfile_prompt_line`]): unchanged when it fits, otherwise its
/// last graphemes that fit — prefixed with `…` when there is room
/// for the ellipsis after reserving its cell — cut only at
/// grapheme boundaries.
fn truncate_query_tail(query: &str, max_width: usize) -> String {
    if max_width == 0 || tide_text::display_width(query) <= max_width {
        return if max_width == 0 {
            String::new()
        } else {
            query.to_owned()
        };
    }
    let (ellipsis, budget) = if max_width >= 2 {
        ("…", max_width - 1)
    } else {
        ("", max_width)
    };
    // Collect grapheme byte ranges, then keep the trailing ones
    // whose total width fits the budget.
    let mut graphemes: Vec<(usize, usize)> = Vec::new();
    for i in 0..tide_text::grapheme_count(query) {
        let start = tide_text::grapheme_to_byte(query, GraphemeIndex(i)).get();
        let end = tide_text::grapheme_to_byte(query, GraphemeIndex(i + 1)).get();
        graphemes.push((start, end));
    }
    let mut used = 0_usize;
    let mut keep_from = graphemes.len();
    for (index, &(start, end)) in graphemes.iter().enumerate().rev() {
        let Some(grapheme) = query.get(start..end) else {
            break;
        };
        let grapheme_width = tide_text::grapheme_display_width(grapheme);
        if used.saturating_add(grapheme_width) > budget {
            break;
        }
        used = used.saturating_add(grapheme_width);
        keep_from = index;
    }
    let tail_start = graphemes
        .get(keep_from)
        .map_or(query.len(), |(start, _)| *start);
    let tail = query.get(tail_start..).unwrap_or_default();
    format!("{ellipsis}{tail}")
}

/// Overlays every visible image slot in `model.images` onto the
/// already-rendered body. Slots scrolled above the viewport or
/// starting at/below the body's bottom edge draw nothing; all
/// drawing is clipped to `body`.
fn draw_image_slots<'a>(
    frame: &mut Frame,
    model: &'a RenderModel,
    theme: &Theme,
    scroll_line: usize,
    body: Rect,
    native: bool,
) -> Vec<NativeImage<'a>> {
    let mut images = Vec::new();
    if model.images.is_empty() || body.width == 0 || body.height == 0 {
        return images;
    }
    let body_right = body.x.saturating_add(body.width);
    let body_bottom = body.y.saturating_add(body.height);
    for slot in &model.images {
        let Some(row) = slot.line_start.checked_sub(scroll_line) else {
            continue;
        };
        if row >= usize::from(body.height) {
            continue;
        }
        // row < body.height (a u16), so it always fits.
        let Ok(row) = u16::try_from(row) else {
            continue;
        };
        let x0 = body.x.saturating_add(slot.col_offset);
        if x0 >= body_right {
            continue;
        }
        let top_y = body.y.saturating_add(row);
        match &slot.pixels {
            Some(pixels)
                if native
                    && x0.saturating_add(slot.cols) <= body_right
                    && top_y.saturating_add(slot.rows) <= body_bottom =>
            {
                images.push(NativeImage {
                    x: x0,
                    y: top_y,
                    cols: slot.cols,
                    rows: slot.rows,
                    pixels,
                });
            }
            Some(pixels) => draw_pixel_slot(frame, theme, slot, pixels, x0, top_y, body),
            None => draw_card_slot(frame, theme, slot, x0, top_y, body_right, body_bottom),
        }
    }
    images
}

/// Alpha at or below this is treated as fully transparent: the
/// half-pixel contributes nothing (≈12% of 255; alpha 30 is the last
/// invisible value). Faint anti-aliased residue below this is
/// indistinguishable from the terminal background it sits on.
const ALPHA_INVISIBLE_MAX: u8 = 30;

/// Alpha at or above this is treated as opaque (≈95% of 255) and is
/// drawn unblended; alphas between
/// `ALPHA_INVISIBLE_MAX + 1` and `ALPHA_OPAQUE_MIN - 1` are partial
/// and blend over the theme `image_backdrop`.
const ALPHA_OPAQUE_MIN: u8 = 243;

/// The theme `image_backdrop` colour: the style's background,
/// falling back to its foreground (both are set by the built-in
/// themes; a `with_style` override may set only one). Falls back to
/// black for a theme that defines no such token.
fn image_backdrop(theme: &Theme) -> (u8, u8, u8) {
    theme
        .get(style_name::IMAGE_BACKDROP)
        .and_then(|style| style.background.or(style.foreground))
        .unwrap_or((0, 0, 0))
}

/// Source-over blend of one pixel over an opaque backdrop:
/// `out = fg * a/255 + backdrop * (1 - a/255)` per channel, rounded
/// to nearest (`+127` before the `/255` division). Alpha 255 returns
/// the foreground and 0 the backdrop, exactly.
fn blend_over_backdrop(
    foreground: (u8, u8, u8),
    alpha: u8,
    backdrop: (u8, u8, u8),
) -> (u8, u8, u8) {
    let a = u32::from(alpha);
    let blend = |fg: u8, bg: u8| -> u8 {
        ((u32::from(fg) * a + u32::from(bg) * (255 - a) + 127) / 255) as u8
    };
    (
        blend(foreground.0, backdrop.0),
        blend(foreground.1, backdrop.1),
        blend(foreground.2, backdrop.2),
    )
}

/// The colour one half-pixel effectively draws in, or `None` when it
/// draws nothing: out-of-bounds (`None` from
/// [`DecodedPixels::pixel_rgba`]) and alpha ≤
/// [`ALPHA_INVISIBLE_MAX`] are invisible; alpha ≥
/// [`ALPHA_OPAQUE_MIN`] is the raw pixel; anything between is the
/// pixel blended over `backdrop`.
fn effective_colour(pixel: Option<[u8; 4]>, backdrop: (u8, u8, u8)) -> Option<(u8, u8, u8)> {
    let [r, g, b, a] = pixel?;
    if a <= ALPHA_INVISIBLE_MAX {
        None
    } else if a >= ALPHA_OPAQUE_MIN {
        Some((r, g, b))
    } else {
        Some(blend_over_backdrop((r, g, b), a, backdrop))
    }
}

/// Draws one pixel slot as half-blocks: cell `(c, r)` shows pixel
/// row `2r` (upper) and `2r + 1` (lower), alpha-aware (B21):
///
/// - both half-pixels invisible (see [`effective_colour`]; pixels
///   beyond the source size count as invisible via
///   [`DecodedPixels::pixel_rgba`] — *not* the opaque black
///   [`DecodedPixels::pixel`] fallback): the cell is reset only, so
///   the terminal's default background shows through;
/// - upper only: `▀` with fg = upper, bg = Reset;
/// - lower only: `▄` with fg = lower, bg = Reset;
/// - both visible: `▀` with fg = upper, bg = lower (unchanged).
///
/// Partial-alpha pixels are blended over the theme
/// [`style_name::IMAGE_BACKDROP`] first (see [`effective_colour`]).
fn draw_pixel_slot(
    frame: &mut Frame,
    theme: &Theme,
    slot: &ImageSlot,
    pixels: &DecodedPixels,
    x0: u16,
    top_y: u16,
    body: Rect,
) {
    let body_right = body.x.saturating_add(body.width);
    let body_bottom = body.y.saturating_add(body.height);
    let backdrop = image_backdrop(theme);
    let buffer = frame.buffer_mut();
    for r in 0..slot.rows {
        let y = top_y.saturating_add(r);
        if y >= body_bottom {
            break;
        }
        for c in 0..slot.cols {
            let x = x0.saturating_add(c);
            if x >= body_right {
                break;
            }
            // Native frames can retain a larger raster. Sample its full
            // extent when a modal or viewport edge requires half-blocks.
            let sample = |n| {
                let cell_rows = u32::from(slot.rows) * 2;
                let x = u32::from(c);
                let y = u32::from(r) * 2 + n;
                let (x, y) = if pixels.width > u32::from(slot.cols) || pixels.height > cell_rows {
                    (
                        (u64::from(x) * u64::from(pixels.width) / u64::from(slot.cols)) as u32,
                        (u64::from(y) * u64::from(pixels.height) / u64::from(cell_rows)) as u32,
                    )
                } else {
                    (x, y)
                };
                effective_colour(pixels.pixel_rgba(x, y), backdrop)
            };
            let upper = sample(0);
            let lower = sample(1);
            let cell = &mut buffer[(x, y)];
            // Reset first so no style/attribute from the placeholder
            // body text (or an earlier slot) leaks into the block.
            // A both-invisible cell stays exactly this reset cell —
            // no symbol, terminal-default colours — so the real
            // terminal background shows through.
            cell.reset();
            match (upper, lower) {
                (None, None) => {}
                (Some(upper), None) => {
                    cell.set_symbol("▀");
                    cell.set_fg(Color::Rgb(upper.0, upper.1, upper.2));
                    cell.set_bg(Color::Reset);
                }
                (None, Some(lower)) => {
                    cell.set_symbol("▄");
                    cell.set_fg(Color::Rgb(lower.0, lower.1, lower.2));
                    cell.set_bg(Color::Reset);
                }
                (Some(upper), Some(lower)) => {
                    cell.set_symbol("▀");
                    cell.set_fg(Color::Rgb(upper.0, upper.1, upper.2));
                    cell.set_bg(Color::Rgb(lower.0, lower.1, lower.2));
                }
            }
        }
    }
}

/// Draws one card slot (no pixels) as a bordered `cols`×`rows` box
/// in the theme `image` style: top border, labelled middle row(s),
/// bottom border. Degenerate slots (`cols < 2` or `rows < 1`) draw
/// nothing; `rows == 1` is only the top border and `rows == 2` is
/// top + bottom with no middle.
fn draw_card_slot(
    frame: &mut Frame,
    theme: &Theme,
    slot: &ImageSlot,
    x0: u16,
    top_y: u16,
    body_right: u16,
    body_bottom: u16,
) {
    if slot.cols < 2 || slot.rows < 1 {
        return;
    }
    let visible_cols = usize::from(slot.cols).min(usize::from(body_right.saturating_sub(x0)));
    let interior = usize::from(slot.cols - 2);
    let truncated = truncate_to_width(&card_label(slot), interior);
    let padding = interior.saturating_sub(tide_text::display_width(&truncated));
    let label_line = format!("│{}{}│", truncated, " ".repeat(padding));
    let style = to_ratatui(theme.style(style_name::IMAGE));

    let buffer = frame.buffer_mut();
    for r in 0..slot.rows {
        let y = top_y.saturating_add(r);
        if y >= body_bottom {
            break;
        }
        let line = if r == 0 {
            format!("┌{}┐", "─".repeat(interior))
        } else if r == slot.rows - 1 {
            format!("└{}┘", "─".repeat(interior))
        } else if r == 1 {
            label_line.clone()
        } else {
            format!("│{}│", " ".repeat(interior))
        };
        // Reset the clipped segment first so stale cells (incl. the
        // hidden half of a wide grapheme underneath) cannot leak
        // through padding or a line clipped at the body edge.
        let end_x = x0.saturating_add(u16::try_from(visible_cols).unwrap_or(u16::MAX));
        for cx in x0..end_x {
            buffer[(cx, y)].reset();
        }
        buffer.set_stringn(x0, y, &line, visible_cols, style);
    }
}

/// Card label: alt text alone, the destination alone, or
/// `"{alt} — {destination}"` when both are present.
fn card_label(slot: &ImageSlot) -> String {
    match (slot.alt.is_empty(), slot.destination.is_empty()) {
        (true, _) => slot.destination.clone(),
        (_, true) => slot.alt.clone(),
        (false, false) => format!("{} — {}", slot.alt, slot.destination),
    }
}

/// Resolves a model span's composed styles, weakest to strongest
/// (`styles[0]` is weakest; otherwise `style == styles.last()`).
/// An empty `styles` falls back to the single `style` field.
/// Folding via [`Style::overlay`] unions attributes and lets later
/// foreground/background win when set. Layout currently emits
/// `styles == ["selection"]` for selected runs, so those fold to
/// exactly the selection style — the previous look, unchanged.
///
/// Explicit per-span colours ([`Span::fg`]/[`Span::bg`]) are then
/// applied ahead of the folded theme colours, and explicit
/// [`Span::bold`] unions into the attributes; every other theme
/// attribute/colour field (italic, underline, …) still comes from
/// the theme. One exception: a run carrying the `"selection"`
/// style keeps the selection colours — selection wins over
/// explicit colours, matching the layout-side overlay precedence.
fn span_style(theme: &Theme, span: &Span) -> Style {
    let mut styles = span.styles.iter();
    let folded = match styles.next() {
        None => theme.style(&span.style),
        Some(first) => styles.fold(theme.style(first), |acc, next| {
            acc.overlay(theme.style(next))
        }),
    };
    let selected = span.style == style_name::SELECTION
        || span.styles.iter().any(|s| s == style_name::SELECTION);
    let mut out = folded;
    if !selected {
        if let Some(fg) = span.fg {
            out = out.with_foreground(fg);
        }
        if let Some(bg) = span.bg {
            out = out.with_background(bg);
        }
    }
    if span.bold {
        out = out.with_attributes(Attributes::BOLD);
    }
    out
}

/// Draws the tab bar in the first row of `area`, starting at the editor
/// pane's left edge (`body.x`). Geometry comes from
/// `tide_render_model::tab_layout`, the same function the app's mouse
/// hit-testing uses. The active tab sits on the `surface` fill; inactive
/// tabs are muted; `●` marks unsaved changes, `×` is the close target.
fn draw_tab_bar(frame: &mut Frame, theme: &Theme, area: Rect, body: Rect, tabs: &[TabItem]) {
    let bar = Rect {
        x: body.x,
        y: area.y,
        width: body.width,
        height: 1,
    };
    if bar.width == 0 {
        return;
    }
    let active_style = to_ratatui(
        theme
            .style(style_name::SURFACE)
            .overlay(theme.style(style_name::STATUS_FILE)),
    );
    let inactive_style = to_ratatui(theme.style(style_name::STATUS_POSITION));
    let dirty_style = to_ratatui(theme.style(style_name::STATUS_MODIFIED));
    let mut spans: Vec<UiSpan> = Vec::new();
    for slot in tide_render_model::tab_layout(tabs, usize::from(bar.width)) {
        let Some(tab) = tabs.get(slot.index) else {
            continue;
        };
        let base = if tab.active {
            active_style
        } else {
            inactive_style
        };
        let marker_style = if tab.dirty { dirty_style } else { base };
        let marker = if tab.dirty { "●" } else { "×" };
        let full = format!(" {} {marker} ", tab.label);
        let visible = truncate_to_width(&full, slot.width);
        // Re-split so the marker keeps its own colour when visible.
        let head = format!(" {} ", tab.label);
        if slot.marker_x.is_some() {
            spans.push(UiSpan::styled(head, base));
            spans.push(UiSpan::styled(marker.to_owned(), marker_style));
            spans.push(UiSpan::styled(" ".to_owned(), base));
        } else {
            spans.push(UiSpan::styled(visible.clone(), base));
        }
    }
    frame.render_widget(Paragraph::new(UiLine::from(spans)), bar);
}

/// Draws the vertical divider in the sidebar's last column
/// (`body.x - 1`) for every body row: `│` in `explorer_divider`
/// normally, `┃` in `explorer_divider_focused` while the explorer
/// pane is focused. Rows are clipped to the frame area (the body
/// height is within it by construction; the guard keeps indexing
/// into the frame buffer safe regardless).
fn draw_sidebar_divider(
    frame: &mut Frame,
    theme: &Theme,
    area: Rect,
    body: Rect,
    body_height: u16,
    focused: bool,
) {
    let divider_x = body.x.saturating_sub(1);
    if divider_x < area.x || divider_x >= area.x.saturating_add(area.width) {
        return;
    }
    let symbol = if focused { "┃" } else { "│" };
    let style = to_ratatui(theme.style(if focused {
        style_name::EXPLORER_DIVIDER_FOCUSED
    } else {
        style_name::EXPLORER_DIVIDER
    }));
    let end_y = area
        .y
        .saturating_add(body_height)
        .min(area.y.saturating_add(area.height));
    let buffer = frame.buffer_mut();
    for y in area.y..end_y {
        let cell = &mut buffer[(divider_x, y)];
        // Reset first so no style/attribute from the sidebar text
        // beneath leaks into the divider cell.
        cell.reset();
        cell.set_symbol(symbol);
        cell.set_style(style);
    }
}

/// Draws the document scrollbar in the LAST body column
/// (`body.x + body.width - 1`) whenever `model.lines` is taller than
/// the body. While shown, that column is reserved for the scrollbar:
/// a text line of exactly body width loses its last cell (a 1-column
/// body is therefore all scrollbar). When the content fits, the
/// column is left exactly as the body Paragraph drew it.
fn draw_body_scrollbar(
    frame: &mut Frame,
    theme: &Theme,
    body: Rect,
    line_count: usize,
    scroll_line: usize,
) {
    if body.width == 0 {
        return;
    }
    let area = Rect {
        x: body.x.saturating_add(body.width.saturating_sub(1)),
        y: body.y,
        width: 1,
        height: body.height,
    };
    draw_scrollbar(
        frame,
        theme,
        area,
        line_count,
        scroll_line,
        usize::from(body.height),
    );
}

/// Draws the explorer scrollbar one column LEFT of the divider
/// (`body.x - 2`), spanning the entry rows below the header.
/// The position is
/// the effective (clamped) `sidebar_scroll`, matching the window the
/// sidebar Paragraph draws. No column exists when the sidebar is only
/// the divider column wide.
fn draw_explorer_scrollbar(
    frame: &mut Frame,
    theme: &Theme,
    area: Rect,
    body: Rect,
    body_height: u16,
    overlay: &OverlayData,
) {
    let capacity = usize::from(body_height).saturating_sub(1);
    let len = overlay.sidebar_len();
    if capacity == 0 || len <= capacity || body.x < area.x.saturating_add(2) {
        return;
    }
    let start = overlay.sidebar_scroll.min(len.saturating_sub(capacity));
    let scrollbar_area = Rect {
        x: body.x.saturating_sub(2),
        y: body.y.saturating_add(1),
        width: 1,
        height: body_height.saturating_sub(1),
    };
    draw_scrollbar(frame, theme, scrollbar_area, len, start, capacity);
}

/// Draws a 1-column vertical scrollbar with Ratatui's [`Scrollbar`]
/// widget: `█` thumb on a `│` track, no arrow heads (the track must
/// not spill into the header or status row). Both use the
/// `explorer_guide` theme token (muted, dim) because the theme has no
/// dedicated scrollbar token; it is the quietest existing line token.
/// The column is reset first: the widget's `set_style` merges
/// modifiers, so a BOLD/selected cell beneath would otherwise leak
/// into the track/thumb (same reason `draw_image_slots` resets).
fn draw_scrollbar(
    frame: &mut Frame,
    theme: &Theme,
    area: Rect,
    content_length: usize,
    position: usize,
    viewport: usize,
) {
    if area.width == 0 || area.height == 0 || content_length <= viewport {
        return;
    }
    let right = area.x.saturating_add(area.width);
    let bottom = area.y.saturating_add(area.height);
    let buffer = frame.buffer_mut();
    for y in area.y..bottom {
        for x in area.x..right {
            buffer[(x, y)].reset();
        }
    }
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .thumb_symbol("█")
        .style(to_ratatui(theme.style(style_name::EXPLORER_GUIDE)));
    // Ratatui's maximum position is `content_length - 1`, so shrink the
    // length to `max_scroll + 1`: the thumb then reaches the track end at
    // the real maximum scroll (`content_length - viewport`).
    let max_scroll = content_length - viewport;
    let mut state = ScrollbarState::new(max_scroll + 1)
        .position(position.min(max_scroll))
        .viewport_content_length(viewport);
    frame.render_stateful_widget(scrollbar, area, &mut state);
}

// Paragraph only paints line styles beneath actual glyphs.
fn fill_row(mut line: UiLine<'static>, width: usize) -> UiLine<'static> {
    let pad = width.saturating_sub(line.width());
    line.spans.push(UiSpan::raw(" ".repeat(pad)));
    line
}

pub(crate) fn draw_popup(
    frame: &mut Frame,
    area: Rect,
    bordered: bool,
    theme: &Theme,
    mut lines: Vec<UiLine<'static>>,
) {
    use ratatui::widgets::{Block, BorderType, Borders, Clear};
    frame.render_widget(Clear, area);
    let mut block = Block::default().style(to_ratatui(theme.style(style_name::SURFACE)));
    if bordered {
        block = block
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(to_ratatui(theme.style(style_name::OVERLAY_BORDER)));
        if area.width >= 20 {
            block = block.title_bottom(UiSpan::styled(
                " Esc Close ",
                to_ratatui(theme.style(style_name::STATUS_POSITION)),
            ));
        }
    }
    let width = usize::from(block.inner(area).width);
    for line in &mut lines {
        if line.style.bg.is_some() {
            *line = fill_row(std::mem::take(line), width);
        }
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// Which sidebar rows get the selection wash.
#[derive(Clone, Copy)]
enum RowHighlight {
    /// The entry whose first display line is this index (plus its
    /// continuation lines).
    Selected(usize),
    /// Rows flagged `is_active` (the open file) — shown while the
    /// sidebar is unfocused.
    Active,
}

/// One sidebar row as a line `width` cells wide: left segments (elided
/// with `…` when a right-aligned group needs the room), padding, then
/// the right segments flush against the edge.
fn sidebar_row_line(
    row: &SidebarRow,
    theme: &Theme,
    width: usize,
    wash: Option<(u8, u8, u8)>,
) -> UiLine<'static> {
    let right_w: usize = row
        .right
        .iter()
        .map(|(text, _)| tide_text::display_width(text))
        .sum();
    let mut left_budget = if right_w > 0 {
        width.saturating_sub(right_w + 1)
    } else {
        usize::MAX
    };
    let mut spans: Vec<UiSpan<'static>> = Vec::new();
    let mut used = 0_usize;
    let mut segments = &row.segments[..];
    let width_of = |segs: &[(String, String)]| -> usize {
        segs.iter()
            .map(|(text, _)| tide_text::display_width(text))
            .sum()
    };
    let mut dropped = 0;
    // Rows without right-aligned segments are normally left to the
    // paragraph's own clipping, but optional tails still yield to width.
    let drop_budget = if right_w > 0 { left_budget } else { width };
    while dropped < row.droppable_tail && segments.len() > 1 && width_of(segments) > drop_budget {
        segments = &segments[..segments.len() - 1];
        dropped += 1;
    }
    let total_left = width_of(segments);
    let elide = total_left > left_budget;
    if elide {
        left_budget = left_budget.saturating_sub(1);
    }
    for (text, token) in segments {
        let style = to_ratatui(theme.style(token));
        let w = tide_text::display_width(text);
        if used + w <= left_budget {
            spans.push(UiSpan::styled(text.clone(), style));
            used += w;
        } else {
            let part = truncate_to_width(text, left_budget.saturating_sub(used));
            used += tide_text::display_width(&part);
            if !part.is_empty() {
                spans.push(UiSpan::styled(part, style));
            }
            break;
        }
    }
    if elide {
        let style = segments.last().map_or_else(Default::default, |(_, token)| {
            to_ratatui(theme.style(token))
        });
        spans.push(UiSpan::styled("…".to_owned(), style));
        used += 1;
    }
    if right_w > 0 {
        let gap = width.saturating_sub(used + right_w);
        spans.push(UiSpan::raw(" ".repeat(gap)));
        for (text, token) in &row.right {
            spans.push(UiSpan::styled(text.clone(), to_ratatui(theme.style(token))));
        }
    }
    let line = UiLine::from(spans);
    match wash {
        Some((r, g, b)) => fill_row(
            line.style(ratatui::style::Style::default().bg(Color::Rgb(r, g, b))),
            width,
        ),
        None => line,
    }
}

/// Lines for `rows[start..end]`, applying `highlight` and hover.
fn sidebar_row_lines(
    rows: &[SidebarRow],
    window_start: usize,
    range: std::ops::Range<usize>,
    theme: &Theme,
    highlight: RowHighlight,
    hovered: Option<usize>,
    width: usize,
) -> Vec<UiLine<'static>> {
    let window_end = window_start + rows.len();
    (range.start.max(window_start)..range.end.min(window_end))
        .map(|i| {
            let row = &rows[i - window_start];
            let selected = match highlight {
                // A selection above the carried window can only reach it
                // through continuation lines of an entry the app starts
                // the window at, so nothing above the window is selected.
                RowHighlight::Selected(sel) => {
                    sel >= window_start
                        && (i == sel
                            || (i > sel
                                && rows[sel + 1 - window_start..=i - window_start]
                                    .iter()
                                    .all(|r| r.continuation)))
                }
                RowHighlight::Active => row.is_active,
            };
            let wash = if selected {
                theme.style(style_name::SELECTION_ROW).background
            } else if hovered == Some(i) {
                theme.style(style_name::EXPLORER_HOVER).background
            } else {
                None
            };
            sidebar_row_line(row, theme, width, wash)
        })
        .collect()
}

/// One row of equal-width, centred cells (the Source Control tab bar and
/// the bottom button strip). The active cell is accent-coloured on a
/// selection wash; the others are dim. Geometry comes from
/// `sidebar_cells`, which the mouse handler hits against.
fn cell_row_line(
    cells: &[SidebarCell],
    theme: &Theme,
    sidebar_w: usize,
    terminal_rows: usize,
) -> UiLine<'static> {
    let active_style = to_ratatui(theme.style(style_name::EXPLORER_DIR));
    let idle_style = to_ratatui(theme.style(style_name::STATUS_POSITION));
    let wash = theme
        .style(style_name::SELECTION_ROW)
        .background
        .map(|(r, g, b)| Color::Rgb(r, g, b));
    let mut spans: Vec<UiSpan<'static>> = Vec::new();
    let mut at = 0_usize;
    for (cell, (start, width)) in
        cells
            .iter()
            .zip(sidebar_cells(sidebar_w, terminal_rows, cells.len()))
    {
        if start > at {
            spans.push(UiSpan::raw(" ".repeat(start - at)));
        }
        let text = truncate_to_width(&cell.text, width);
        let used = tide_text::display_width(&text);
        let left = width.saturating_sub(used) / 2;
        let right = width.saturating_sub(used + left);
        let mut style = if cell.active {
            active_style
        } else {
            idle_style
        };
        if cell.active
            && let Some(bg) = wash
        {
            style = style.bg(bg);
        }
        spans.push(UiSpan::styled(
            format!("{}{text}{}", " ".repeat(left), " ".repeat(right)),
            style,
        ));
        at = start + width;
    }
    UiLine::from(spans)
}

/// Draws the sidebar: the main list (file tree / changes / history)
/// under its header row (plain text, or a tab bar), with an optional
/// button strip pinned to the bottom row.
fn draw_sidebar(
    frame: &mut Frame,
    theme: &Theme,
    overlay: &OverlayData,
    area: Rect,
    body: Rect,
    sidebar_w: u16,
) {
    let top = body.y - area.y;
    let sidebar_area = Rect {
        width: sidebar_w,
        height: body.bottom() - area.y,
        ..area
    };
    let sidebar_style = to_ratatui(theme.style(style_name::SIDEBAR_BG));
    let terminal_rows = usize::from(area.height);
    let inset = sidebar_inset(usize::from(sidebar_w), terminal_rows) as u16;
    debug_assert_eq!(inset > 0, top > 0 && sidebar_w >= 12);
    let total_rows = sidebar_rows(terminal_rows);
    let content_y = area.y + pane_top(terminal_rows) as u16;
    let (main_rows, strip_rows) = sidebar_split(total_rows, !overlay.sidebar_strip.is_empty());
    let content_width = sidebar_w.saturating_sub(1 + 2 * inset);
    let main_content = Rect {
        x: area.x + inset,
        y: content_y,
        width: content_width,
        height: main_rows as u16,
    };
    frame.render_widget(Block::default().style(sidebar_style), sidebar_area);
    // The first content row is the header row (blank when
    // `sidebar_header` is empty, a tab bar when `sidebar_tabs` is set);
    // entries occupy the remaining rows. The window is driven solely by
    // the app-owned `sidebar_scroll` — the renderer does NOT snap to
    // the selection.
    let selected = overlay
        .sidebar_selected
        .min(overlay.sidebar_len().saturating_sub(1));
    let capacity = main_rows.saturating_sub(1);
    let len = overlay.sidebar_len();
    let start = overlay.sidebar_scroll.min(len.saturating_sub(capacity));
    let end = start.saturating_add(capacity).min(len);
    let highlight = if overlay.sidebar_focused {
        RowHighlight::Selected(selected)
    } else {
        RowHighlight::Active
    };
    let header = if overlay.sidebar_tabs.is_empty() {
        UiLine::from(UiSpan::styled(
            overlay.sidebar_header.clone(),
            to_ratatui(theme.style(style_name::EXPLORER_HEADER)),
        ))
    } else {
        // Tab cells are positioned in absolute sidebar columns, so they
        // are drawn over the full sidebar width, not the inset content.
        frame.render_widget(
            Paragraph::new(vec![cell_row_line(
                &overlay.sidebar_tabs,
                theme,
                usize::from(sidebar_w),
                terminal_rows,
            )])
            .style(sidebar_style),
            Rect {
                x: area.x,
                y: content_y,
                width: sidebar_w.saturating_sub(1),
                height: 1,
            },
        );
        UiLine::default()
    };
    let mut lines = vec![header];
    lines.extend(sidebar_row_lines(
        &overlay.sidebar,
        overlay.sidebar_window_start,
        start..end,
        theme,
        highlight,
        overlay.sidebar_hovered,
        usize::from(main_content.width),
    ));
    // Sidebar surface fill: empty interior cells get the `sidebar_bg`
    // fill while spans' own fg/bg win. With a tab bar, the header row
    // belongs to it: only the entries below are drawn here.
    if overlay.sidebar_tabs.is_empty() {
        frame.render_widget(Paragraph::new(lines).style(sidebar_style), main_content);
    } else {
        lines.remove(0);
        frame.render_widget(
            Paragraph::new(lines).style(sidebar_style),
            Rect {
                y: main_content.y + 1,
                height: main_content.height.saturating_sub(1),
                ..main_content
            },
        );
    }

    if strip_rows == 0 {
        return;
    }
    let strip_area = Rect {
        x: area.x,
        y: content_y + main_rows as u16,
        width: sidebar_w.saturating_sub(1),
        height: 1,
    };
    let surface = to_ratatui(theme.style(style_name::SURFACE));
    frame.render_widget(Block::default().style(surface), strip_area);
    frame.render_widget(
        Paragraph::new(vec![cell_row_line(
            &overlay.sidebar_strip,
            theme,
            usize::from(sidebar_w),
            terminal_rows,
        )])
        .style(surface),
        strip_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use tide_render_model::{
        DecodedPixels, EmptyStateData, EmptyStateVariant, FindBarData, HelpData, ImageSlot, Line,
        NewFilePromptData, OutlineData, OutlineItem, PaletteData, SidebarRow, Span,
    };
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

    fn link_span(text: &str, destination: &str) -> Span {
        let mut s = span(text, style_name::LINK);
        s.destination = Some(destination.to_owned());
        s
    }

    fn image_slot(
        cols: u16,
        rows: u16,
        pixels: Option<DecodedPixels>,
        alt: &str,
        destination: &str,
    ) -> ImageSlot {
        ImageSlot {
            source: SourceRange::point(ByteOffset(0)),
            destination: destination.to_owned(),
            alt: alt.to_owned(),
            line_start: 0,
            col_offset: 0,
            cols,
            rows,
            pixels,
        }
    }

    fn model_with_slot(lines: Vec<Line>, slot: ImageSlot) -> RenderModel {
        let mut m = model_with(lines, 40);
        m.images.push(slot);
        m
    }

    fn two_by_two_pixels() -> DecodedPixels {
        DecodedPixels {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, //
                0, 255, 0, 128, //
                0, 0, 255, 255, //
                10, 20, 30, 255,
            ],
        }
    }

    fn rgba_pixels(width: u32, height: u32, pixels: &[[u8; 4]]) -> DecodedPixels {
        DecodedPixels {
            width,
            height,
            rgba: pixels.iter().flatten().copied().collect(),
        }
    }

    fn buffer_for_pixel_slot(
        pixels: DecodedPixels,
        cols: u16,
        rows: u16,
        theme: &Theme,
    ) -> ratatui::buffer::Buffer {
        let model = model_with_slot(
            vec![Line::new(); usize::from(rows)],
            image_slot(cols, rows, Some(pixels), "", "img.png"),
        );
        let overlay = OverlayData::default();
        draw_with(TestBackend::new(20, 4), &model, theme, &params(&overlay))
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
    fn find_bar_overrides_status_row() {
        let model = model_with(vec![Line::new()], 20);
        let overlay = OverlayData {
            find: Some(FindBarData {
                query: "abc".to_owned(),
                match_count: 5,
                current: Some(1),
            }),
            ..Default::default()
        };
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        let status_row = row_text(&buffer, 3, 20);
        assert!(status_row.contains("/abc  [2/5]"), "{status_row:?}");
        assert!(!status_row.contains("saved"), "{status_row:?}");
    }

    #[test]
    fn default_status_segments_parse_default_format_and_preserve_bytes() {
        // The exact `tide-app` `default_status` shape (view.rs):
        // "{name}{modified}  Ln {line}, Col {col}  {mode}{hints}".
        let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
            (
                "notes.md [+]  Ln 3, Col 7  NORMAL",
                vec![
                    ("notes.md", style_name::STATUS_FILE),
                    (" [+]", style_name::STATUS_MODIFIED),
                    ("  Ln 3, Col 7", style_name::STATUS_POSITION),
                    ("  NORMAL", style_name::MODE_NORMAL),
                ],
            ),
            (
                "[No Name]  Ln 1, Col 1  INSERT",
                vec![
                    ("[No Name]", style_name::STATUS_FILE),
                    ("  Ln 1, Col 1", style_name::STATUS_POSITION),
                    ("  INSERT", style_name::MODE_INSERT),
                ],
            ),
            (
                "big.md  Ln 12, Col 345  INSERT  [plain: Markdown exceeds 200000-byte limit]",
                vec![
                    ("big.md", style_name::STATUS_FILE),
                    ("  Ln 12, Col 345", style_name::STATUS_POSITION),
                    ("  INSERT", style_name::MODE_INSERT),
                    (
                        "  [plain: Markdown exceeds 200000-byte limit]",
                        style_name::STATUS_POSITION,
                    ),
                ],
            ),
            (
                "img.png [+]  Ln 1, Col 1  NORMAL  [image preview: p: toggle preview/source — compressed, preview only]  Badges: online (example.com) · b to change",
                vec![
                    ("img.png", style_name::STATUS_FILE),
                    (" [+]", style_name::STATUS_MODIFIED),
                    ("  Ln 1, Col 1", style_name::STATUS_POSITION),
                    ("  NORMAL", style_name::MODE_NORMAL),
                    (
                        "  [image preview: p: toggle preview/source — compressed, preview only]  Badges: online (example.com) · b to change",
                        style_name::STATUS_POSITION,
                    ),
                ],
            ),
            (
                "café-日本.md  Ln 2, Col 3  NORMAL",
                vec![
                    ("café-日本.md", style_name::STATUS_FILE),
                    ("  Ln 2, Col 3", style_name::STATUS_POSITION),
                    ("  NORMAL", style_name::MODE_NORMAL),
                ],
            ),
        ];
        for (input, expected) in cases {
            let segments = default_status_segments(input).unwrap_or_else(|| panic!("{input:?}"));
            // Byte preservation: segments concatenate to the input.
            let joined: String = segments.iter().map(|(text, _)| *text).collect();
            assert_eq!(joined, input, "segments must reproduce {input:?}");
            assert_eq!(segments, expected, "segments for {input:?}");
        }
    }

    #[test]
    fn default_status_segments_fallback_on_non_default_shapes() {
        for input in [
            "",
            "Saved",
            "Badges: online (example.com)",
            "notes.md  Ln 1, Col 1",
            "notes.md  Ln 0, Col 1  NORMAL",
            "notes.md  Ln 01, Col 1  NORMAL",
            "a  Ln 1, Col 1  Ln 2, Col 2  NORMAL",
            "weird  NORMAL path.md  Ln 1, Col 1  NORMAL",
            "notes.md  Ln 1, Col 1  NORMAL trailing junk",
            " [+]  Ln 1, Col 1  NORMAL",
        ] {
            assert_eq!(default_status_segments(input), None, "{input:?}");
        }
        // Huge digit runs: lexical check only, never panics.
        let huge = format!("x.md  Ln {}, Col 1  NORMAL", "9".repeat(500));
        let segments = default_status_segments(&huge).expect("lexical digits");
        let joined: String = segments.iter().map(|(text, _)| *text).collect();
        assert_eq!(joined, huge);
    }

    #[test]
    fn status_row_default_format_uses_segment_styles_on_surface() {
        use ratatui::style::{Color, Modifier};
        let theme = Theme::dark();
        let rgb = |token: &str| {
            let c = theme.style(token).foreground.expect("fg");
            Color::Rgb(c.0, c.1, c.2)
        };
        let surface_bg = {
            let c = theme.style(style_name::STATUS_BAR).background.expect("bg");
            Color::Rgb(c.0, c.1, c.2)
        };
        let status = "notes.md [+]  Ln 3, Col 7  NORMAL";
        let model = model_with(vec![Line::new()], 48);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.status = status;
        let buffer = draw_with(TestBackend::new(48, 4), &model, &theme, &p);
        let row = row_text(&buffer, 3, 48);
        assert!(row.starts_with(" NORMAL  notes.md [+]"), "{row:?}");
        assert!(row.ends_with("Ln 3, Col 7 "), "{row:?}");
        let x = |needle: &str| u16::try_from(row.find(needle).expect(needle)).expect("x");
        assert_eq!(buffer[(x("notes.md"), 3)].fg, rgb(style_name::STATUS_FILE));
        assert_eq!(
            buffer[(x("[+]"), 3)].fg,
            rgb(style_name::STATUS_MODIFIED),
            "[+] takes the accent modified style"
        );
        assert!(
            buffer[(x("[+]"), 3)].modifier.contains(Modifier::BOLD),
            "modified marker is bold"
        );
        assert_eq!(buffer[(x("Ln 3"), 3)].fg, rgb(style_name::STATUS_POSITION));
        assert_eq!(buffer[(x("NORMAL"), 3)].bg, rgb(style_name::MODE_NORMAL));
        assert_eq!(buffer[(x("notes.md"), 3)].bg, surface_bg);
        assert_eq!(buffer[(47, 3)].bg, surface_bg);
    }

    #[test]
    fn status_row_transient_message_is_single_span_on_surface() {
        let theme = Theme::dark();
        let surface = theme.style(style_name::STATUS_BAR);
        let model = model_with(vec![Line::new()], 20);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.status = "Saved";
        assert_eq!(default_status_segments(p.status), None);
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &p);
        assert!(row_text(&buffer, 3, 20).starts_with("Saved"));
        let cell = &buffer[(0, 3)];
        let (fg, bg) = (
            surface.foreground.expect("fg"),
            surface.background.expect("bg"),
        );
        assert_eq!(cell.fg, ratatui::style::Color::Rgb(fg.0, fg.1, fg.2));
        assert_eq!(cell.bg, ratatui::style::Color::Rgb(bg.0, bg.1, bg.2));
    }

    #[test]
    fn find_query_uses_empty_key_accent_and_count_stays_text() {
        use ratatui::style::{Color, Modifier};
        let theme = Theme::dark();
        let accent = theme.style(style_name::EMPTY_KEY);
        let (accent_fg, surface_bg) = (
            accent.foreground.expect("accent fg"),
            theme
                .style(style_name::STATUS_BAR)
                .background
                .expect("surface bg"),
        );
        let model = model_with(vec![Line::new()], 20);
        let overlay = OverlayData {
            find: Some(FindBarData {
                query: "abc".to_owned(),
                match_count: 5,
                current: Some(1),
            }),
            ..Default::default()
        };
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &p);
        let row = row_text(&buffer, 3, 20);
        assert!(row.contains("/abc  [2/5]"), "{row:?}");
        assert_eq!(
            buffer[(1, 3)].fg,
            Color::Rgb(accent_fg.0, accent_fg.1, accent_fg.2),
            "find query takes the accent fg"
        );
        assert!(
            buffer[(1, 3)].modifier.contains(Modifier::BOLD),
            "empty_key query is bold"
        );
        assert_eq!(
            buffer[(1, 3)].bg,
            Color::Rgb(surface_bg.0, surface_bg.1, surface_bg.2),
            "query sits on the surface fill"
        );
        let count_x = u16::try_from(row.find("[2/5]").expect("[2/5]")).expect("x");
        let text_fg = theme.style(style_name::TEXT).foreground.expect("text fg");
        assert_eq!(
            buffer[(count_x, 3)].fg,
            Color::Rgb(text_fg.0, text_fg.1, text_fg.2),
            "[n/m] segment stays text"
        );
    }

    #[test]
    fn newfile_query_uses_empty_key_accent_label_stays_text() {
        use ratatui::style::Color;
        let theme = Theme::dark();
        let fg_of = |token: &str| {
            let c = theme.style(token).foreground.expect("fg");
            Color::Rgb(c.0, c.1, c.2)
        };
        let model = model_with(vec![Line::new()], 40);
        let overlay = OverlayData {
            newfile: Some(NewFilePromptData {
                label: "New file:".to_owned(),
                query: "./untitled.md".to_owned(),
            }),
            ..Default::default()
        };
        let buffer = draw_with(TestBackend::new(40, 4), &model, &theme, &params(&overlay));
        let row = row_text(&buffer, 3, 40);
        assert!(row.contains("New file: ./untitled.md█"), "{row:?}");
        assert_eq!(
            buffer[(0, 3)].fg,
            fg_of(style_name::TEXT),
            "label stays text"
        );
        let query_x = u16::try_from(row.find("./untitled").expect("query")).expect("x");
        assert_eq!(
            buffer[(query_x, 3)].fg,
            fg_of(style_name::EMPTY_KEY),
            "query/entry takes the accent"
        );
        let cursor_x = u16::try_from(row.find('█').expect("cursor")).expect("x");
        assert_eq!(
            buffer[(cursor_x, 3)].fg,
            fg_of(style_name::EMPTY_KEY),
            "cursor block belongs to the entry segment"
        );
    }

    #[test]
    fn document_focus_highlights_open_file_through_end_of_row() {
        let model = model_with(vec![Line::new()], 60);
        let mut active = SidebarRow::plain("open.md");
        active.is_active = true;
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("other.md"), active],
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 5),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_ne!(buffer[(0, 1)].bg, buffer[(0, 2)].bg);
        assert_eq!(buffer[(0, 2)].bg, buffer[(18, 2)].bg);
    }

    #[test]
    fn compact_status_preserves_mode_modified_marker_and_filename_tail() {
        let theme = Theme::dark();
        let parts = default_status_segments("/very/long/路径/日本.md [+]  Ln 2, Col 4  INSERT")
            .expect("status");
        for width in 1..120 {
            let line = document_status(&parts, width, &theme);
            let text = line.to_string();
            if width >= 18 {
                assert!(text.starts_with(" INSERT "));
                assert!(text.contains("[+]"));
                assert!(tide_text::display_width(&text) <= width);
            }
            if width >= 22 {
                assert!(text.contains("日本.md"));
            }
        }
    }

    #[test]
    fn sidebar_selected_row_uses_selection_row_and_sidebar_fill() {
        use ratatui::style::Color;
        // Distinctive colours per token so a resolution mix-up
        // (selection vs selection_row vs hover vs sidebar fill)
        // cannot pass by coincidence — the built-ins share the
        // selection/selection_row values.
        let theme = Theme::dark()
            .with_style(
                style_name::SELECTION,
                Style::new(None, Some((1, 1, 1)), Attributes::empty()),
            )
            .with_style(
                style_name::SELECTION_ROW,
                Style::new(None, Some((7, 8, 9)), Attributes::empty()),
            )
            .with_style(
                style_name::EXPLORER_HOVER,
                Style::new(None, Some((10, 11, 12)), Attributes::empty()),
            )
            .with_style(
                style_name::SIDEBAR_BG,
                Style::new(None, Some((4, 5, 6)), Attributes::empty()),
            );
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md"), SidebarRow::plain("b.md")],
            sidebar_selected: 1,
            sidebar_focused: true,
            sidebar_hovered: Some(0),
            ..Default::default()
        };
        let buffer = draw_with(TestBackend::new(60, 6), &model, &theme, &params(&overlay));
        assert_eq!(
            buffer[(0, 2)].bg,
            Color::Rgb(7, 8, 9),
            "selected row uses selection_row, not selection"
        );
        assert_eq!(
            buffer[(0, 1)].bg,
            Color::Rgb(10, 11, 12),
            "hovered non-selected row uses explorer_hover"
        );
        assert_eq!(
            buffer[(15, 1)].bg,
            Color::Rgb(10, 11, 12),
            "explorer_hover fills the row beyond the filename"
        );
        assert_eq!(
            buffer[(5, 4)].bg,
            Color::Rgb(4, 5, 6),
            "rows below the entries take the sidebar_bg fill"
        );
    }

    #[test]
    fn find_bar_shows_no_matches_and_zero_position() {
        let model = model_with(vec![Line::new()], 20);
        // No current match (e.g. just cycled past a recompute) with
        // matches present renders position 0, not 1.
        let overlay = OverlayData {
            find: Some(FindBarData {
                query: "ab".to_owned(),
                match_count: 3,
                current: None,
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let status_row = row_text(&buffer, 3, 20);
        assert!(status_row.contains("/ab  [0/3]"), "{status_row:?}");

        let overlay = OverlayData {
            find: Some(FindBarData {
                query: "zzz".to_owned(),
                match_count: 0,
                current: None,
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let status_row = row_text(&buffer, 3, 20);
        assert!(status_row.contains("/zzz  [no matches]"), "{status_row:?}");
    }

    #[test]
    fn find_bar_not_drawn_on_single_row_frame() {
        let model = model_with(vec![Line::with_spans(vec![span("Hello", "text")])], 20);
        let overlay = OverlayData {
            find: Some(FindBarData {
                query: "zzz".to_owned(),
                match_count: 0,
                current: None,
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(20, 1),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row0 = row_text(&buffer, 0, 20);
        assert!(row0.contains("Hello"), "{row0:?}");
        assert!(!row0.contains("zzz"), "no status row on a 1-row frame");
    }

    #[test]
    fn newfile_prompt_overrides_status_row_with_label_query_and_cursor_block() {
        let model = model_with(vec![Line::new()], 40);
        let overlay = OverlayData {
            newfile: Some(NewFilePromptData {
                label: "New file:".to_owned(),
                query: "./untitled.md".to_owned(),
            }),
            ..Default::default()
        };
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(40, 4), &model, &Theme::dark(), &p);
        let status_row = row_text(&buffer, 3, 40);
        assert!(
            status_row.contains("New file: ./untitled.md█"),
            "{status_row:?}"
        );
        assert!(!status_row.contains("saved"), "{status_row:?}");
    }

    #[test]
    fn newfile_prompt_hidden_when_none_and_status_row_shows() {
        let model = model_with(vec![Line::new()], 40);
        let overlay = OverlayData::default();
        assert_eq!(overlay.newfile, None);
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(40, 4), &model, &Theme::dark(), &p);
        let status_row = row_text(&buffer, 3, 40);
        assert!(status_row.contains("saved"), "{status_row:?}");
        assert!(!status_row.contains("New file:"), "{status_row:?}");
        assert!(!status_row.contains('█'), "{status_row:?}");
    }

    #[test]
    fn newfile_prompt_long_query_shows_tail_with_ellipsis_and_never_panics() {
        let model = model_with(vec![Line::new()], 20);
        let overlay = OverlayData {
            newfile: Some(NewFilePromptData {
                label: "Save as:".to_owned(),
                // Multi-byte graphemes plus a long head: the visible
                // window must be the tail (editing is at the end),
                // cut on grapheme boundaries, within the row.
                query: "éééééééééééévery/long/path/end.md".to_owned(),
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let status_row = row_text(&buffer, 3, 20);
        assert!(status_row.contains("Save as:"), "{status_row:?}");
        assert!(
            status_row.contains('…'),
            "ellipsis marks the drop: {status_row:?}"
        );
        assert!(
            status_row.contains("end.md█"),
            "tail + cursor: {status_row:?}"
        );
        assert_eq!(
            status_row.chars().count(),
            20,
            "row fills exactly: {status_row:?}"
        );

        // Degenerate widths: label alone may fill (or exceed) the
        // row; drawing must simply not panic and stay in bounds.
        for width in [1_u16, 2, 3, 5, 9, 10] {
            let buffer = draw_with(
                TestBackend::new(width, 4),
                &model,
                &Theme::dark(),
                &params(&overlay),
            );
            let _ = row_text(&buffer, 3, width);
        }
    }

    #[test]
    fn newfile_prompt_not_drawn_on_single_row_frame() {
        let model = model_with(vec![Line::with_spans(vec![span("Hello", "text")])], 20);
        let overlay = OverlayData {
            newfile: Some(NewFilePromptData {
                label: "New file:".to_owned(),
                query: "untitled.md".to_owned(),
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(20, 1),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row0 = row_text(&buffer, 0, 20);
        assert!(row0.contains("Hello"), "{row0:?}");
        assert!(!row0.contains("untitled"), "no status row on a 1-row frame");
    }

    fn empty_data() -> EmptyStateData {
        EmptyStateData {
            variant: EmptyStateVariant::EmptyFolder,
            root_label: ".".to_owned(),
            title: "Tide".to_owned(),
            tagline: "Markdown-first terminal workspace".to_owned(),
            footer: ". — empty folder".to_owned(),
            hints: vec![
                ("Type".to_owned(), "Start writing".to_owned()),
                ("Ctrl+N".to_owned(), "New file".to_owned()),
                ("F1".to_owned(), "Help".to_owned()),
                ("Ctrl+C".to_owned(), "Quit".to_owned()),
            ],
            icons: true,
            one_line: "Tide — type to write · Ctrl+N new · F1 help · Ctrl+C quit".to_owned(),
        }
    }

    fn joined_rows(buffer: &ratatui::buffer::Buffer, width: u16, height: u16) -> String {
        (0..height)
            .map(|y| row_text(buffer, y, width))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn tall_frame_insets_the_panes_and_footer() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 80);
        let overlay = OverlayData {
            sidebar_header: "Workspace".into(),
            sidebar: vec![SidebarRow::plain("note.md")],
            ..Default::default()
        };
        let theme = Theme::dark();
        let frame = FrameParams {
            status: "untitled",
            ..params(&overlay)
        };
        let buffer = draw_with(TestBackend::new(80, 24), &model, &theme, &frame);
        let body = body_rect(Rect::new(0, 0, 80, 24), true);
        // Row 0 is the tab bar and row 1 a blank margin for the editor
        // (content starts on row 2); the sidebar starts one row higher,
        // right under the tab bar row, so it shows no extra gap.
        assert_eq!(body.y, 2);
        assert!(!row_text(&buffer, 0, 80).contains("BODY"));
        assert!(!row_text(&buffer, 1, 80).contains("BODY"));
        assert!(row_text(&buffer, 1, 80).starts_with("  Workspace"));
        assert!(row_text(&buffer, 2, 80).starts_with("  note.md"));
        assert!(row_text(&buffer, 2, 80).contains("BODY"));
        assert_eq!(body.bottom(), 21);
        // The footer spans the whole frame, under the sidebar, with a
        // blank row above and below its text.
        assert!(row_text(&buffer, 22, 80).starts_with("  untitled"));
        for row in [21, 23] {
            assert_eq!(row_text(&buffer, row, 80), " ".repeat(80));
        }
        for row in 21..24 {
            assert_eq!(buffer[(0, row)].bg, buffer[(body.x, row)].bg);
        }
        assert_ne!(buffer[(0, 20)].bg, buffer[(0, 21)].bg);
    }

    #[test]
    fn sidebar_tabs_and_strip_draw_centred_cells_and_right_aligned_counts() {
        let seg = |t: &str, s: &str| (t.to_owned(), s.to_owned());
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 80);
        let file_row = SidebarRow {
            segments: vec![
                seg("    app.rs", "text"),
                seg("  crates/very/long/directory/name", "text"),
            ],
            right: vec![seg("+17", "status_msg_ok"), seg(" -0 ", "status_msg_err")],
            droppable_tail: 1,
            ..SidebarRow::default()
        };
        let cell = |text: &str, active: bool| SidebarCell {
            text: text.to_owned(),
            active,
        };
        let overlay = OverlayData {
            sidebar: vec![file_row],
            sidebar_tabs: vec![cell("Changes 1", true), cell("History", false)],
            sidebar_strip: vec![cell("F", false), cell("G", true), cell("O", false)],
            ..Default::default()
        };
        let theme = Theme::dark();
        let buffer = draw_with(TestBackend::new(80, 30), &model, &theme, &params(&overlay));
        let w = sidebar_width_sized(80, true, None);
        // Tabs sit on the header row (sidebar starts at pane_top = 1).
        let tabs = row_text(&buffer, 1, 80);
        assert!(
            tabs.contains("Changes 1") && tabs.contains("History"),
            "{tabs:?}"
        );
        let cells = sidebar_cells(w, 30, 2);
        let history_at = tabs.find("History").expect("history");
        assert!(history_at >= cells[1].0, "{history_at} vs {cells:?}");
        // The strip is the last sidebar row; its active cell is washed.
        let (main_rows, strip_rows) = sidebar_split(sidebar_rows(30), true);
        assert_eq!(strip_rows, 1);
        let strip_y = (1 + main_rows) as u16;
        let strip = row_text(&buffer, strip_y, 80);
        let strip_cells = sidebar_cells(w, 30, 3);
        for (glyph, (start, width)) in ["F", "G", "O"].iter().zip(&strip_cells) {
            let col = strip.find(glyph).expect("glyph");
            assert!(col >= *start && col < start + width, "{glyph} at {col}");
        }
        let g_col = strip.find('G').expect("G") as u16;
        assert_ne!(
            buffer[(g_col, strip_y)].bg,
            buffer[(strip_cells[0].0 as u16, strip_y)].bg
        );
        // Counts hug the right edge; the directory is dropped first.
        let file_line: String = row_text(&buffer, 2, 80).chars().take(w).collect();
        assert!(file_line.contains("app.rs"), "{file_line:?}");
        assert!(file_line.contains("+17 -0"), "{file_line:?}");
    }

    #[test]
    fn empty_state_centred_at_80x24() {
        let model = model_with(vec![Line::new()], 80);
        let overlay = OverlayData {
            empty_state: Some(empty_data()),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(80, 24),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all = joined_rows(&buffer, 80, 24);
        assert!(all.contains("Markdown-first terminal workspace"), "\n{all}");
        assert!(all.contains("Ctrl+N"), "\n{all}");
        assert!(all.contains("New file"), "\n{all}");
        assert!(all.contains("empty folder"), "\n{all}");
        let shortcut_row = |key: &str| {
            (0..24_u16)
                .map(|y| row_text(&buffer, y, 80))
                .find(|row| row.trim_end().ends_with(key))
                .expect("shortcut row")
        };
        let file = shortcut_row("Ctrl+N");
        let help = shortcut_row("F1");
        assert!(file.trim_start().starts_with("  New file"));
        assert!(help.trim_start().starts_with("  Help"));
        assert_eq!(
            file.trim_end().chars().count(),
            help.trim_end().chars().count()
        );
        let width = TIDE_WORDMARK_WIDTH;
        let left = (80 - width as u16) / 2;
        let indent = " ".repeat(usize::from(left));
        let title_row = (0..24_u16)
            .find(|&y| row_text(&buffer, y, 80).contains('█'))
            .expect("top of the wordmark");
        assert!(title_row > 0);
        // Solid faces and outline glyphs use different colours.
        assert_ne!(
            buffer[(left, title_row)].fg,
            buffer[(left + 8, title_row)].fg
        );
        for (offset, row) in (0_u16..).zip(TIDE_WORDMARK) {
            assert_eq!(row.chars().count(), width);
            assert!(
                row_text(&buffer, title_row + offset, 80).starts_with(&format!("{indent}{row}"))
            );
        }
    }

    #[test]
    fn empty_state_uses_plain_title_when_wordmark_would_not_fit() {
        let overlay = OverlayData {
            empty_state: Some(empty_data()),
            ..Default::default()
        };
        for (width, height) in [(80_u16, 10_u16), (60, 11)] {
            let model = model_with(vec![Line::new()], usize::from(width));
            let buffer = draw_with(
                TestBackend::new(width, height),
                &model,
                &Theme::dark(),
                &params(&overlay),
            );
            let all = joined_rows(&buffer, width, height);
            assert!(all.contains("Tide"), "\n{all}");
            assert!(all.contains("Ctrl+N"), "\n{all}");
            assert!(all.contains("empty folder"), "\n{all}");
            assert!(!all.contains('█'), "\n{all}");
        }
    }

    #[test]
    fn empty_state_one_line_fallback_at_30x5() {
        let model = model_with(vec![Line::new()], 30);
        let overlay = OverlayData {
            empty_state: Some(empty_data()),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(30, 5),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all = joined_rows(&buffer, 30, 5);
        assert!(all.contains("Tide"), "\n{all}");
        assert!(all.contains("Ctrl+N"), "\n{all}");
        assert!(
            !all.contains("Markdown-first"),
            "full block collapsed: \n{all}"
        );
    }

    #[test]
    fn empty_state_and_help_never_panic_at_degenerate_sizes() {
        let model = model_with(vec![Line::new()], 1);
        for (w, h) in [(1_u16, 1_u16), (20, 1), (1, 5), (2, 2)] {
            let overlay = OverlayData {
                empty_state: Some(empty_data()),
                help: Some(HelpData {
                    rows: vec![("Ctrl+N".to_owned(), "New file".to_owned())],
                    selected: 0,
                    scroll_offset: 0,
                }),
                ..Default::default()
            };
            let buffer = draw_with(
                TestBackend::new(w, h),
                &model,
                &Theme::dark(),
                &params(&overlay),
            );
            let _ = joined_rows(&buffer, w, h);
        }
    }

    #[test]
    fn help_box_draws_title_and_rows() {
        let model = model_with(vec![Line::new()], 80);
        let overlay = OverlayData {
            help: Some(HelpData {
                rows: vec![
                    ("Ctrl+N".to_owned(), "New file".to_owned()),
                    ("Ctrl+C".to_owned(), "Quit".to_owned()),
                ],
                selected: 0,
                scroll_offset: 0,
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(80, 24),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all = joined_rows(&buffer, 80, 24);
        assert!(all.contains("Keys"), "\n{all}");
        assert!(all.contains("Ctrl+N"), "\n{all}");
        assert!(all.contains("Quit"), "\n{all}");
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
    fn explicit_colours_override_theme_and_bold_unions() {
        use ratatui::style::{Color, Modifier};
        use tide_theme::{Attributes, Style};

        // Theme style conflicts on fg/bg and carries ITALIC; the
        // span's explicit fg/bg must win, bold must union in, and
        // the theme's italic must survive.
        let theme = Theme::dark().with_style(
            style_name::TEXT,
            Style::new(Some((1, 2, 3)), Some((4, 5, 6)), Attributes::ITALIC),
        );
        let mut coloured = span("hi", style_name::TEXT).with_colours(
            Some((200, 10, 20)),
            Some((10, 20, 200)),
            true,
        );
        coloured.styles = vec![style_name::TEXT.to_owned()];
        let model = model_with(vec![Line::with_spans(vec![coloured])], 20);
        let overlay = OverlayData::default();
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &params(&overlay));
        for x in 0..2_u16 {
            let cell = &buffer[(x, 0)];
            assert_eq!(cell.fg, Color::Rgb(200, 10, 20), "cell {x} fg");
            assert_eq!(cell.bg, Color::Rgb(10, 20, 200), "cell {x} bg");
            assert!(
                cell.modifier.contains(Modifier::BOLD | Modifier::ITALIC),
                "cell {x} modifier {:?} must union explicit BOLD with theme ITALIC",
                cell.modifier
            );
        }
    }

    #[test]
    fn selection_background_still_overrides_explicit_bg() {
        use ratatui::style::Color;

        // A selected run keeps the theme selection colours even
        // though the span carries explicit fg/bg.
        let theme = Theme::dark();
        let sel_bg = theme.style(style_name::SELECTION).background;
        let mut selected = span("hi", style_name::SELECTION).with_colours(
            Some((200, 10, 20)),
            Some((10, 20, 200)),
            true,
        );
        selected.styles = vec![style_name::SELECTION.to_owned()];
        let model = model_with(vec![Line::with_spans(vec![selected])], 20);
        let overlay = OverlayData::default();
        let buffer = draw_with(TestBackend::new(20, 4), &model, &theme, &params(&overlay));
        assert_eq!(
            buffer[(0, 0)].bg,
            Color::Rgb(
                sel_bg.expect("selection bg").0,
                sel_bg.expect("selection bg").1,
                sel_bg.expect("selection bg").2
            ),
            "selection bg must win over explicit bg"
        );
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
    fn sidebar_shifts_body_uses_independent_scroll_and_highlights_it() {
        // FLIPPED from `sidebar_shifts_body_windows_to_selection_…`:
        // row 0 of the sidebar is now always the header row (blank
        // here), so `a.md` moves row 0 → row 1 and selected `b.md`
        // row 1 → row 2; and the renderer no longer windows to the
        // selection — the app-owned `sidebar_scroll` alone decides
        // the window (see the deep-selection assertions below).
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md"), SidebarRow::plain("b.md")],
            sidebar_selected: 1,
            sidebar_focused: true,
            palette: None,
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row0 = row_text(&buffer, 0, 60);
        // BODY still starts at row 0, shifted right by the sidebar
        // (60/3 = 20 cells); the blank header row holds no entry.
        assert!(row0.contains("BODY"), "{row0:?}");
        assert!(row0.find("BODY").expect("body") >= 20, "{row0:?}");
        assert!(!row0.contains("a.md"), "header row reserved: {row0:?}");
        assert!(row_text(&buffer, 1, 60).contains("a.md"));
        assert!(row_text(&buffer, 2, 60).contains("b.md"));
        // Selected sidebar row (b.md, now display row 2) carries the
        // selection background.
        let sel_bg = Theme::dark()
            .style(style_name::SELECTION)
            .background
            .expect("bg");
        let sel_color = ratatui::style::Color::Rgb(sel_bg.0, sel_bg.1, sel_bg.2);
        assert_eq!(buffer[(0, 2)].bg, sel_color);
        assert_ne!(buffer[(0, 1)].bg, buffer[(0, 2)].bg);

        // Deep selection: 20 rows, height 4 (body 3, entry capacity
        // 2). FLIPPED: with `sidebar_scroll = 0` the selected row-15
        // is NOT drawn (the renderer no longer snaps the window to
        // the selection; the app owns scroll adjustments).
        let deep = OverlayData {
            sidebar: (0..20)
                .map(|i| SidebarRow::plain(format!("row-{i:02}.md")))
                .collect(),
            sidebar_selected: 15,
            sidebar_focused: true,
            palette: None,
            ..Default::default()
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
            !all.contains("row-15.md"),
            "scroll=0 must not snap to selection:\n{all}"
        );
        assert!(all.contains("row-00.md"), "first rows drawn:\n{all}");

        // With `sidebar_scroll = 14` the window is rows 14..16
        // (below the header), so the deep selected row is drawn.
        let deep_scrolled = OverlayData {
            sidebar_scroll: 14,
            ..deep.clone()
        };
        let buffer = draw_with(
            TestBackend::new(40, 4),
            &model,
            &Theme::dark(),
            &params(&deep_scrolled),
        );
        let all: String = (0..4u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.contains("row-15.md") && all.contains("row-14.md"),
            "scrolled window rows 14-15 missing:\n{all}"
        );
        assert!(!all.contains("row-00.md"), "row-00 scrolled out:\n{all}");
    }

    #[test]
    fn sidebar_header_row_renders_text_in_explorer_header_style() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md")],
            sidebar_selected: 0,
            sidebar_header: "Files".to_owned(),
            palette: None,
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert!(row_text(&buffer, 0, 60).contains("Files"));
        assert!(row_text(&buffer, 1, 60).contains("a.md"));
        let header_fg = Theme::dark()
            .style(style_name::EXPLORER_HEADER)
            .foreground
            .expect("header fg");
        assert_eq!(
            buffer[(0, 0)].fg,
            ratatui::style::Color::Rgb(header_fg.0, header_fg.1, header_fg.2)
        );
    }

    #[test]
    fn sidebar_divider_unfocused_and_focused_at_last_sidebar_column() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let base = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md"), SidebarRow::plain("b.md")],
            sidebar_selected: 0,
            palette: None,
            ..Default::default()
        };
        // Auto width at 60 cells is 20. The divider separates the
        // panes in the three body rows and stops above the footer.
        let unfocused = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&base),
        );
        let divider_fg = Theme::dark()
            .style(style_name::EXPLORER_DIVIDER)
            .foreground
            .expect("divider fg");
        let divider_color = ratatui::style::Color::Rgb(divider_fg.0, divider_fg.1, divider_fg.2);
        let focused_fg_token = Theme::dark()
            .style(style_name::EXPLORER_DIVIDER_FOCUSED)
            .foreground
            .expect("focused divider fg");
        let focused_color =
            ratatui::style::Color::Rgb(focused_fg_token.0, focused_fg_token.1, focused_fg_token.2);
        // Unfocused uses the quiet token, not the focused one.
        assert_ne!(divider_color, focused_color);
        for y in 0..3_u16 {
            assert_eq!(unfocused[(19, y)].symbol(), "│", "row {y}");
            assert_eq!(unfocused[(19, y)].fg, divider_color, "row {y}");
            assert_ne!(unfocused[(19, y)].fg, focused_color, "row {y}");
        }

        assert_ne!(unfocused[(19, 3)].symbol(), "│", "footer row");

        let focused_overlay = OverlayData {
            sidebar_focused: true,
            ..base.clone()
        };
        let focused = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&focused_overlay),
        );
        for y in 0..3_u16 {
            assert_eq!(focused[(19, y)].symbol(), "┃", "row {y}");
            assert_eq!(focused[(19, y)].fg, focused_color, "row {y}");
            // The focused token is a plain muted hairline: no bold.
            assert!(
                !focused[(19, y)]
                    .modifier
                    .contains(ratatui::style::Modifier::BOLD),
                "row {y}: {:?}",
                focused[(19, y)].modifier
            );
        }
    }

    #[test]
    fn body_scrollbar_appears_only_when_content_overflows() {
        let overlay = OverlayData::default();
        // 3 content rows in a 3-row body (terminal height 4): it
        // fits, so the last body column keeps the text drawn there.
        let fits = model_with(
            vec![
                Line::with_spans(vec![span("0123456789", "text")]),
                Line::new(),
                Line::new(),
            ],
            10,
        );
        let buffer = draw_with(
            TestBackend::new(10, 4),
            &fits,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 0, 10), "0123456789");
        assert_eq!(buffer[(9, 0)].symbol(), "9");

        // 100 lines: the last body column is reserved for the
        // scrollbar (thumb at the top for scroll 0), so the 10th
        // character is overwritten by design.
        let overflowing = model_with(
            std::iter::once(Line::with_spans(vec![span("0123456789", "text")]))
                .chain((1..100).map(|_| Line::new()))
                .collect(),
            10,
        );
        let buffer = draw_with(
            TestBackend::new(10, 4),
            &overflowing,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(buffer[(8, 0)].symbol(), "8");
        assert_eq!(buffer[(9, 0)].symbol(), "█");
        assert_eq!(buffer[(9, 1)].symbol(), "│");
        assert_eq!(buffer[(9, 2)].symbol(), "│");
        // Never the status row.
        assert_ne!(buffer[(9, 3)].symbol(), "│");
        assert_ne!(buffer[(9, 3)].symbol(), "█");
    }

    #[test]
    fn tab_bar_draws_in_the_gutter_row_right_of_the_sidebar() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 80);
        let tab = |label: &str, dirty: bool, active: bool| tide_render_model::TabItem {
            label: label.to_owned(),
            label_width: label.chars().count(),
            dirty,
            active,
        };
        let overlay = OverlayData {
            sidebar_header: "Workspace".into(),
            sidebar: vec![SidebarRow::plain("note.md")],
            tabs: vec![tab("a.md", false, false), tab("b.rs", true, true)],
            ..Default::default()
        };
        let theme = Theme::dark();
        let buffer = draw_with(TestBackend::new(80, 24), &model, &theme, &params(&overlay));
        let body = body_rect(Rect::new(0, 0, 80, 24), true);
        let top = row_text(&buffer, 0, 80);
        let left: String = top.chars().take(usize::from(body.x)).collect();
        let bar: String = top.chars().skip(usize::from(body.x)).collect();
        assert!(
            left.replace('│', " ").trim().is_empty(),
            "nothing above the sidebar: {left:?}"
        );
        assert!(bar.starts_with(" a.md × "), "{bar:?}");
        assert!(bar.contains(" b.rs ● "), "{bar:?}");
        // The active tab sits on the surface fill, the inactive one does not.
        assert_ne!(buffer[(body.x + 1, 0)].bg, buffer[(body.x + 9, 0)].bg);
        // Short terminals have no gutter row, so no tab bar.
        let short = draw_with(TestBackend::new(80, 12), &model, &theme, &params(&overlay));
        assert!(!row_text(&short, 0, 80).contains("a.md"));
    }

    #[test]
    fn scrollbar_thumb_spans_the_track_at_both_ends() {
        let overlay = OverlayData::default();
        let total = 100;
        let rows: Vec<Line> = (0..total).map(|_| Line::new()).collect();
        let model = model_with(rows, 10);
        let height = 11_u16; // below 20 rows: no gutter; 10 body rows + status
        let theme = Theme::dark();
        let thumb_rows = |scroll: usize| -> Vec<u16> {
            let frame = FrameParams {
                scroll_line: scroll,
                ..params(&overlay)
            };
            let buffer = draw_with(TestBackend::new(10, height), &model, &theme, &frame);
            (0..10_u16)
                .filter(|&y| buffer[(9, y)].symbol() == "█")
                .collect()
        };
        let top = thumb_rows(0);
        assert_eq!(top.first(), Some(&0), "{top:?}");
        let bottom = thumb_rows(total - 10);
        assert_eq!(bottom.last(), Some(&9), "{bottom:?}");
        assert_eq!(top.len(), bottom.len());
    }

    #[test]
    fn body_scrollbar_keeps_text_columns_before_the_reserved_column() {
        let model = model_with(
            std::iter::once(Line::with_spans(vec![span("Hello", "text")]))
                .chain((1..100).map(|_| Line::new()))
                .collect(),
            10,
        );
        let overlay = OverlayData::default();
        let buffer = draw_with(
            TestBackend::new(10, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        // Only the reserved last column is the scrollbar; a short
        // line is otherwise untouched.
        assert_eq!(row_text(&buffer, 0, 9), "Hello    ");
        assert_eq!(buffer[(9, 0)].symbol(), "█");
    }

    #[test]
    fn body_scrollbar_thumb_tracks_scroll_position() {
        let model = model_with((0..100).map(|_| Line::new()).collect(), 10);
        let overlay = OverlayData::default();
        // 11 rows: body 10 rows, so the track is exactly 10 cells.
        // Thumb start = round(position * track / (max_position +
        // viewport)): 0 → row 0, 50 → row 5, 99 (end) → row 9.
        for (scroll, thumb_row) in [(0_usize, 0_u16), (50, 5), (99, 9)] {
            let mut p = params(&overlay);
            p.scroll_line = scroll;
            let buffer = draw_with(TestBackend::new(10, 11), &model, &Theme::dark(), &p);
            for y in 0..10_u16 {
                let symbol = buffer[(9, y)].symbol();
                if y == thumb_row {
                    assert_eq!(symbol, "█", "scroll {scroll}: thumb at {y}");
                } else {
                    assert_eq!(symbol, "│", "scroll {scroll}: track at {y}");
                }
            }
        }
    }

    #[test]
    fn explorer_scrollbar_sits_left_of_divider_and_hides_when_content_fits() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: (0..20)
                .map(|i| SidebarRow::plain(format!("row-{i:02}.md")))
                .collect(),
            sidebar_selected: 0,
            palette: None,
            ..Default::default()
        };
        // 60 cells → sidebar 20: divider column 19, scrollbar 18.
        // 4 rows → body 3 → header row 0 plus entry capacity 2.
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(buffer[(19, 1)].symbol(), "│", "divider");
        assert_eq!(buffer[(18, 1)].symbol(), "█", "thumb at top");
        assert_eq!(buffer[(18, 2)].symbol(), "│");
        // The status row is never part of the track.
        assert_ne!(buffer[(18, 3)].symbol(), "│");
        assert_ne!(buffer[(18, 3)].symbol(), "█");

        // Scroll past the end clamps like the renderer window: the
        // thumb sits at the bottom of the track.
        let scrolled = OverlayData {
            sidebar_scroll: 999,
            ..overlay.clone()
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&scrolled),
        );
        assert_eq!(buffer[(18, 1)].symbol(), "│");
        assert_eq!(buffer[(18, 2)].symbol(), "█");

        // Content fits: neither track nor thumb in that column.
        let fits = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md")],
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&fits),
        );
        assert_eq!(buffer[(18, 1)].symbol(), " ");
        assert_eq!(buffer[(18, 2)].symbol(), " ");
    }

    #[test]
    fn scrollbars_on_tiny_frames_do_not_panic() {
        let model = model_with((0..100).map(|_| Line::new()).collect(), 1);
        for width in 1_u16..=3 {
            for height in 1_u16..=3 {
                let overlay = OverlayData {
                    sidebar: (0..20).map(|i| SidebarRow::plain(format!("{i}"))).collect(),
                    sidebar_selected: 19,
                    sidebar_scroll: usize::MAX,
                    ..Default::default()
                };
                let _ = draw_with(
                    TestBackend::new(width, height),
                    &model,
                    &Theme::dark(),
                    &params(&overlay),
                );
            }
        }
    }

    #[test]
    fn sidebar_hover_styles_hovered_non_selected_row_only() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let make = |hovered: Option<usize>| OverlayData {
            sidebar: vec![
                SidebarRow::plain("a.md"),
                SidebarRow::plain("b.md"),
                SidebarRow::plain("c.md"),
            ],
            sidebar_selected: 1,
            sidebar_focused: true,
            sidebar_hovered: hovered,
            palette: None,
            ..Default::default()
        };
        let theme = Theme::dark();
        let hover_bg = theme
            .style(style_name::EXPLORER_HOVER)
            .background
            .expect("hover bg");
        let hover_color = ratatui::style::Color::Rgb(hover_bg.0, hover_bg.1, hover_bg.2);
        let sel_bg = theme
            .style(style_name::SELECTION)
            .background
            .expect("selection bg");
        let sel_color = ratatui::style::Color::Rgb(sel_bg.0, sel_bg.1, sel_bg.2);

        // Hovered a.md (row 1, non-selected): hover bg. Selected
        // b.md (row 2): selection bg. Plain c.md (row 3): neither.
        let overlay = make(Some(0));
        let buffer = draw_with(TestBackend::new(60, 6), &model, &theme, &params(&overlay));
        assert_eq!(buffer[(0, 1)].bg, hover_color);
        assert_eq!(buffer[(0, 2)].bg, sel_color);
        assert_ne!(buffer[(0, 3)].bg, hover_color);

        // Hovering the selected row does not replace selection.
        let overlay = make(Some(1));
        let buffer = draw_with(TestBackend::new(60, 6), &model, &theme, &params(&overlay));
        assert_eq!(buffer[(0, 2)].bg, sel_color);
        assert_ne!(buffer[(0, 2)].bg, hover_color);
    }

    #[test]
    fn sidebar_explicit_width_shifts_body_and_clamps_to_half() {
        let area = Rect {
            x: 0,
            y: 0,
            width: 60,
            height: 4,
        };
        assert_eq!(body_rect_with_width(area, true, Some(20)).x, 20);
        assert_eq!(body_rect_with_width(area, true, Some(20)).width, 40);
        // 999 clamps to terminal_width / 2 via `sidebar_width_sized`.
        assert_eq!(body_rect_with_width(area, true, Some(999)).x, 30);
        assert_eq!(
            body_rect_with_width(area, true, None),
            body_rect(area, true)
        );
        assert_eq!(body_rect_with_width(area, false, Some(20)).x, 0);

        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let make = |width: usize| OverlayData {
            sidebar: vec![SidebarRow::plain("a.md")],
            sidebar_selected: 0,
            explicit_sidebar_width: Some(width),
            palette: None,
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&make(20)),
        );
        let row0 = row_text(&buffer, 0, 60);
        assert!(
            row0.find("BODY").expect("body") >= 20,
            "explicit 20: {row0:?}"
        );
        assert_eq!(buffer[(19, 0)].symbol(), "│");

        let buffer = draw_with(
            TestBackend::new(60, 4),
            &model,
            &Theme::dark(),
            &params(&make(999)),
        );
        let row0 = row_text(&buffer, 0, 60);
        assert!(
            row0.find("BODY").expect("body") >= 30,
            "explicit 999 clamped to half: {row0:?}"
        );
        assert_eq!(buffer[(29, 0)].symbol(), "│");
    }

    #[test]
    fn sidebar_scroll_beyond_end_clamps_to_last_window() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 40);
        let overlay = OverlayData {
            sidebar: (0..20)
                .map(|i| SidebarRow::plain(format!("row-{i:02}.md")))
                .collect(),
            sidebar_selected: 0,
            sidebar_scroll: 999,
            palette: None,
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(40, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all: String = (0..4u16)
            .map(|y| row_text(&buffer, y, 40))
            .collect::<Vec<_>>()
            .join("\n");
        // Capacity 2: scroll clamps to start = 20 - 2 = 18.
        assert!(
            all.contains("row-19.md") && all.contains("row-18.md"),
            "{all}"
        );
        assert!(!all.contains("row-00.md"), "{all}");
        assert!(!all.contains("row-17.md"), "{all}");
    }

    #[test]
    fn single_row_frame_sidebar_draws_header_only() {
        let model = model_with(vec![Line::with_spans(vec![span("BODY", "text")])], 60);
        let overlay = OverlayData {
            sidebar: vec![SidebarRow::plain("a.md")],
            sidebar_selected: 0,
            sidebar_header: "EXPLORER".to_owned(),
            palette: None,
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(60, 1),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row0 = row_text(&buffer, 0, 60);
        assert!(row0.contains("EXPLORER"), "{row0:?}");
        assert!(row0.contains("BODY"), "{row0:?}");
        assert!(!row0.contains("a.md"), "no entry room on 1 row: {row0:?}");
        assert_eq!(buffer[(19, 0)].symbol(), "│");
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
                indexing: false,
                indexed_files: 2,
                ..Default::default()
            }),
            ..Default::default()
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
                indexing: false,
                indexed_files: 3,
                ..Default::default()
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(40, 10),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert!(row_text(&buffer, 1, 40).contains('╭'));
        assert!(row_text(&buffer, 2, 40).contains("> "));
        assert!(row_text(&buffer, 3, 40).contains("alpha.md"));
        assert!(row_text(&buffer, 4, 40).contains("beta.md"));
        assert!(row_text(&buffer, 5, 40).contains("gamma.md"));
        assert!(row_text(&buffer, 6, 40).contains('╰'));
        assert_eq!(buffer[(8, 3)].symbol(), "│");
    }

    #[test]
    fn palette_indexing_suffix_on_prompt_and_empty_body_line() {
        // Indexing with no matches yet: the prompt suffix appears
        // and the same text repeats as the first (dimmed) body
        // line. Geometry is unchanged (80x24 here so the suffix
        // fits the 60%-width box untruncated).
        let model = RenderModel::new(Revision::INITIAL, 80);
        let overlay = OverlayData {
            palette: Some(PaletteData {
                query: "x".to_owned(),
                items: Vec::new(),
                selected: 0,
                scroll_offset: 0,
                indexing: true,
                indexed_files: 12,
                ..Default::default()
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(80, 24),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all: String = (0..24u16)
            .map(|y| row_text(&buffer, y, 80))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            all.matches("indexing… 12 files").count(),
            2,
            "prompt suffix + empty-state body line:\n{all}"
        );

        // Indexing with matches: suffix on the prompt only, items
        // still drawn, and no duplicated body line.
        let overlay = OverlayData {
            palette: Some(PaletteData {
                query: String::new(),
                items: vec!["alpha.md".to_owned()],
                selected: 0,
                scroll_offset: 0,
                indexing: true,
                indexed_files: 3,
                ..Default::default()
            }),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(80, 24),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let all: String = (0..24u16)
            .map(|y| row_text(&buffer, y, 80))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(all.matches("indexing… 3 files").count(), 1, "\n{all}");
        assert!(all.contains("alpha.md"), "\n{all}");
    }

    fn outline(items: Vec<(&str, u8)>, selected: usize) -> OutlineData {
        OutlineData {
            items: items
                .into_iter()
                .map(|(label, level)| OutlineItem {
                    label: label.to_owned(),
                    level,
                })
                .collect(),
            selected,
            scroll_offset: 0,
        }
    }

    #[test]
    fn outline_box_rows_at_40x10_match_shared_geometry() {
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            outline: Some(outline(vec![("alpha", 1), ("beta", 2), ("gamma", 3)], 1)),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(40, 10),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        // Same box as the palette at 40x10 with 3 items: 24x6 at
        // (8, 1), border row 1, title row 2, items rows 3..=5.
        assert!(row_text(&buffer, 1, 40).contains('╭'));
        assert!(row_text(&buffer, 2, 40).contains("Outline"));
        assert!(row_text(&buffer, 3, 40).contains("alpha"));
        assert!(row_text(&buffer, 4, 40).contains("beta"));
        assert!(row_text(&buffer, 5, 40).contains("gamma"));
        assert!(row_text(&buffer, 6, 40).contains('╰'));
        assert_eq!(buffer[(8, 3)].symbol(), "│");
    }

    #[test]
    fn outline_indents_by_level_and_highlights_clamped_selection() {
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            // Out-of-range selection: highlighting must follow the
            // clamp while the window shows the last item.
            outline: Some(outline(vec![("Top", 1), ("Sub", 2), ("Deep", 3)], 99)),
            ..Default::default()
        };
        let buffer = draw_with(
            TestBackend::new(40, 10),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let row3 = row_text(&buffer, 3, 40);
        let row4 = row_text(&buffer, 4, 40);
        let row5 = row_text(&buffer, 5, 40);
        let top = row3.find("Top").expect("h1 drawn");
        assert_eq!(row4.find("Sub").expect("h2 drawn"), top + 2);
        assert_eq!(row5.find("Deep").expect("h3 drawn"), top + 4);
        let sel_bg = Theme::dark()
            .style(style_name::SELECTION)
            .background
            .expect("bg");
        let sel_color = ratatui::style::Color::Rgb(sel_bg.0, sel_bg.1, sel_bg.2);
        let deep_x = u16::try_from(row5.find("Deep").expect("h3 drawn")).expect("x");
        assert_eq!(buffer[(deep_x, 5)].bg, sel_color, "clamped selection");
        assert_ne!(buffer[(u16::try_from(top).expect("x"), 3)].bg, sel_color);
    }

    #[test]
    fn outline_empty_items_draws_title_only_without_panic() {
        let model = RenderModel::new(Revision::INITIAL, 40);
        let overlay = OverlayData {
            outline: Some(outline(Vec::new(), 0)),
            ..Default::default()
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
        assert!(all.contains("Outline"), "\n{all}");
        // Degenerate frames must not panic either.
        for width in 1_u16..=3 {
            for height in 1_u16..=3 {
                let _ = draw_with(
                    TestBackend::new(width, height),
                    &model,
                    &Theme::dark(),
                    &params(&overlay),
                );
            }
        }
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
                        indexing: false,
                        indexed_files: 5,
                        ..Default::default()
                    }),
                    ..Default::default()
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
            ..Default::default()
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

    #[test]
    fn pixel_slot_draws_upper_half_blocks_exact() {
        use ratatui::style::Color;

        let model = model_with_slot(
            vec![Line::new()],
            image_slot(2, 1, Some(two_by_two_pixels()), "alt", "img.png"),
        );
        let overlay = OverlayData::default();
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        // Upper pixel row is the foreground, lower row the background.
        // The second pixel's alpha (128) is partial, so its green is
        // blended over the dark theme's image_backdrop (30, 30, 46):
        // (0*128 + 30*127 + 127)/255 = 15,
        // (255*128 + 30*127 + 127)/255 = 143,
        // (0*128 + 46*127 + 127)/255 = 23. The opaque lower pixel is
        // drawn raw.
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(255, 0, 0));
        assert_eq!(cell.bg, Color::Rgb(0, 0, 255));
        assert!(cell.modifier.is_empty(), "cell style reset: {cell:?}");
        let cell = &buffer[(1, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(15, 143, 23));
        assert_eq!(cell.bg, Color::Rgb(10, 20, 30));
    }

    #[test]
    fn pixel_slot_col_offset_shifts_x_by_two() {
        let mut slot = image_slot(2, 1, Some(two_by_two_pixels()), "", "img.png");
        slot.col_offset = 2;
        let model = model_with_slot(vec![Line::new()], slot);
        let overlay = OverlayData::default();
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_ne!(buffer[(0, 0)].symbol(), "▀");
        assert_ne!(buffer[(1, 0)].symbol(), "▀");
        assert_eq!(buffer[(2, 0)].symbol(), "▀");
        assert_eq!(buffer[(3, 0)].symbol(), "▀");
    }

    #[test]
    fn pixel_slot_both_transparent_resets_cell() {
        use ratatui::style::Color;

        // Alpha 0 above, alpha 30 (the last invisible value) below:
        // neither half draws, so the cell is a plain reset cell and
        // the terminal background shows through.
        let pixels = rgba_pixels(1, 2, &[[255, 0, 255, 0], [0, 255, 0, 30]]);
        let buffer = buffer_for_pixel_slot(pixels, 1, 1, &Theme::dark());
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.symbol(), " ");
        assert_eq!(cell.fg, Color::Reset);
        assert_eq!(cell.bg, Color::Reset);
        assert!(cell.modifier.is_empty(), "cell style reset: {cell:?}");
    }

    #[test]
    fn pixel_slot_upper_only_and_lower_only_half_blocks() {
        use ratatui::style::Color;

        // Column 0: opaque upper, transparent lower. Column 1:
        // near-transparent (12) upper, opaque lower.
        let pixels = rgba_pixels(
            2,
            2,
            &[
                [200, 10, 20, 255],
                [9, 9, 9, 12],
                [9, 9, 9, 0],
                [10, 20, 200, 255],
            ],
        );
        let buffer = buffer_for_pixel_slot(pixels, 2, 1, &Theme::dark());
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(200, 10, 20));
        assert_eq!(cell.bg, Color::Reset);
        let cell = &buffer[(1, 0)];
        assert_eq!(cell.symbol(), "▄");
        assert_eq!(cell.fg, Color::Rgb(10, 20, 200));
        assert_eq!(cell.bg, Color::Reset);
    }

    #[test]
    fn pixel_slot_partial_alpha_blends_over_image_backdrop() {
        use ratatui::style::Color;
        use tide_theme::Style;

        // Known backdrop (100, 150, 200). Blend per channel:
        // (fg*128 + backdrop*127 + 127) / 255.
        // Column 0: (0,255,0) over backdrop = (50, 203, 100), over an
        // opaque lower pixel drawn raw. Column 1: transparent upper,
        // (200,100,50) blended = (150, 125, 125) drawn as `▄`.
        let backdrop = (100, 150, 200);
        let theme = Theme::dark().with_style(
            style_name::IMAGE_BACKDROP,
            Style::new(
                Some(backdrop),
                Some(backdrop),
                tide_theme::Attributes::empty(),
            ),
        );
        let pixels = rgba_pixels(
            2,
            2,
            &[
                [0, 255, 0, 128],
                [1, 2, 3, 0],
                [10, 20, 30, 255],
                [200, 100, 50, 128],
            ],
        );
        let buffer = buffer_for_pixel_slot(pixels, 2, 1, &theme);
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(50, 203, 100));
        assert_eq!(cell.bg, Color::Rgb(10, 20, 30));
        let cell = &buffer[(1, 0)];
        assert_eq!(cell.symbol(), "▄");
        assert_eq!(cell.fg, Color::Rgb(150, 125, 125));
        assert_eq!(cell.bg, Color::Reset);
    }

    #[test]
    fn transparent_image_draws_nothing_b21_regression() {
        use ratatui::style::Color;

        // B21: an all-transparent image (garish RGB under alpha 0)
        // must not paint half-blocks/black — every cell stays reset.
        let pixels = rgba_pixels(
            2,
            2,
            &[
                [255, 0, 255, 0],
                [0, 255, 255, 0],
                [255, 255, 0, 0],
                [123, 45, 67, 0],
            ],
        );
        let buffer = buffer_for_pixel_slot(pixels, 2, 1, &Theme::dark());
        for x in 0..2_u16 {
            let cell = &buffer[(x, 0)];
            assert_eq!(cell.symbol(), " ", "cell {x}: {cell:?}");
            assert_eq!(cell.fg, Color::Reset, "cell {x}");
            assert_eq!(cell.bg, Color::Reset, "cell {x}");
            assert!(cell.modifier.is_empty(), "cell {x}: {cell:?}");
        }
    }

    #[test]
    fn effective_colour_thresholds_and_blend_math() {
        let backdrop = (100, 150, 200);
        // Out of bounds and alpha <= 30 (≈12%) are invisible.
        assert_eq!(effective_colour(None, backdrop), None);
        assert_eq!(effective_colour(Some([255, 255, 255, 0]), backdrop), None);
        assert_eq!(effective_colour(Some([255, 255, 255, 30]), backdrop), None);
        // Partial range 31..=242 blends over the backdrop:
        // white at 31 -> (119, 163, 207); white at 242 -> (247, 250, 252).
        assert_eq!(
            effective_colour(Some([255, 255, 255, 31]), backdrop),
            Some((119, 163, 207))
        );
        assert_eq!(
            effective_colour(Some([255, 255, 255, 242]), backdrop),
            Some((247, 250, 252))
        );
        // Alpha >= 243 (>95%) is drawn raw, unblended.
        assert_eq!(
            effective_colour(Some([255, 255, 255, 243]), backdrop),
            Some((255, 255, 255))
        );
        assert_eq!(
            effective_colour(Some([1, 2, 3, 255]), backdrop),
            Some((1, 2, 3))
        );
        // Blend endpoints are exact.
        assert_eq!(blend_over_backdrop((1, 2, 3), 255, backdrop), (1, 2, 3));
        assert_eq!(blend_over_backdrop((1, 2, 3), 0, backdrop), backdrop);
    }

    #[test]
    fn card_slot_borders_and_alt_destination_label() {
        use ratatui::style::Color;

        let model = model_with_slot(
            vec![Line::new(), Line::new(), Line::new()],
            image_slot(10, 3, None, "cat", "cat.png"),
        );
        let overlay = OverlayData::default();
        let buffer = draw_with(
            TestBackend::new(20, 5),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 0, 10), "┌────────┐");
        // "{alt} — {destination}" truncated to the 8-cell interior.
        assert_eq!(row_text(&buffer, 1, 10), "│cat — ca│");
        assert_eq!(row_text(&buffer, 2, 10), "└────────┘");
        let image_fg = Theme::dark()
            .style(style_name::IMAGE)
            .foreground
            .expect("image fg");
        assert_eq!(
            buffer[(0, 0)].fg,
            Color::Rgb(image_fg.0, image_fg.1, image_fg.2)
        );
        assert_eq!(
            buffer[(1, 1)].fg,
            Color::Rgb(image_fg.0, image_fg.1, image_fg.2)
        );
    }

    #[test]
    fn card_slot_edge_rows_label_fallbacks_and_padding() {
        use ratatui::style::Color;

        let overlay = OverlayData::default();
        let image_fg = Theme::dark()
            .style(style_name::IMAGE)
            .foreground
            .expect("image fg");
        let image_fg = Color::Rgb(image_fg.0, image_fg.1, image_fg.2);

        // rows == 1: only the top border.
        let model = model_with_slot(vec![Line::new()], image_slot(6, 1, None, "x", "x.png"));
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 0, 10), "┌────┐    ");
        assert_eq!(row_text(&buffer, 1, 10).trim(), "");

        // rows == 2: top + bottom, no middle/label row.
        let model = model_with_slot(
            vec![Line::new(), Line::new()],
            image_slot(6, 2, None, "x", "x.png"),
        );
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 0, 10), "┌────┐    ");
        assert_eq!(row_text(&buffer, 1, 10), "└────┘    ");

        // Alt-only label padded with card-styled spaces; extra middle
        // rows are interior spaces between the side borders.
        let model = model_with_slot(
            vec![Line::new(), Line::new(), Line::new(), Line::new()],
            image_slot(8, 4, None, "hi", ""),
        );
        let buffer = draw_with(
            TestBackend::new(20, 6),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 1, 8), "│hi    │");
        assert_eq!(row_text(&buffer, 2, 8), "│      │");
        assert_eq!(buffer[(6, 1)].symbol(), " ");
        assert_eq!(buffer[(6, 1)].fg, image_fg);
        assert_eq!(buffer[(6, 2)].fg, image_fg);

        // Destination-only label (empty alt).
        let model = model_with_slot(
            vec![Line::new(), Line::new(), Line::new()],
            image_slot(10, 3, None, "", "pic.png"),
        );
        let buffer = draw_with(
            TestBackend::new(20, 5),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        assert_eq!(row_text(&buffer, 1, 10), "│pic.png │");

        // cols < 2 draws nothing at all.
        let model = model_with_slot(
            vec![Line::new(), Line::new(), Line::new()],
            image_slot(1, 3, None, "hi", "x.png"),
        );
        let buffer = draw_with(
            TestBackend::new(20, 5),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        for y in 0..3 {
            assert_eq!(row_text(&buffer, y, 10).trim(), "", "row {y}");
        }
    }

    #[test]
    fn scrolled_out_and_below_fold_slots_clip_without_panic() {
        use ratatui::style::Color;

        let overlay = OverlayData::default();
        // Scrolled past the slot: nothing is drawn.
        let model = model_with_slot(
            vec![Line::new(); 6],
            image_slot(8, 2, None, "gone", "gone.png"),
        );
        let mut p = params(&overlay);
        p.scroll_line = 3;
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        // 6 lines overflow the 3-row body, so column 19 is the
        // document scrollbar; every other column stays blank.
        for y in 0..3 {
            assert_eq!(row_text(&buffer, y, 19).trim(), "", "row {y}");
        }

        // Slot starting on the last body row and extending far past
        // both edges of the body: clipped, never panics, and never
        // touches the status row.
        let mut slot = image_slot(50, 10, None, "wide", "wide.png");
        slot.line_start = 2;
        let model = model_with_slot(vec![Line::new(); 3], slot);
        let mut p = params(&overlay);
        p.status = "saved";
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        assert!(
            row_text(&buffer, 2, 20).starts_with('┌'),
            "top border clipped"
        );
        let status_row = row_text(&buffer, 3, 20);
        assert!(status_row.contains("saved"), "{status_row:?}");
        assert!(!status_row.contains('─'), "{status_row:?}");

        // Pixel slot extending past the right and bottom edges:
        // out-of-source pixels are invisible (reset cells), no
        // panic and no opaque-black garbage beyond the image.
        let mut slot = image_slot(100, 5, Some(two_by_two_pixels()), "", "img.png");
        slot.line_start = 2;
        let model = model_with_slot(vec![Line::new(); 3], slot);
        let buffer = draw_with(
            TestBackend::new(20, 4),
            &model,
            &Theme::dark(),
            &params(&overlay),
        );
        let cell = &buffer[(19, 2)];
        assert_eq!(cell.symbol(), " ");
        assert_eq!(cell.fg, Color::Reset);
        assert_eq!(cell.bg, Color::Reset);
        assert!(cell.modifier.is_empty(), "cell style reset: {cell:?}");
    }

    #[test]
    fn link_runs_basic_coords_include_body_offset() {
        let model = model_with(
            vec![Line::with_spans(vec![
                span("hi ", "text"),
                link_span("site", "https://example.com"),
                span("!", "text"),
            ])],
            40,
        );
        let body = Rect {
            x: 10,
            y: 2,
            width: 20,
            height: 5,
        };
        assert_eq!(
            link_runs(&model, 0, body),
            vec![LinkRun {
                x: 13,
                y: 2,
                text: "site".to_owned(),
                destination: "https://example.com".to_owned(),
            }]
        );
    }

    #[test]
    fn link_runs_truncate_at_right_edge_and_skip_past_it() {
        let model = model_with(
            vec![
                // Starts at col 3 of a 5-wide body: only "de" fits.
                Line::with_spans(vec![
                    span("abc", "text"),
                    link_span("defgh", "https://example.com"),
                ]),
                // Starts past the right edge (col 6 >= 5): skipped.
                Line::with_spans(vec![
                    span("abcdef", "text"),
                    link_span("x", "https://example.com"),
                ]),
            ],
            40,
        );
        let body = Rect {
            x: 0,
            y: 0,
            width: 5,
            height: 4,
        };
        assert_eq!(
            link_runs(&model, 0, body),
            vec![LinkRun {
                x: 3,
                y: 0,
                text: "de".to_owned(),
                destination: "https://example.com".to_owned(),
            }]
        );
    }

    #[test]
    fn link_runs_non_link_and_empty_spans_yield_none() {
        let mut empty_link = span("", style_name::LINK);
        empty_link.destination = Some("https://example.com".to_owned());
        let model = model_with(
            vec![Line::with_spans(vec![
                span("plain ", "text"),
                span("styled", style_name::LINK),
                empty_link,
            ])],
            40,
        );
        let body = Rect {
            x: 4,
            y: 1,
            width: 20,
            height: 3,
        };
        assert_eq!(link_runs(&model, 0, body), Vec::<LinkRun>::new());
    }

    #[test]
    fn link_runs_scrolled_y_and_wide_grapheme_columns() {
        // A wide (2-cell) grapheme shifts the link by its display
        // width, and scroll_line moves the visible window's y.
        let model = model_with(
            vec![
                Line::with_spans(vec![link_span("first", "https://a.test")]),
                Line::with_spans(vec![
                    span("你", "text"),
                    link_span("second", "https://b.test"),
                ]),
                Line::with_spans(vec![link_span("below", "https://c.test")]),
            ],
            40,
        );
        let body = Rect {
            x: 5,
            y: 3,
            width: 20,
            height: 1,
        };
        assert_eq!(
            link_runs(&model, 1, body),
            vec![LinkRun {
                x: 7,
                y: 3,
                text: "second".to_owned(),
                destination: "https://b.test".to_owned(),
            }]
        );
    }

    /// Builds a windowed model the way `tide-layout::layout_window`
    /// would: `lines` is the slice starting at absolute line
    /// `offset`, and the virtual total covers the whole document.
    fn windowed_model(lines: Vec<Line>, offset: usize, virtual_total: usize) -> RenderModel {
        let mut m = model_with(lines, 20);
        m.line_offset = offset;
        m.virtual_line_count = virtual_total;
        m
    }

    #[test]
    fn windowed_draw_skips_relative_to_line_offset() {
        // Absolute scroll_line 12 into a slice starting at line 10
        // must draw slice lines 2.. (L12, L13, L14), not skip 12
        // slice lines past the end.
        let lines: Vec<Line> = (10..16)
            .map(|n| Line::with_spans(vec![span(&format!("L{n}"), "text")]))
            .collect();
        let model = windowed_model(lines, 10, 30);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.scroll_line = 12;
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        assert!(row_text(&buffer, 0, 20).contains("L12"), "row0");
        assert!(row_text(&buffer, 1, 20).contains("L13"), "row1");
        assert!(row_text(&buffer, 2, 20).contains("L14"), "row2");
    }

    #[test]
    fn windowed_scrollbar_uses_virtual_line_count() {
        // The slice (3 lines) fits the 3-row body, so a scrollbar
        // drawn here can only come from the virtual total (1000).
        let lines: Vec<Line> = (10..13)
            .map(|n| Line::with_spans(vec![span(&format!("L{n}"), "text")]))
            .collect();
        let model = windowed_model(lines.clone(), 10, 1000);
        let overlay = OverlayData::default();
        let mut p = params(&overlay);
        p.scroll_line = 10;
        let buffer = draw_with(TestBackend::new(20, 4), &model, &Theme::dark(), &p);
        let last_col: String = (0..3_u16)
            .map(|y| buffer[(19, y)].symbol().to_owned())
            .collect();
        assert!(
            last_col.contains('█') || last_col.contains('│'),
            "scrollbar from virtual count expected, last column: {last_col:?}"
        );
        // Contrast: a full model whose whole content fits the body
        // draws no scrollbar at all.
        let full = model_with(lines, 20);
        let mut p = params(&overlay);
        p.scroll_line = 0;
        let buffer = draw_with(TestBackend::new(20, 4), &full, &Theme::dark(), &p);
        let last_col: String = (0..3_u16)
            .map(|y| buffer[(19, y)].symbol().to_owned())
            .collect();
        assert!(
            !last_col.contains('█'),
            "no thumb when content fits: {last_col:?}"
        );
    }

    #[test]
    fn windowed_link_runs_skip_relative_to_line_offset() {
        // Slice lines are absolute 10..13; scroll_line 12 must put
        // the L12 link at row 0 (not skip past the slice end).
        let lines: Vec<Line> = (10..13)
            .map(|n| {
                Line::with_spans(vec![link_span(
                    &format!("L{n}"),
                    &format!("https://{n}.test"),
                )])
            })
            .collect();
        let model = windowed_model(lines, 10, 30);
        let body = Rect {
            x: 0,
            y: 0,
            width: 20,
            height: 3,
        };
        assert_eq!(
            link_runs(&model, 12, body),
            vec![LinkRun {
                x: 0,
                y: 0,
                text: "L12".to_owned(),
                destination: "https://12.test".to_owned(),
            }]
        );
    }

    #[test]
    fn sidebar_avatars_sit_in_the_gutter_of_fully_visible_entries() {
        use std::sync::Arc;
        use tide_render_model::SidebarAvatar;
        let pixels = Arc::new(DecodedPixels {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });
        let overlay = OverlayData {
            sidebar: (0..40)
                .map(|n| SidebarRow::plain(format!("r{n}")))
                .collect(),
            sidebar_avatars: [0, 3, 6, 38]
                .into_iter()
                .map(|row| SidebarAvatar {
                    row,
                    pixels: pixels.clone(),
                })
                .collect(),
            sidebar_scroll: 3,
            ..OverlayData::default()
        };
        let area = Rect::new(0, 0, 100, 30);
        let images = sidebar_avatar_images(&overlay, area, 30);
        // Row 0 is scrolled off; 3 and 6 are in the window; 38 is below it.
        assert_eq!(images.len(), 2, "{}", images.len());
        assert_eq!((images[0].cols, images[0].rows), (AVATAR_COLS, AVATAR_ROWS));
        assert_eq!(images[1].y, images[0].y + 3);
        assert!(images[0].x >= AVATAR_COL);
        assert!(sidebar_avatar_images(&overlay, area, 0).is_empty());
    }

    #[test]
    fn windowed_sidebar_rows_keep_absolute_selection_and_hover() {
        let row = |continuation: bool| tide_render_model::SidebarRow {
            segments: vec![("x".to_owned(), "text".to_owned())],
            continuation,
            ..Default::default()
        };
        let theme = Theme::dark();
        // Entry (head at 10, continuations 11-12) sits at the window start.
        let rows = vec![row(false), row(true), row(true), row(false)];
        let washed = |sel: usize, hovered: Option<usize>| -> Vec<bool> {
            let lines = sidebar_row_lines(
                &rows,
                10,
                10..14,
                &theme,
                RowHighlight::Selected(sel),
                hovered,
                8,
            );
            lines
                .iter()
                .map(|line| {
                    line.style.bg.is_some() || line.spans.iter().any(|s| s.style.bg.is_some())
                })
                .collect()
        };
        assert_eq!(washed(10, None), vec![true, true, true, false]);
        // Selection entirely above the window selects nothing in it.
        assert_eq!(washed(4, None), vec![false; 4]);
        // Hover is absolute too.
        assert_eq!(washed(4, Some(13)), vec![false, false, false, true]);
    }
}
