//! Badge resolution for rendered layout (Phase A1, offline).
//!
//! A `Badge` inline (see `tide_document::InlineKind::Badge`) carries
//! only an opaque key — the badge URL, in the span's `label` — plus
//! an optional wrapping-link destination. Layout turns that key
//! into coloured pill segments through [`BadgeResolver`], the
//! app-owned state holder passed in
//! [`LayoutOptions::badge_resolver`](crate::LayoutOptions::badge_resolver)
//! (the same shape as block-image resolution, except image pixels
//! ride in as a plain map because that is all layout needs, while a
//! badge spec is derived data the app owns: endpoint host, cached
//! dynamic state, and the Nerd Font `file_icons` choice).
//!
//! Offline contract (A1): static badges are fully described by
//! their URL, and dynamic badges render their offline placeholder
//! spec (`label` + `…`). Both are derivable inside layout itself,
//! so the resolver is optional — with none wired, [`spec_for`]
//! falls back to parsing the key with the default endpoint host.
//! The app always wires one so Phase B (network fetch, disk cache,
//! custom endpoint) drops in through the same trait without layout
//! or cache-key changes beyond bumping
//! [`LayoutOptions::badge_epoch`](crate::LayoutOptions::badge_epoch).

use tide_badge::{BadgeRef, BadgeSegment, RenderOptions, render_badge};
use tide_document::{Block, InlineKind, InlineSpan};

use crate::ColorScheme;
use tide_types::SourceRange;

/// App-owned badge state lookup, passed to layout in
/// [`crate::LayoutOptions::badge_resolver`].
///
/// Implementations must be pure lookups (hash map + URL parse): no
/// I/O, no network, no blocking — layout calls this synchronously
/// during `refresh`, and the render cache assumes spec changes are
/// signalled by bumping
/// [`crate::LayoutOptions::badge_epoch`], exactly like the syntax
/// epoch guards the opaque highlighter.
pub trait BadgeResolver: std::fmt::Debug + Send + Sync {
    /// Current spec for the badge URL `key` (the `Badge` span's
    /// `label`), or `None` to let layout fall back to parsing the
    /// URL offline (static spec or dynamic placeholder).
    fn badge_spec(&self, key: &str) -> Option<tide_badge::BadgeSpec>;

    /// Whether Nerd Font file icons are available (pill caps and
    /// logo glyphs). Defaults to off; the app mirrors its
    /// `editor.file_icons` config here at refresh time.
    fn file_icons(&self) -> bool {
        false
    }

    /// Badge endpoint host (from `[badges] endpoint`) that badge
    /// URLs are recognised against — `<picture>` resolution uses
    /// the configured endpoint, not just the default. Defaults to
    /// the shields.io endpoint.
    fn endpoint_host(&self) -> &str {
        tide_badge::DEFAULT_ENDPOINT_HOST
    }
}

/// The endpoint host a resolver is configured with, or the default
/// when no resolver is wired.
pub(crate) fn endpoint_host(resolver: Option<&dyn BadgeResolver>) -> &str {
    match resolver {
        Some(resolver) => resolver.endpoint_host(),
        None => tide_badge::DEFAULT_ENDPOINT_HOST,
    }
}

/// Whether `opts` carries a badge resolver with file icons enabled.
pub(crate) fn file_icons(resolver: Option<&dyn BadgeResolver>) -> bool {
    resolver.is_some_and(|resolver| resolver.file_icons())
}

/// Resolves the spec for one badge key: the resolver's answer when
/// wired and answering, else the offline parse of the URL with the
/// default endpoint host (static badge, or the dynamic badge's
/// placeholder spec). `None` when the key is not a badge URL at
/// all — the caller then keeps the alt-text rendering.
pub(crate) fn spec_for(
    resolver: Option<&dyn BadgeResolver>,
    key: &str,
) -> Option<tide_badge::BadgeSpec> {
    if let Some(spec) = resolver.and_then(|resolver| resolver.badge_spec(key)) {
        return Some(spec);
    }
    match tide_badge::parse_badge_url(key, tide_badge::DEFAULT_ENDPOINT_HOST) {
        Some(BadgeRef::Static(spec)) => Some(spec),
        Some(BadgeRef::Dynamic { placeholder, .. }) => Some(placeholder),
        None => None,
    }
}

