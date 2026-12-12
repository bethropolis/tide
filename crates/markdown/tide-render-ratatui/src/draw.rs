//! Frame drawing: body, sidebar, palette hook, status row, cursor.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Color,
    text::{Line as UiLine, Span as UiSpan},
    widgets::Paragraph,
};
use tide_render_model::{
    DecodedPixels, ImageSlot, OverlayData, RenderModel, Span, sidebar_width, visible_window,
};
use tide_text::GraphemeIndex;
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

/// The body rectangle [`draw`] renders the document into: the
/// frame minus the reserved status row (all rows on a 1-row frame)
/// and minus the sidebar when `sidebar_visible`. Shared with the
/// composition root so post-draw presenters (OSC 8 link runs) use
/// exactly the geometry the renderer drew with.
#[must_use]
pub fn body_rect(area: Rect, sidebar_visible: bool) -> Rect {
    // Last row is the status line — except on a 1-row frame, where
    // the body takes the only row and the status is skipped.
    let body_height = area.height.saturating_sub(1).max(1);
    let sidebar_w = sidebar_width(usize::from(area.width), sidebar_visible);
    let sidebar_w = u16::try_from(sidebar_w).unwrap_or(0);
    Rect {
        x: area.x.saturating_add(sidebar_w),
        width: area.width.saturating_sub(sidebar_w),
        height: body_height,
        ..area
    }
}

/// Draws `model` into `frame` (see crate docs). Degenerate frames
/// (0 cells, 1 row/column, scroll past the end, cursor off-screen)
/// draw what fits and never panic.
pub fn draw(frame: &mut Frame, model: &RenderModel, theme: &Theme, params: &FrameParams<'_>) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let body_height = area.height.saturating_sub(1).max(1);
    let overlay = params.overlay;

    let body = body_rect(area, !overlay.sidebar.is_empty());
    let sidebar_w = body.x.saturating_sub(area.x);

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

    // Image slots overlay their (blank) placeholder lines after the
    // body text and before the palette, so the palette still draws
    // on top of a slot it covers.
    draw_image_slots(frame, model, theme, params.scroll_line, body);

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
    for (row, line) in model
        .lines
        .iter()
        .skip(scroll_line)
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

/// Overlays every visible image slot in `model.images` onto the
/// already-rendered body. Slots scrolled above the viewport or
/// starting at/below the body's bottom edge draw nothing; all
/// drawing is clipped to `body`.
fn draw_image_slots(
    frame: &mut Frame,
    model: &RenderModel,
    theme: &Theme,
    scroll_line: usize,
    body: Rect,
) {
    if model.images.is_empty() || body.width == 0 || body.height == 0 {
        return;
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
            Some(pixels) => {
                draw_pixel_slot(frame, slot, pixels, x0, top_y, body_right, body_bottom)
            }
            None => draw_card_slot(frame, theme, slot, x0, top_y, body_right, body_bottom),
        }
    }
}

/// Draws one pixel slot as upper-half blocks: cell `(c, r)` shows
/// pixel row `2r` as the foreground and `2r + 1` as the background.
/// Alpha is ignored (there is no blending against the cell beneath);
/// pixels beyond the source size read as opaque black via
/// [`DecodedPixels::pixel`].
fn draw_pixel_slot(
    frame: &mut Frame,
    slot: &ImageSlot,
    pixels: &DecodedPixels,
    x0: u16,
    top_y: u16,
    body_right: u16,
    body_bottom: u16,
) {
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
            let upper = pixels.pixel(u32::from(c), u32::from(r).saturating_mul(2));
            let lower = pixels.pixel(
                u32::from(c),
                u32::from(r).saturating_mul(2).saturating_add(1),
            );
            let cell = &mut buffer[(x, y)];
            // Reset first so no style/attribute from the placeholder
            // body text (or an earlier slot) leaks into the block.
            cell.reset();
            cell.set_symbol("▀");
            cell.set_fg(Color::Rgb(upper[0], upper[1], upper[2]));
            cell.set_bg(Color::Rgb(lower[0], lower[1], lower[2]));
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
    use tide_render_model::{DecodedPixels, ImageSlot, Line, PaletteData, SidebarRow, Span};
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
            ..Default::default()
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
            }),
            ..Default::default()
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
        // Upper pixel row is the foreground, lower row the background;
        // the second pixel's alpha (128) is ignored.
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(255, 0, 0));
        assert_eq!(cell.bg, Color::Rgb(0, 0, 255));
        assert!(cell.modifier.is_empty(), "cell style reset: {cell:?}");
        let cell = &buffer[(1, 0)];
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(0, 255, 0));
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
        for y in 0..3 {
            assert_eq!(row_text(&buffer, y, 20).trim(), "", "row {y}");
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
        // out-of-source pixels read as opaque black, no panic.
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
        assert_eq!(cell.symbol(), "▀");
        assert_eq!(cell.fg, Color::Rgb(0, 0, 0));
        assert_eq!(cell.bg, Color::Rgb(0, 0, 0));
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
}