/// The opaque resolver key carried by a `Badge` span: its `label`
/// (the badge URL — see `tide_document::InlineSpan::label`).
/// Hand-built spans without a label fall back to the destination,
/// which for an unlinked badge is where a non-parser producer
/// would have put the URL; a linked badge's destination is the
/// link target, and parsing it simply yields no spec.
pub(crate) fn badge_key(span: &InlineSpan) -> Option<&str> {
    span.label.as_deref().or(span.destination.as_deref())
}

/// Parses one `Picture` span's encoded `label` (see
/// [`InlineKind::Picture`]): `\u{1f}`-separated `dark=`/`light=`/
/// `any=`/`link=` segments. Returns `(dark, light, any, link)`.
fn picture_candidates(
    span: &InlineSpan,
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let mut dark = None;
    let mut light = None;
    let mut any = None;
    let mut link = None;
    if let Some(label) = &span.label {
        for segment in label.split('\u{1f}') {
            if let Some(url) = segment.strip_prefix("dark=") {
                dark = Some(url.to_owned());
            } else if let Some(url) = segment.strip_prefix("light=") {
                light = Some(url.to_owned());
            } else if let Some(url) = segment.strip_prefix("any=") {
                any = Some(url.to_owned());
            } else if let Some(url) = segment.strip_prefix("link=") {
                link = Some(url.to_owned());
            }
        }
    }
    (dark, light, any, link)
}

/// The URL a `Picture` span resolves to under `scheme`: the
/// matching scheme candidate, else the media-less candidate, else
/// the fallback `<img src>` in `destination`.
pub(crate) fn picture_destination(span: &InlineSpan, scheme: ColorScheme) -> Option<String> {
    let (dark, light, any, _) = picture_candidates(span);
    match scheme {
        ColorScheme::Dark => dark.or(any),
        ColorScheme::Light => light.or(any),
    }
    .or_else(|| span.destination.clone())
}

/// Resolves every `Picture` span in `block` under `scheme` into
/// the `Badge` or `Image` span layout already understands (badge
/// URLs become badges with the enclosing link as destination; all
/// other URLs become images). Blocks without pictures are borrowed
/// unchanged. Shared by the materializer, the image-slot detector
/// and the height estimator so all three agree on the choice.
pub(crate) fn resolve_pictures<'a>(
    block: &'a Block,
    scheme: ColorScheme,
    endpoint_host: &str,
) -> std::borrow::Cow<'a, Block> {
    if !block
        .inlines
        .iter()
        .any(|span| span.kind == InlineKind::Picture)
    {
        return std::borrow::Cow::Borrowed(block);
    }
    let mut resolved = block.clone();
    for span in &mut resolved.inlines {
        if span.kind != InlineKind::Picture {
            continue;
        }
        let (_, _, _, link) = picture_candidates(span);
        let chosen = picture_destination(span, scheme);
        let is_badge = chosen
            .as_deref()
            .is_some_and(|url| tide_badge::parse_badge_url(url, endpoint_host).is_some());
        if is_badge {
            span.kind = InlineKind::Badge;
            span.label = chosen;
            span.destination = link;
        } else {
            span.kind = InlineKind::Image;
            span.destination = chosen.filter(|s| !s.is_empty());
            span.label = None;
        }
    }
    std::borrow::Cow::Owned(resolved)
}

/// Renders one badge span to coloured segments at `width_budget`
/// terminal cells (the content width available to the pill), or
/// `None` when the span carries no resolvable badge key (the alt
/// text then renders as usual). Wider-than-budget badges shrink
/// inside `tide_badge::render_badge` (message-only, then `…`
/// truncation), so the result always fits the budget.
pub(crate) fn segments_for(
    resolver: Option<&dyn BadgeResolver>,
    span: &InlineSpan,
    width_budget: usize,
) -> Option<Vec<BadgeSegment>> {
    let spec = spec_for(resolver, badge_key(span)?)?;
    Some(render_badge(
        &spec,
        &RenderOptions {
            file_icons: file_icons(resolver),
            width_budget,
        },
    ))
}

/// Display width in cells of one badge span's pill at
/// `width_budget`, or `None` when unresolvable. The height
/// estimator and the materializer share this so their wrapping
/// decisions cannot drift.
pub(crate) fn pill_width(
    resolver: Option<&dyn BadgeResolver>,
    span: &InlineSpan,
    width_budget: usize,
) -> Option<usize> {
    segments_for(resolver, span, width_budget).map(|segments| tide_badge::badge_width(&segments))
}

/// Where one `Badge` span's pill lands inside a block's grapheme
/// sequence: `at` is the grapheme index the pill replaces (its
/// first grapheme is emitted there; later covered graphemes are
/// skipped), and `covered` lists the grapheme indexes the pill
/// replaces — the alt-text graphemes inside the span's source
/// range, empty for an empty-alt badge (`![](url)`), whose pill is
/// inserted at the first grapheme at or after the span's start (or
/// at the end of the sequence).
pub(crate) struct BadgePlacement {
    /// Index into `Block::inlines` of the `Badge` span.
    pub(crate) span_index: usize,
    /// Grapheme index where the pill graphemes are inserted.
    pub(crate) at: usize,
    /// Grapheme indexes replaced by the pill (skipped when the
    /// pill renders).
    pub(crate) covered: Vec<usize>,
}

/// Computes the [`BadgePlacement`] of every `Badge` span in
/// `block`, in `block.inlines` order, against one grapheme
/// sequence's per-grapheme sources (`sources[i]` is grapheme `i`'s
/// source range, `None` when unmapped). Shared by the materializer
/// (rendered.rs, post-task-collapse coordinates) and the height
/// estimator (original `block.text` coordinates) so both agree on
/// insertion points and covered ranges by construction.
pub(crate) fn placements(block: &Block, sources: &[Option<SourceRange>]) -> Vec<BadgePlacement> {
    let mut out = Vec::new();
    for (span_index, span) in block.inlines.iter().enumerate() {
        if span.kind != InlineKind::Badge {
            continue;
        }
        let covered: Vec<usize> = sources
            .iter()
            .enumerate()
            .filter_map(|(index, source)| {
                let source = (*source)?;
                (span.source.start <= source.start && source.end <= span.source.end)
                    .then_some(index)
            })
            .collect();
        let at = covered.first().copied().unwrap_or_else(|| {
            sources
                .iter()
                .position(|source| source.is_some_and(|source| span.source.start <= source.start))
                .unwrap_or(sources.len())
        });
        out.push(BadgePlacement {
            span_index,
            at,
            covered,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HeightIndex, LayoutOptions, layout};
    use tide_document::Document;
    use tide_markdown_api::MarkdownParser;
    use tide_markdown_pulldown::PulldownParser;
    use tide_types::Revision;

    fn parse(source: &str) -> Document {
        PulldownParser::new()
            .parse(source, Revision::INITIAL)
            .expect("parse")
    }

    fn laid_out_texts(source: &str, _width: usize, opts: &LayoutOptions) -> Vec<String> {
        let document = parse(source);
        let model = layout(&document, source, None, opts.clone());
        model.lines.iter().map(|line| line.text()).collect()
    }

    #[test]
    fn badge_in_prose_wraps_as_one_unbreakable_pill() {
        let source =
            "See ![x](https://img.shields.io/badge/build-passing-brightgreen) now please ok\n";
        // Wide: one line, pill intact between prose words.
        let wide = laid_out_texts(source, 60, &LayoutOptions::new(60));
        assert_eq!(wide.len(), 1, "{wide:?}");
        assert!(
            wide[0].contains(" build ") && wide[0].contains(" passing "),
            "pill segments in line: {:?}",
            wide[0]
        );
        // Narrow: the pill moves to its own line whole — the label
        // and message segments are never split across lines.
        let narrow = laid_out_texts(source, 16, &LayoutOptions::new(16));
        assert!(
            narrow
                .iter()
                .any(|line| line.contains("build") && line.contains("passing")),
            "pill stays together on one narrow line: {narrow:?}"
        );
        assert!(
            !narrow
                .iter()
                .any(|line| line.contains("build") && !line.contains("passing")),
            "label never stranded without its message: {narrow:?}"
        );
    }

    #[test]
    fn badge_colours_ride_the_pill_spans() {
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        let document = parse(source);
        let model = layout(&document, source, None, LayoutOptions::new(40));
        let spans: Vec<_> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.bg.is_some())
            .collect();
        assert_eq!(spans.len(), 2, "label + message segments: {spans:?}");
        assert_eq!(spans[0].text, " build ");
        assert_eq!(spans[0].bg, Some(tide_badge::DEFAULT_LABEL_COLOR));
        assert_eq!(spans[1].text, " passing ");
        assert_eq!(spans[1].bg, Some((0x44, 0xcc, 0x11)), "brightgreen");
        assert_eq!(spans[1].fg, Some((0, 0, 0)), "auto-contrast on brightgreen");
        // Every pill grapheme maps to the whole image source range.
        let badge_source = document.blocks[0].inlines[0].source;
        for span in &spans {
            assert!(
                span.grapheme_sources
                    .iter()
                    .all(|source| source == badge_source),
                "synthetic per-cell mapping to the whole badge range: {span:?}"
            );
        }
    }

    #[test]
    fn dynamic_badge_renders_placeholder_pill() {
        let source = "![x](https://img.shields.io/github/v/tag/o/r)\n";
        let document = parse(source);
        let model = layout(&document, source, None, LayoutOptions::new(40));
        let texts: Vec<String> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.clone()))
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("tag"))
                && texts.iter().any(|text| text.contains('…')),
            "placeholder pill (label + ellipsis): {texts:?}"
        );
    }

    #[test]
    fn oversize_badge_shrinks_to_message_only_then_truncates() {
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        // Budget 10: message-only (" passing " is 9 cells).
        let lines = laid_out_texts(source, 10, &LayoutOptions::new(10));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("passing") && !line.contains("build")),
            "label dropped at narrow width: {lines:?}"
        );
        // Budget 6: message truncated with an ellipsis.
        let lines = laid_out_texts(source, 6, &LayoutOptions::new(6));
        assert!(
            lines.iter().any(|line| line.contains('…')),
            "truncation ellipsis at tiny width: {lines:?}"
        );
    }

    #[test]
    fn empty_alt_badge_still_renders_a_pill() {
        let source = "go ![](https://img.shields.io/badge/build-passing-brightgreen) end\n";
        let lines = laid_out_texts(source, 40, &LayoutOptions::new(40));
        assert!(
            lines.iter().any(|line| line.contains("passing")),
            "pill inserted for empty alt: {lines:?}"
        );
    }

    #[test]
    fn height_estimates_match_materialized_badge_lines() {
        // The windowed-layout oracle for badges: the width-only
        // estimator (which must price the pill, not the alt text)
        // agrees with the materialized line count at every width.
        for width in [8usize, 12, 16, 20, 30, 60] {
            let source = "See ![x](https://img.shields.io/badge/build-passing-brightgreen) now please ok fine\n\n"
                .to_owned()
                + "tail ![y](https://img.shields.io/github/v/tag/o/r) end\n";
            let document = parse(&source);
            let opts = LayoutOptions::new(width);
            let index = HeightIndex::build(&document, &source, &opts, &|_| None);
            let model = layout(&document, &source, None, opts);
            assert_eq!(
                index.total_lines(),
                model.lines.len(),
                "width {width}: estimator vs materialized lines"
            );
        }
    }

    #[test]
    fn linked_badge_pill_carries_link_destination() {
        let source = "[![x](https://img.shields.io/badge/build-passing-brightgreen)](https://example.com/)\n";
        let document = parse(source);
        let model = layout(&document, source, None, LayoutOptions::new(40));
        let pill_spans: Vec<_> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.bg.is_some())
            .collect();
        assert!(!pill_spans.is_empty(), "pill spans present");
        assert!(
            pill_spans
                .iter()
                .all(|span| span.destination.as_deref() == Some("https://example.com/")),
            "every pill grapheme carries the wrapping link destination: {pill_spans:?}"
        );
    }

    #[test]
    fn wrapped_pill_fragments_keep_badge_colours() {
        // At narrow width the pill lands on its own line; both
        // fragments keep their segment colours there.
        let source = "words before ![x](https://img.shields.io/badge/build-passing-brightgreen) words after\n";
        let document = parse(source);
        let model = layout(&document, source, None, LayoutOptions::new(18));
        let pill_line = model
            .lines
            .iter()
            .find(|line| line.text().contains("passing"))
            .expect("pill line");
        let bgs: Vec<_> = pill_line.spans.iter().filter_map(|span| span.bg).collect();
        assert!(bgs.contains(&tide_badge::DEFAULT_LABEL_COLOR), "{bgs:?}");
        assert!(bgs.contains(&(0x44, 0xcc, 0x11)), "{bgs:?}");
    }

    #[test]
    fn search_match_inside_badge_url_preserves_pill_colours() {
        // Search matches are derived from the buffer source (the
        // synthetic pill text itself is never searched); a match
        // inside the badge URL restyles pill fragments but every
        // fragment keeps its explicit badge colours.
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        let document = parse(source);
        let at = source.find("passing").expect("message in URL");
        let mut opts = LayoutOptions::new(40);
        opts.search_matches = vec![tide_types::SourceRange::from_usize_pair(at, at + 7)];
        let model = layout(&document, source, None, opts);
        let pill_spans: Vec<_> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.text.contains("passing") || span.text.contains("build"))
            .collect();
        assert!(!pill_spans.is_empty(), "pill fragments present");
        assert!(
            pill_spans.iter().all(|span| span.bg.is_some()),
            "colours survive the search split: {pill_spans:?}"
        );
    }

    #[test]
    fn badge_epoch_changes_the_layout_cache_key() {
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        let document = parse(source);
        let mut cache = crate::LayoutCache::new();
        let lay = |cache: &mut crate::LayoutCache, epoch: u64| {
            let mut opts = LayoutOptions::new(40);
            opts.badge_epoch = epoch;
            let _ = cache.layout_cached_without_syntax(&document, source, None, opts);
            cache.stats()
        };
        assert_eq!(lay(&mut cache, 0).misses, 1);
        assert_eq!(lay(&mut cache, 0).hits, 1, "same epoch hits");
        let stats = lay(&mut cache, 1);
        assert_eq!(stats.misses, 2, "new badge epoch misses: {stats:?}");
    }

    #[test]
    fn picture_source_choice_follows_color_scheme() {
        // Sole `<picture>`: layout slots the scheme-matching
        // candidate (dark by default), falling back to `<img>`.
        let source = "<picture>\
            <source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png\">\
            <source media=\"(prefers-color-scheme: light)\" srcset=\"light.png\">\
            <img src=\"fallback.png\" alt=\"Logo\"></picture>\n";
        let document = parse(source);
        let dark = layout(&document, source, None, LayoutOptions::new(40));
        assert_eq!(dark.images.len(), 1, "{dark:?}");
        assert_eq!(dark.images[0].destination, "dark.png", "{dark:?}");

        let mut light_opts = LayoutOptions::new(40);
        light_opts.color_scheme = crate::ColorScheme::Light;
        let light = layout(&document, source, None, light_opts);
        assert_eq!(light.images.len(), 1, "{light:?}");
        assert_eq!(light.images[0].destination, "light.png", "{light:?}");

        // No scheme-matching candidate: the fallback `<img>` wins.
        let source = "<picture>\
            <source media=\"(prefers-color-scheme: light)\" srcset=\"light.png\">\
            <img src=\"fallback.png\" alt=\"Logo\"></picture>\n";
        let document = parse(source);
        let dark = layout(&document, source, None, LayoutOptions::new(40));
        assert_eq!(dark.images[0].destination, "fallback.png", "{dark:?}");
    }

    #[test]
    fn picture_badge_source_renders_as_badge_pill() {
        let source = "see <picture>\
            <source media=\"(prefers-color-scheme: dark)\" \
            srcset=\"https://img.shields.io/badge/build-passing-brightgreen\">\
            <img src=\"x.png\" alt=\"b\"></picture> end\n";
        let document = parse(source);
        let model = layout(&document, source, None, LayoutOptions::new(60));
        let texts: Vec<String> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.clone()))
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("passing")),
            "dark badge source renders a pill: {texts:?}"
        );
        assert!(
            model
                .lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .any(|span| span.bg == Some((0x44, 0xcc, 0x11))),
            "brightgreen pill colours: {model:?}"
        );
        // Height oracle agrees for picture+centred-badge documents.
        for width in [16usize, 24, 60] {
            let opts = LayoutOptions::new(width);
            let index = HeightIndex::build(&document, source, &opts, &|_| None);
            let full = layout(&document, source, None, opts);
            assert_eq!(
                index.total_lines(),
                full.lines.len(),
                "width {width}: estimator vs materialized"
            );
        }
    }

    #[test]
    fn html_badge_row_in_centered_p_wraps_like_prose_badges() {
        let source = "<p align=\"center\">\
            <a href=\"https://example.com/a\"><img src=\"https://img.shields.io/badge/build-passing-brightgreen\" alt=\"Build\"></a> \
            <a href=\"https://example.com/b\"><img src=\"https://img.shields.io/badge/license-MIT-blue\" alt=\"License\"></a>\
            </p>\n";
        let lines = laid_out_texts(source, 20, &LayoutOptions::new(20));
        // Pills never split: label+message stay on one line each.
        for pill in [("build", "passing"), ("license", "MIT")] {
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains(pill.0) && line.contains(pill.1)),
                "pill {pill:?} intact: {lines:?}"
            );
            assert!(
                !lines
                    .iter()
                    .any(|line| line.contains(pill.0) && !line.contains(pill.1)),
                "pill {pill:?} label never stranded: {lines:?}"
            );
        }
        // First line is centred (leading pad), like A1 prose would be
        // at this width only via the HTML align.
        assert!(
            lines[0].starts_with(' '),
            "centred first line is padded: {lines:?}"
        );
    }

    #[test]
    fn resolver_supplied_spec_wins_over_url_parse() {
        #[derive(Debug)]
        struct FixedResolver;
        impl BadgeResolver for FixedResolver {
            fn badge_spec(&self, _key: &str) -> Option<tide_badge::BadgeSpec> {
                let mut spec = tide_badge::BadgeSpec::new("fixed");
                spec.color = (1, 2, 3);
                Some(spec)
            }
        }
        let source = "![x](https://img.shields.io/badge/build-passing-brightgreen)\n";
        let document = parse(source);
        let mut opts = LayoutOptions::new(40);
        opts.badge_resolver = Some(std::sync::Arc::new(FixedResolver));
        let model = layout(&document, source, None, opts);
        let spans: Vec<_> = model
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .filter(|span| span.bg.is_some())
            .collect();
        assert_eq!(spans.len(), 1, "message-only fixed spec: {spans:?}");
        assert_eq!(spans[0].bg, Some((1, 2, 3)));
        assert!(spans[0].text.contains("fixed"), "{:?}", spans[0].text);
    }
}
