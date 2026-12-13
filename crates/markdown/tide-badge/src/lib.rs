//! Pure shields.io badge model and native text renderer.
//!
//! This crate is the *domain* half of badge support (see
//! `docs/plans/badges-and-html-headers.md` §2): it parses shields.io
//! (and badgen.net) badge URLs into a [`BadgeSpec`], knows the shields
//! colour table and WCAG auto-contrast, and renders a spec to
//! coloured text [`BadgeSegment`]s. It performs **no I/O**, spawns no
//! processes, and depends on no provider crate — dynamic badge data
//! arrives through `tide-badge-api` / `tide-badge-curl` and is applied
//! by the application layer, which owns caching and policy.
//!
//! Robustness is a hard requirement: badge URLs and badge JSON come
//! from documents and the network, so every public function here is
//! total — malformed or hostile input yields `None` or a sanitised
//! spec, never a panic.
//!
//! The one exception to "URLs only" is
//! [`parse_github_workflow_svg`]: GitHub serves workflow status as a
//! small SVG (`.../badge.svg`) with no JSON twin, so the fetched SVG
//! text is extracted here into a [`BadgeSpec`] (plan §6 Phase C). The
//! fetch itself (allow-list, `strict` policy) belongs to the caller;
//! this crate stays I/O-free and never rasterizes the SVG.

#![forbid(unsafe_code)]

/// True-colour RGB triple.
///
/// Re-exported from `tide-theme` (same markdown layer, no dependency
/// cycle: `tide-theme` depends on nothing) so badge colours convert
/// to render-model/theme colours by plain assignment later — there
/// is deliberately no second `Rgb` type to convert between.
pub use tide_theme::Rgb;

/// Default badge endpoint host (the configured endpoint may override).
pub const DEFAULT_ENDPOINT_HOST: &str = "img.shields.io";
/// The other recognised badge host (simple `/badge/<l>/<m>/<c>` form).
pub const BADGEN_HOST: &str = "badgen.net";
/// GitHub host: workflow status badges (`.../badge.svg`) are fetched
/// as SVG text (there is no JSON twin) and parsed by
/// [`parse_github_workflow_svg`].
pub const GITHUB_HOST: &str = "github.com";

/// Default label-segment background (`#555`), shields' default.
pub const DEFAULT_LABEL_COLOR: Rgb = (0x55, 0x55, 0x55);
/// Default message-segment background (shields blue `#007ec6`). This
/// is also the shields fallback for an *unknown* message colour.
pub const DEFAULT_COLOR: Rgb = (0x00, 0x7e, 0xc6);

/// URLs longer than this are rejected outright (hostile-input cap).
pub const MAX_URL_LEN: usize = 4096;
/// Label/message text is capped at this many chars after sanitising.
pub const MAX_TEXT_CHARS: usize = 64;
/// GitHub workflow badge SVG bodies larger than this are rejected
/// outright. This mirrors the 64 KiB body cap on the JSON fetch path
/// (plan §4), so the fetcher can bound a `badge.svg` body to exactly
/// the size this parser accepts.
pub const MAX_SVG_LEN: usize = 64 * 1024;

/// Left rounded pill cap (Powerline extra symbols, U+E0B6), used for
/// `Flat` badges when Nerd Font icons are enabled. The cap is part of
/// the label (or message-only) segment's text, so it shares that
/// segment's colours; segment model has no transparent background.
pub const LEFT_CAP: char = '\u{E0B6}';
/// Right rounded pill cap (U+E0B4); counterpart of [`LEFT_CAP`].
pub const RIGHT_CAP: char = '\u{E0B4}';

/// Badge visual style (shields `?style=` values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum BadgeStyle {
    /// Rounded pill (with powerline caps under `file_icons`).
    #[default]
    Flat,
    /// Squared pill, no caps.
    FlatSquare,
    /// Squared pill (shields' gradient is not representable as flat
    /// terminal segments, so this renders like `FlatSquare`).
    Plastic,
    /// UPPERCASE, bold, extra padding, squared.
    ForTheBadge,
    /// Bordered-label approximation: white segments, dark text, bold
    /// message (the count). Best-effort — terminal segments cannot
    /// draw a real border.
    Social,
}

impl BadgeStyle {
    /// Parses a shields query `style=` value. Unknown values yield
    /// `None`; callers fall back to [`BadgeStyle::Flat`] (shields'
    /// own behaviour for an unrecognised style).
    #[must_use]
    pub fn from_query(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "flat" => Some(Self::Flat),
            "flat-square" => Some(Self::FlatSquare),
            "plastic" => Some(Self::Plastic),
            "for-the-badge" => Some(Self::ForTheBadge),
            "social" => Some(Self::Social),
            _ => None,
        }
    }
}

/// Lifecycle state of a badge's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum BadgeState {
    /// Fully described by the URL (static badge).
    #[default]
    Static,
    /// Dynamic badge whose data has not arrived yet; the spec carries
    /// placeholder label/message (`…`).
    Pending,
    /// Dynamic fetch failed; the application decides what placeholder
    /// text (`?`, lock glyph, …) to put in the spec before rendering.
    Failed,
}

/// A fully-resolved badge: everything the renderer needs, nothing it
/// doesn't. Dynamic data, when it arrives, replaces label/message/
/// colour fields of the static placeholder (keeping local overrides
/// the document asked for).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeSpec {
    /// Left-hand label, or `None` for a message-only badge.
    pub label: Option<String>,
    /// Right-hand message (the value side). Never empty in specs
    /// produced by [`parse_badge_url`].
    pub message: String,
    /// Label segment background.
    pub label_color: Rgb,
    /// Message segment background.
    pub color: Rgb,
    /// Visual style.
    pub style: BadgeStyle,
    /// shields `logo=` name (lowercased), if any.
    pub logo: Option<String>,
    /// shields `logoColor=` colour, if any (recorded for the
    /// renderer/application; the native renderer colours the logo
    /// glyph with the automatic contrast foreground).
    pub logo_color: Option<Rgb>,
    /// Link destination when the badge is wrapped in a link. URL
    /// parsing never fills this from the `link` *query* parameter
    /// (shields uses it only for its redirect service; plan §2 says
    /// to ignore it) — the markdown/HTML layer sets it instead.
    pub link: Option<String>,
    /// Human-readable alternative: `"label: message"`, or the
    /// message alone for a message-only badge.
    pub alt: String,
    /// Data lifecycle state.
    pub state: BadgeState,
}

impl BadgeSpec {
    /// A minimal spec: message-only, default colours/style, static.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            alt: message.clone(),
            label: None,
            message,
            label_color: DEFAULT_LABEL_COLOR,
            color: DEFAULT_COLOR,
            style: BadgeStyle::Flat,
            logo: None,
            logo_color: None,
            link: None,
            state: BadgeState::Static,
        }
    }

    /// Returns this spec with a different lifecycle state.
    #[must_use]
    pub fn with_state(mut self, state: BadgeState) -> Self {
        self.state = state;
        self
    }
}

/// Local (per-document) overrides kept for a dynamic badge: taken
/// from the badge URL's query string and applied over whatever the
/// JSON endpoint returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BadgeOverrides {
    /// `?label=` override.
    pub label: Option<String>,
    /// `?color=` override (already parsed; unknown names dropped).
    pub color: Option<Rgb>,
    /// `?labelColor=` override (already parsed).
    pub label_color: Option<Rgb>,
    /// `?style=` override.
    pub style: Option<BadgeStyle>,
    /// `?logo=` override (lowercased).
    pub logo: Option<String>,
    /// `?logoColor=` override (already parsed).
    pub logo_color: Option<Rgb>,
}

/// Result of parsing a badge URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadgeRef {
    /// A static badge fully described by the URL — no network needed.
    Static(BadgeSpec),
    /// A dynamic badge: fetch `https://<host><json_path>` (the path is
    /// pre-validated to the `[A-Za-z0-9/_.-]` charset, `.json` suffixed,
    /// query stripped) and overlay `overrides` on the result. Until
    /// then, render `placeholder`.
    Dynamic {
        /// Allow-listed host the JSON is fetched from.
        host: String,
        /// Validated `.json` path (leading `/`, no query).
        json_path: String,
        /// Document-local overrides from the URL query.
        overrides: BadgeOverrides,
        /// Offline placeholder spec (state [`BadgeState::Pending`]).
        placeholder: BadgeSpec,
    },
}

// ---------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------

/// The shields named-colour table. Aliases follow shields:
/// `success` = brightgreen, `important` = orange, `critical` = red,
/// `informational` = blue, `inactive` = lightgrey; `grey`/`gray`
/// spellings are equivalent.
#[must_use]
pub fn named_color(name: &str) -> Option<Rgb> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "brightgreen" | "success" => (0x44, 0xcc, 0x11),
        "green" => (0x97, 0xca, 0x00),
        "yellowgreen" => (0xa4, 0xa6, 0x1d),
        "yellow" => (0xdf, 0xb3, 0x17),
        "orange" | "important" => (0xfe, 0x7d, 0x37),
        "red" | "critical" => (0xe0, 0x5d, 0x44),
        "blue" | "informational" => (0x00, 0x7e, 0xc6),
        "lightgrey" | "lightgray" | "inactive" => (0x9f, 0x9f, 0x9f),
        "grey" | "gray" => DEFAULT_LABEL_COLOR,
        // CSS basics, common in `logoColor=` (e.g. `logoColor=white`).
        "white" => (255, 255, 255),
        "black" => (0, 0, 0),
        _ => return None,
    })
}

/// Parses a shields colour: a named colour (see [`named_color`]),
/// `#rgb` / `#rrggbb`, bare `rrggbb`, or bare 3-digit hex. `None` for
/// anything else — callers apply the context default (message colour:
/// shields blue; label colour: `#555`).
#[must_use]
pub fn parse_color(input: &str) -> Option<Rgb> {
    let s = input.trim();
    if let Some(rgb) = named_color(s) {
        return Some(rgb);
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let v: Result<Vec<u8>, _> = (0..3)
            .map(|i| u8::from_str_radix(&hex[i..i + 1], 16))
            .collect();
        return v.ok().map(|v| (v[0] * 17, v[1] * 17, v[2] * 17));
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let p = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        return Some((p(0)?, p(2)?, p(4)?));
    }
    None
}

/// WCAG relative luminance of an sRGB colour (0.0 black .. 1.0 white).
#[must_use]
pub fn relative_luminance((r, g, b): Rgb) -> f64 {
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// Foreground (pure white or pure black) with the higher WCAG
/// contrast ratio against `bg`.
#[must_use]
pub fn contrast_foreground(bg: Rgb) -> Rgb {
    let l = relative_luminance(bg);
    let vs_white = 1.05 / (l + 0.05);
    let vs_black = (l + 0.05) / 0.05;
    if vs_white >= vs_black {
        (255, 255, 255)
    } else {
        (0, 0, 0)
    }
}

// ---------------------------------------------------------------------
// Sanitising (terminal-injection guard for remote-supplied text)
// ---------------------------------------------------------------------

/// Strips ANSI/OSC escape sequences, control characters (C0, DEL,
/// C1), and bidi-override/isolate controls from `input`, then caps
/// the result at `max_chars` characters. This is the guard applied
/// to every label/message that comes from a URL or from badge JSON:
/// remote text must never be able to inject terminal escapes.
#[must_use]
pub fn sanitize_text(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(256));
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if out.chars().count() >= max_chars {
            break;
        }
        match ch {
            '\u{1B}' => {
                // Escape sequence: CSI (`ESC [` .. final byte),
                // OSC (`ESC ]` .. BEL or `ESC \`), or a two-char
                // escape — drop the whole sequence.
                match chars.peek() {
                    Some('[') => {
                        chars.next();
                        for c in chars.by_ref() {
                            if ('\u{40}'..='\u{7E}').contains(&c) {
                                break;
                            }
                        }
                    }
                    Some(']') => {
                        chars.next();
                        let mut prev_was_esc = false;
                        for c in chars.by_ref() {
                            if c == '\u{7}' || (prev_was_esc && c == '\\') {
                                break;
                            }
                            prev_was_esc = c == '\u{1B}';
                        }
                    }
                    Some(_) => {
                        chars.next();
                    }
                    None => {}
                }
            }
            c if c.is_control() => {}
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => {}
            c => out.push(c),
        }
    }
    out
}

/// [`sanitize_text`] with the badge cap ([`MAX_TEXT_CHARS`]).
#[must_use]
pub fn sanitize_badge_text(input: &str) -> String {
    sanitize_text(input, MAX_TEXT_CHARS)
}

// ---------------------------------------------------------------------
// URL parsing
// ---------------------------------------------------------------------

fn normalise_endpoint(endpoint_host: &str) -> String {
    let mut s = endpoint_host.trim();
    for prefix in ["https://", "http://"] {
        if let Some(rest) = s
            .get(..prefix.len())
            .filter(|p| p.eq_ignore_ascii_case(prefix))
            .map(|_| &s[prefix.len()..])
        {
            s = rest;
            break;
        }
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or(s);
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        DEFAULT_ENDPOINT_HOST.to_string()
    } else {
        host
    }
}

/// Splits an absolute https URL into `(host, path, query)`.
/// Rejects anything that is not exactly that shape: no other scheme,
/// no userinfo/port tricks, no backslashes, no whitespace or control
/// characters, no empty/`.`/`..` path segments.
fn split_url(url: &str) -> Option<(String, String, String)> {
    if url.is_empty() || url.len() > MAX_URL_LEN || url.contains('\\') {
        return None;
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let no_fragment = url.split('#').next().unwrap_or(url);
    let rest = no_fragment
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &no_fragment[8..])?;
    let (host_raw, path_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if host_raw.is_empty()
        || host_raw.contains(['@', ':', '%', '_'])
        || !host_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || host_raw.starts_with(['.', '-'])
        || host_raw.ends_with(['.', '-'])
        || host_raw.contains("..")
    {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    let (path_raw, query) = match path_query.find('?') {
        Some(i) => (&path_query[..i], &path_query[i + 1..]),
        None => (path_query, ""),
    };
    let path = path_raw.trim_end_matches('/');
    if path.is_empty() || !path.starts_with('/') {
        return None;
    }
    if path
        .split('/')
        .skip(1)
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some((host, path.to_string(), query.to_string()))
}

fn percent_decode(input: &str, plus_as_space: bool) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = input.get(i + 1..i + 3)?;
                if hex.len() != 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Decodes one shields path part: `__` → `_`, `_` → space, then
/// percent-decoding (so `%5F` stays `_` and `%2D` stays `-`).
fn decode_shields_part(raw: &str) -> Option<String> {
    let mut stage = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '_' if chars.peek() == Some(&'_') => {
                chars.next();
                stage.push('_');
            }
            '_' => stage.push(' '),
            c => stage.push(c),
        }
    }
    percent_decode(&stage, false)
}

/// Splits a shields `/badge/` remainder on single `-`, honouring
/// `--` as a literal `-`, then decodes each part.
fn split_shields_parts(remainder: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = vec![String::new()];
    let mut chars = remainder.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '-' if chars.peek() == Some(&'-') => {
                chars.next();
                parts.last_mut()?.push('-');
            }
            '-' => parts.push(String::new()),
            c => parts.last_mut()?.push(c),
        }
    }
    parts.iter().map(|p| decode_shields_part(p)).collect()
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            Some((percent_decode(k, true)?, percent_decode(v, true)?))
        })
        .collect()
}

fn query_get<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn sanitized_opt(raw: Option<&str>) -> Option<String> {
    raw.map(sanitize_badge_text).filter(|s| !s.is_empty())
}

fn raw_logo(query: &[(String, String)]) -> Option<String> {
    sanitized_opt(query_get(query, "logo")).map(|s| s.trim().to_ascii_lowercase())
}

fn build_static(
    label: Option<String>,
    message: String,
    color: Option<String>,
    query: &[(String, String)],
) -> Option<BadgeSpec> {
    let label = match query_get(query, "label") {
        Some(v) => sanitized_opt(Some(v)),
        None => label.and_then(|s| sanitized_opt(Some(&s))),
    };
    let message_raw = query_get(query, "message").map_or(message, str::to_string);
    let message = sanitize_badge_text(&message_raw);
    if message.is_empty() {
        return None;
    }
    let color_str = query_get(query, "color").map(str::to_string).or(color);
    let color = color_str
        .as_deref()
        .and_then(parse_color)
        .unwrap_or(DEFAULT_COLOR);
    let label_color = query_get(query, "labelColor")
        .and_then(parse_color)
        .unwrap_or(DEFAULT_LABEL_COLOR);
    let style = query_get(query, "style")
        .and_then(BadgeStyle::from_query)
        .unwrap_or_default();
    let alt = match &label {
        Some(l) => format!("{l}: {message}"),
        None => message.clone(),
    };
    Some(BadgeSpec {
        label,
        message,
        label_color,
        color,
        style,
        logo: raw_logo(query),
        logo_color: query_get(query, "logoColor").and_then(parse_color),
        link: None,
        alt,
        state: BadgeState::Static,
    })
}

fn strip_image_suffix(s: &str) -> &str {
    let lower = s.to_ascii_lowercase();
    for suffix in [".svg", ".png"] {
        if lower.ends_with(suffix) {
            return &s[..s.len() - suffix.len()];
        }
    }
    s
}

fn parse_static_shields(remainder: &str, query: &[(String, String)]) -> Option<BadgeSpec> {
    if remainder.is_empty() || remainder.contains('/') {
        return None;
    }
    let parts = split_shields_parts(strip_image_suffix(remainder))?;
    let (label, message, color) = match parts.len() {
        1 => (None, parts.into_iter().next()?, None),
        2 => {
            let mut it = parts.into_iter();
            let first = it.next()?;
            let second = it.next()?;
            if parse_color(&second).is_some() {
                // /badge/<message>-<color>
                (None, first, Some(second))
            } else {
                // /badge/<label>-<message> (colour defaults to blue)
                (Some(first), second, None)
            }
        }
        _ => {
            // /badge/<label>-<message>-<color>; with >3 parts the
            // last parses as the colour (if it does) and the middle
            // parts re-join with `-` as the message.
            let mut it = parts.into_iter();
            let label = it.next()?;
            let rest: Vec<String> = it.collect();
            if rest.len() == 2 {
                let mut r = rest.into_iter();
                (Some(label), r.next()?, Some(r.next()?))
            } else if rest.last().is_some_and(|last| parse_color(last).is_some()) {
                let color = rest.last().cloned();
                (Some(label), rest[..rest.len() - 1].join("-"), color)
            } else {
                (Some(label), rest.join("-"), None)
            }
        }
    };
    build_static(label, message, color, query)
}

fn parse_static_badgen(remainder: &str, query: &[(String, String)]) -> Option<BadgeSpec> {
    let raw_segments: Vec<&str> = remainder.split('/').collect();
    if raw_segments.iter().any(|s| s.is_empty()) {
        return None;
    }
    let mut segments: Vec<String> = raw_segments
        .iter()
        .map(|s| percent_decode(s, false))
        .collect::<Option<Vec<_>>>()?;
    if let Some(last) = segments.last_mut() {
        *last = strip_image_suffix(last).to_string();
    }
    let (label, message, color) = match segments.len() {
        2 => {
            let mut it = segments.into_iter();
            let first = it.next()?;
            let second = it.next()?;
            if parse_color(&second).is_some() {
                (None, first, Some(second))
            } else {
                (Some(first), second, None)
            }
        }
        3 => {
            let mut it = segments.into_iter();
            (Some(it.next()?), it.next()?, Some(it.next()?))
        }
        _ => return None,
    };
    build_static(label, message, color, query)
}

fn build_overrides(query: &[(String, String)]) -> BadgeOverrides {
    BadgeOverrides {
        label: sanitized_opt(query_get(query, "label")),
        color: query_get(query, "color").and_then(parse_color),
        label_color: query_get(query, "labelColor").and_then(parse_color),
        style: query_get(query, "style").and_then(BadgeStyle::from_query),
        logo: raw_logo(query),
        logo_color: query_get(query, "logoColor").and_then(parse_color),
    }
}

/// Offline placeholder label for a dynamic badge path, per plan §2's
/// table (`github/v/tag` → `tag`, …); anything unlisted falls back to
/// the last path segment.
#[must_use]
pub fn placeholder_label_for_path(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let label = match segs.as_slice() {
        ["github", "v", "tag", ..] => "tag",
        ["github", "v", "release", ..] => "release",
        ["github", "license", ..] => "license",
        ["github", "actions", "workflow", "status", ..] => "build",
        ["github", "stars", ..] => "stars",
        ["npm", "v", ..] => "npm",
        ["crates", "v", ..] => "crates.io",
        ["pypi", "v", ..] => "pypi",
        ["docker", ..] => "docker",
        _ => segs.last().copied().unwrap_or("badge"),
    };
    label.to_string()
}

fn is_dynamic_path_charset(path: &str) -> bool {
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'.' | b'-'))
        && !path.contains("//")
        && path
            .split('/')
            .skip(1)
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn parse_dynamic(host: &str, path: &str, query: &[(String, String)]) -> Option<BadgeRef> {
    // Percent-encoded dynamic paths are rejected: the JSON path is
    // built from the literal path only (charset [A-Za-z0-9/_.-]).
    if path.contains('%') || !is_dynamic_path_charset(path) {
        return None;
    }
    let base = strip_image_suffix(path);
    let json_path = if base.ends_with(".json") {
        base.to_string()
    } else {
        format!("{base}.json")
    };
    if json_path.len() > 2048 {
        return None;
    }
    let overrides = build_overrides(query);
    let label = overrides
        .label
        .clone()
        .unwrap_or_else(|| placeholder_label_for_path(base));
    let placeholder = BadgeSpec {
        alt: format!("{label}: …"),
        label: Some(label),
        message: "…".to_string(),
        label_color: overrides.label_color.unwrap_or(DEFAULT_LABEL_COLOR),
        color: overrides.color.unwrap_or(DEFAULT_COLOR),
        style: overrides.style.unwrap_or_default(),
        logo: overrides.logo.clone(),
        logo_color: overrides.logo_color,
        link: None,
        state: BadgeState::Pending,
    };
    Some(BadgeRef::Dynamic {
        host: host.to_string(),
        json_path,
        overrides,
        placeholder,
    })
}

/// Parses a GitHub workflow badge URL
/// (`https://github.com/<owner>/<repo>/.../badge.svg`): at least three
/// path segments, the last exactly `badge.svg`, and the dynamic path
/// charset. The result is a [`BadgeRef::Dynamic`] whose `json_path`
/// field carries the SVG path itself (callers route on the `.svg`
/// suffix — see `BadgeFetchKind` in the app layer); the offline
/// placeholder label is `build` (or a `?label=` override), following
/// the workflow-family row of [`placeholder_label_for_path`]'s table.
fn parse_github_workflow_badge(path: &str, query: &[(String, String)]) -> Option<BadgeRef> {
    if path.contains('%') || !is_dynamic_path_charset(path) {
        return None;
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 3 || segments.last().copied() != Some("badge.svg") {
        return None;
    }
    let overrides = build_overrides(query);
    let label = overrides
        .label
        .clone()
        .unwrap_or_else(|| "build".to_string());
    let placeholder = BadgeSpec {
        alt: format!("{label}: …"),
        label: Some(label),
        message: "…".to_string(),
        label_color: overrides.label_color.unwrap_or(DEFAULT_LABEL_COLOR),
        color: overrides.color.unwrap_or(DEFAULT_COLOR),
        style: overrides.style.unwrap_or_default(),
        logo: overrides.logo.clone(),
        logo_color: overrides.logo_color,
        link: None,
        state: BadgeState::Pending,
    };
    Some(BadgeRef::Dynamic {
        host: GITHUB_HOST.to_string(),
        json_path: path.to_string(),
        overrides,
        placeholder,
    })
}

/// Parses a badge URL against the configured endpoint host.
///
/// Recognised: `<endpoint>/badge/...` (shields grammar),
/// `<endpoint>/static/v1?...`, `badgen.net/badge/<l>/<m>/<c>`,
/// `github.com/.../badge.svg` workflow URLs, and — for the endpoint
/// host only — any other path as a dynamic badge. Everything else
/// (other hosts, non-https schemes, malformed or hostile shapes)
/// yields `None`. Never panics.
#[must_use]
pub fn parse_badge_url(url: &str, endpoint_host: &str) -> Option<BadgeRef> {
    let endpoint = normalise_endpoint(endpoint_host);
    let (host, path, query_str) = split_url(url)?;
    let query = parse_query(&query_str);

    if host == BADGEN_HOST {
        let remainder = path.strip_prefix("/badge/")?;
        return parse_static_badgen(remainder, &query).map(BadgeRef::Static);
    }
    if host == GITHUB_HOST {
        return parse_github_workflow_badge(&path, &query);
    }
    if host != endpoint {
        return None;
    }
    if path == "/static/v1" {
        return build_static(None, String::new(), None, &query).map(BadgeRef::Static);
    }
    if let Some(remainder) = path.strip_prefix("/badge/") {
        return parse_static_shields(remainder, &query).map(BadgeRef::Static);
    }
    if path == "/badge" {
        return None;
    }
    parse_dynamic(&host, &path, &query)
}

// ---------------------------------------------------------------------
// GitHub workflow badge SVG extraction (plan §6 Phase C, parser only)
// ---------------------------------------------------------------------

/// Decodes the basic XML entities (`&amp; &lt; &gt; &quot; &apos;`,
/// decimal `&#NN;`, hex `&#xHH;`) in one left-to-right pass, so a
/// decoded `&` is never re-decoded (`&amp;amp;` → `&amp;`). Anything
/// that is not a well-formed basic entity — unknown names, missing
/// `;`, out-of-range code points — is left literal. There is no DTD
/// or external-entity support (and no XML-parser dependency): this
/// covers exactly what badge generators emit in attribute/text
/// content, and hostile input simply passes through to the sanitiser.
fn decode_xml_entities(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let Some(ch) = input[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // The longest basic entity is `&#x10FFFF;` (10 bytes); a `;`
        // further away cannot terminate a basic entity, so bound the
        // search and otherwise leave the `&` literal.
        let window_end = (i + 13).min(bytes.len());
        let semi = bytes[i + 1..window_end]
            .iter()
            .position(|&b| b == b';')
            .map(|p| i + 1 + p);
        let decoded = semi.and_then(|s| {
            let body = &input[i + 1..s];
            match body {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let num = body.strip_prefix('#')?;
                    let (digits, radix) = if let Some(hex) =
                        num.strip_prefix('x').or_else(|| num.strip_prefix('X'))
                    {
                        (hex, 16)
                    } else {
                        (num, 10)
                    };
                    if digits.is_empty() {
                        return None;
                    }
                    u32::from_str_radix(digits, radix)
                        .ok()
                        .and_then(char::from_u32)
                }
            }
        });
        match (semi, decoded) {
            (Some(s), Some(ch)) => {
                out.push(ch);
                i = s + 1;
            }
            _ => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// Parses an SVG `fill` value: everything [`parse_color`] accepts
/// (shields names, `#rgb`/`#rrggbb`), plus the CSS `rgb(r, g, b)`
/// functional form SVG generators occasionally use (integer or
/// percentage components, comma- or space-separated). Anything else
/// (`url(#gradient)`, `none`, `rgba(...)`, …) yields `None` and the
/// caller applies the segment default.
fn parse_svg_fill(raw: &str) -> Option<Rgb> {
    let s = raw.trim();
    if let Some(rgb) = parse_color(s) {
        return Some(rgb);
    }
    let prefix = s.get(..4)?;
    if !prefix.eq_ignore_ascii_case("rgb(") {
        return None;
    }
    let inner = s[prefix.len()..].strip_suffix(')')?.trim();
    fn component(part: &str) -> Option<u8> {
        let part = part.trim();
        if let Some(pct) = part.strip_suffix('%') {
            let pct: u32 = pct.trim().parse().ok()?;
            if pct > 100 {
                return None;
            }
            u8::try_from((pct * 255 + 50) / 100).ok()
        } else {
            u8::try_from(part.parse::<u32>().ok()?).ok()
        }
    }
    let parts: Vec<&str> = if inner.contains(',') {
        inner.split(',').collect()
    } else {
        inner.split_whitespace().collect()
    };
    if parts.len() != 3 {
        return None;
    }
    Some((
        component(parts[0])?,
        component(parts[1])?,
        component(parts[2])?,
    ))
}

/// Drops markup tags from `<title>` content (nested elements such as
/// `<tspan>`), keeping only text. Runs on the still-entity-encoded
/// text, so an encoded `&lt;` survives as literal text afterwards.
fn strip_markup(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            match text[i + 1..].find('>') {
                Some(rel) => i += 1 + rel + 1,
                None => break,
            }
        } else {
            let Some(ch) = text[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Case-insensitive (ASCII) substring search over bytes; `needle`
/// must be lowercase ASCII. Badge SVGs are a few hundred bytes, so
/// the naive scan is fine and keeps dependencies at zero.
fn find_bytes_ieq(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from > hay.len() - needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len())
        .find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// What the hand scanner lifts out of a badge SVG, in document order.
struct SvgScan {
    /// `aria-label` on the first (root) `<svg>` element, if present.
    root_aria: Option<String>,
    /// First non-empty `aria-label` on any element, if any.
    first_aria: Option<String>,
    /// Text content of the first non-empty `<title>` element
    /// (inner markup stripped, entities still encoded).
    title: Option<String>,
    /// `fill` values of `<rect>` elements that carry one, in order.
    rect_fills: Vec<String>,
    seen_svg: bool,
}

/// A small tolerant tag scanner — deliberately *not* an XML parser
/// (no new dependency; see [`decode_xml_entities`]). It recognises
/// opening tags and their quoted attributes, skips comments, CDATA,
/// declarations, processing instructions and closing tags, and is
/// case-insensitive for tag/attribute names (namespace prefixes are
/// stripped, so `<svg:rect>` counts as `rect`). Its limits are
/// accepted best-effort behaviour on hostile input, bounded by
/// [`MAX_SVG_LEN`]: a tag never closed by `>` (including an
/// unterminated quoted value) is discarded, an unclosed `<title>`
/// yields no title text, and markup-like text inside `<script>` is
/// not understood as script content. It never panics and always
/// terminates: every branch advances the scan position.
fn scan_svg(svg: &str) -> SvgScan {
    let bytes = svg.as_bytes();
    let mut scan = SvgScan {
        root_aria: None,
        first_aria: None,
        title: None,
        rect_fills: Vec::new(),
        seen_svg: false,
    };
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel) = svg[i..].find('<') else {
            break;
        };
        let lt = i + rel;
        if svg[lt..].starts_with("<!--") {
            match svg[lt + 4..].find("-->") {
                Some(end) => i = lt + 4 + end + 3,
                None => break,
            }
            continue;
        }
        if svg[lt..].starts_with("<![CDATA[") {
            match svg[lt + 9..].find("]]>") {
                Some(end) => i = lt + 9 + end + 3,
                None => break,
            }
            continue;
        }
        let Some(&next) = bytes.get(lt + 1) else {
            break;
        };
        if matches!(next, b'/' | b'?' | b'!') {
            // Closing tag, processing instruction, or declaration:
            // none of them carry badge data we read.
            match svg[lt + 1..].find('>') {
                Some(end) => i = lt + 1 + end + 1,
                None => break,
            }
            continue;
        }
        // Opening tag: name, then attributes until `>` or `/>`.
        let mut j = lt + 1;
        while j < bytes.len()
            && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'-' | b'_' | b':'))
        {
            j += 1;
        }
        if j == lt + 1 {
            // Stray `<` that starts no tag.
            i = lt + 1;
            continue;
        }
        let raw_name = &svg[lt + 1..j];
        let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
        let tag = local.to_ascii_lowercase();
        let mut attrs: Vec<(String, Option<String>)> = Vec::new();
        let mut k = j;
        let mut closed = false;
        let mut self_closing = false;
        while k < bytes.len() {
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k >= bytes.len() {
                break;
            }
            if bytes[k] == b'>' {
                closed = true;
                k += 1;
                break;
            }
            if bytes[k] == b'/' {
                if bytes.get(k + 1) == Some(&b'>') {
                    closed = true;
                    self_closing = true;
                    k += 2;
                    break;
                }
                k += 1;
                continue;
            }
            let name_start = k;
            while k < bytes.len()
                && !bytes[k].is_ascii_whitespace()
                && !matches!(bytes[k], b'=' | b'>' | b'/' | b'"' | b'\'')
            {
                k += 1;
            }
            if k == name_start {
                // Stray quote or similar: skip one byte so the loop
                // always makes progress.
                k += 1;
                continue;
            }
            let name = svg[name_start..k].to_ascii_lowercase();
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            let mut value = None;
            if bytes.get(k) == Some(&b'=') {
                k += 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                match bytes.get(k) {
                    Some(&quote @ (b'"' | b'\'')) => {
                        // Entity-encoded quotes (`&quot;`) are six
                        // ordinary bytes here, so they cannot end the
                        // value early; decoding happens later.
                        if let Some(end) = svg[k + 1..].find(quote as char) {
                            value = Some(svg[k + 1..k + 1 + end].to_string());
                            k += 1 + end + 1;
                        } else {
                            k = bytes.len();
                        }
                    }
                    Some(_) => {
                        let value_start = k;
                        while k < bytes.len()
                            && !bytes[k].is_ascii_whitespace()
                            && bytes[k] != b'>'
                            && !(bytes[k] == b'/' && bytes.get(k + 1) == Some(&b'>'))
                        {
                            k += 1;
                        }
                        value = Some(svg[value_start..k].to_string());
                    }
                    None => {}
                }
            }
            attrs.push((name, value));
        }
        if !closed {
            // EOF inside a tag: discard the incomplete tag rather
            // than trusting half-scanned attributes.
            break;
        }
        let attr = |name: &str| -> Option<String> {
            attrs
                .iter()
                .find(|(n, _)| n == name)
                .and_then(|(_, v)| v.clone())
        };
        if tag == "svg" && !scan.seen_svg {
            scan.seen_svg = true;
            scan.root_aria = attr("aria-label");
        }
        if scan.first_aria.is_none() {
            scan.first_aria = attr("aria-label").filter(|v| !v.is_empty());
        }
        if tag == "rect" {
            scan.rect_fills.extend(attr("fill"));
        }
        i = k;
        // Unclosed `<title>`: no title text; scanning simply
        // continues after the opening tag (best effort).
        if tag == "title"
            && scan.title.is_none()
            && !self_closing
            && let Some(close) = find_bytes_ieq(bytes, b"</title", k)
        {
            let stripped = strip_markup(&svg[k..close]);
            if !stripped.trim().is_empty() {
                scan.title = Some(stripped);
            }
            i = close;
        }
    }
    scan
}

/// Extracts a [`BadgeSpec`] from a GitHub workflow badge SVG
/// (`.../badge.svg`), the Phase C parser half of plan §6. Fetching
/// that SVG under the `strict` policy is the caller's job (Phase B);
/// the body passed here must already be bounded — anything over
/// [`MAX_SVG_LEN`] (64 KiB, the same cap as the JSON path) is
/// rejected. The SVG is never rasterized; this is text + colour
/// extraction into the usual spec, sanitised like every other
/// remote-supplied badge. Never panics.
///
/// Text: the `aria-label` on the root `<svg>` if present, else the
/// first `aria-label` on any element, else the first non-empty
/// `<title>` content. The text has the form `"name: status"`: it is
/// split on the *first* colon — label is the trimmed name, message
/// the trimmed remainder (which may itself contain colons). With no
/// colon the whole text is the message and the label is `None`
/// (shields' message-only semantics); an empty label part
/// (`": passing"`) also yields `None`, while an empty message
/// (`"build:"`) rejects the badge outright, mirroring
/// [`BadgeSpec::new`]'s never-empty-message invariant. Basic XML
/// entities are decoded before splitting and sanitising, so
/// `&amp;`/`&#58;` behave as the characters they denote.
///
/// Colours: the `fill` values of the first two `<rect>` elements
/// that carry a `fill`, in document order — GitHub badges paint the
/// label segment first and the status segment second. Each goes
/// through [`parse_color`] (plus `rgb()`; see `parse_svg_fill`);
/// missing or unparseable fills (`url(#…)`, `none`, …) fall back to
/// the usual segment defaults (label `#555`, message shields blue).
/// A single rect fill is the message colour. Fills on non-`<rect>`
/// elements are ignored, as are any rects past the second. This
/// positional rule is the scanner's known limit: it does not
/// interpret `clipPath`/`gradient` scoping, it assumes the first
/// two rects are the two badge segments as GitHub emits them.
///
/// The result is a static, `Flat`, logo-less spec whose `alt` is
/// the decoded, sanitised, trimmed original text.
#[must_use]
pub fn parse_github_workflow_svg(svg: &str) -> Option<BadgeSpec> {
    if svg.len() > MAX_SVG_LEN {
        return None;
    }
    let scan = scan_svg(svg);
    let decoded = [scan.root_aria, scan.first_aria, scan.title]
        .into_iter()
        .flatten()
        .map(|cand| decode_xml_entities(&cand))
        .find(|text| !text.trim().is_empty())?;
    let text = decoded.trim();
    let clean = |part: &str| sanitize_badge_text(part.trim()).trim().to_string();
    let (label_part, message_part) = match text.find(':') {
        Some(idx) => (Some(&text[..idx]), &text[idx + 1..]),
        None => (None, text),
    };
    let label = label_part.map(clean).filter(|s| !s.is_empty());
    let message = clean(message_part);
    if message.is_empty() {
        return None;
    }
    let alt = clean(text);
    let fill = |idx: usize| {
        scan.rect_fills
            .get(idx)
            .and_then(|f| parse_svg_fill(&decode_xml_entities(f)))
    };
    let (label_color, color) = match scan.rect_fills.len() {
        0 => (DEFAULT_LABEL_COLOR, DEFAULT_COLOR),
        1 => (DEFAULT_LABEL_COLOR, fill(0).unwrap_or(DEFAULT_COLOR)),
        _ => (
            fill(0).unwrap_or(DEFAULT_LABEL_COLOR),
            fill(1).unwrap_or(DEFAULT_COLOR),
        ),
    };
    Some(BadgeSpec {
        label,
        message,
        label_color,
        color,
        style: BadgeStyle::Flat,
        logo: None,
        logo_color: None,
        link: None,
        alt,
        state: BadgeState::Static,
    })
}

// ---------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------

/// One coloured run of badge text. This is the pure-crate rendering
/// output; the application/layout layer maps it onto render-model
/// spans (which is where optional/transparent colours would live).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeSegment {
    /// Segment text, including padding spaces and any pill caps.
    pub text: String,
    /// Foreground colour (auto-contrast against `bg`).
    pub fg: Rgb,
    /// Background colour.
    pub bg: Rgb,
    /// Bold attribute (for-the-badge, social count).
    pub bold: bool,
}

/// Options for [`render_badge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderOptions {
    /// Nerd Font icons available: enables the powerline pill caps on
    /// `Flat` badges and logo glyphs.
    pub file_icons: bool,
    /// Maximum total display width in terminal cells; `0` = unbounded.
    /// Wider badges shrink to message-only, then truncate with `…`.
    pub width_budget: usize,
}

/// Total display width of rendered segments in terminal cells.
#[must_use]
pub fn badge_width(segments: &[BadgeSegment]) -> usize {
    segments
        .iter()
        .map(|s| tide_text::display_width(&s.text))
        .sum()
}

/// Maps a shields `logo=` name to a Nerd Font glyph (Font Awesome /
/// devicon private-use codepoints, each one cell wide under
/// `tide-text`'s width rules). Best-effort coverage of the common
/// brands; unknown names yield `None` and are dropped.
#[must_use]
pub fn logo_glyph(name: &str) -> Option<char> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "github" => '\u{F09B}',
        "gitlab" => '\u{F296}',
        "linux" => '\u{F17C}',
        "apple" => '\u{F179}',
        "windows" | "microsoft" => '\u{F17A}',
        "rust" => '\u{E7D3}',
        "python" => '\u{F3E2}',
        "node" | "nodejs" | "nodedotjs" => '\u{F3D2}',
        "npm" => '\u{F3D4}',
        "docker" => '\u{F395}',
        "git" => '\u{F1D3}',
        "discord" => '\u{F392}',
        "telegram" => '\u{F2C6}',
        "twitter" | "x" => '\u{F099}',
        "java" => '\u{F4C4}',
        "html5" => '\u{F13B}',
        "css3" | "css" => '\u{F13C}',
        "chrome" => '\u{F268}',
        "firefox" => '\u{F269}',
        "android" => '\u{F17B}',
        "facebook" => '\u{F09A}',
        "instagram" => '\u{F16D}',
        "linkedin" => '\u{F08C}',
        "youtube" => '\u{F167}',
        "twitch" => '\u{F1E8}',
        "reddit" => '\u{F1A1}',
        "stackoverflow" => '\u{F16C}',
        "kubernetes" => '\u{E7B2}',
        "go" | "golang" => '\u{E724}',
        "license" => '\u{F24A}',
        _ => return None,
    })
}

fn display_transform(spec: &BadgeSpec, raw: &str) -> String {
    if spec.style == BadgeStyle::ForTheBadge {
        raw.to_uppercase()
    } else {
        raw.to_string()
    }
}

fn build_segments(
    spec: &BadgeSpec,
    label: Option<&str>,
    message: &str,
    opts: &RenderOptions,
) -> Vec<BadgeSegment> {
    let logo = if opts.file_icons {
        spec.logo.as_deref().and_then(logo_glyph)
    } else {
        None
    };
    let social_bg: Rgb = (255, 255, 255);
    let social_fg: Rgb = (0x33, 0x33, 0x33);

    if spec.style == BadgeStyle::Social {
        let logo_prefix = logo.map_or_else(String::new, |g| format!("{g} "));
        let mut segs = Vec::new();
        if let Some(label) = label {
            segs.push(BadgeSegment {
                text: format!(" {logo_prefix}{label} "),
                fg: social_fg,
                bg: social_bg,
                bold: false,
            });
        } else {
            // Message-only social badge: the logo rides the count.
            segs.push(BadgeSegment {
                text: format!(" {logo_prefix}{message} "),
                fg: social_fg,
                bg: social_bg,
                bold: true,
            });
            return segs;
        }
        segs.push(BadgeSegment {
            text: format!(" {message} "),
            fg: social_fg,
            bg: social_bg,
            bold: true,
        });
        return segs;
    }

    let pad = if spec.style == BadgeStyle::ForTheBadge {
        "  "
    } else {
        " "
    };
    let caps = opts.file_icons && spec.style == BadgeStyle::Flat;
    let bold = spec.style == BadgeStyle::ForTheBadge;
    let mut segs = Vec::new();
    let mut logo_pending = logo;
    if let Some(label) = label {
        let logo_prefix = logo_pending
            .take()
            .map_or_else(String::new, |g| format!("{g} "));
        let cap = if caps {
            format!("{LEFT_CAP}")
        } else {
            String::new()
        };
        segs.push(BadgeSegment {
            text: format!("{cap}{pad}{logo_prefix}{label}{pad}"),
            fg: contrast_foreground(spec.label_color),
            bg: spec.label_color,
            bold,
        });
    }
    let logo_prefix = logo_pending
        .take()
        .map_or_else(String::new, |g| format!("{g} "));
    let left_cap = if caps && label.is_none() {
        format!("{LEFT_CAP}")
    } else {
        String::new()
    };
    let right_cap = if caps {
        format!("{RIGHT_CAP}")
    } else {
        String::new()
    };
    segs.push(BadgeSegment {
        text: format!("{left_cap}{pad}{logo_prefix}{message}{pad}{right_cap}"),
        fg: contrast_foreground(spec.color),
        bg: spec.color,
        bold,
    });
    segs
}

fn truncate_to_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return "…".to_string();
    }
    let limit = max_width - 1; // reserve one cell for `…`
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = tide_text::char_display_width(ch);
        if used + w > limit {
            break;
        }
        used += w;
        out.push(ch);
    }
    out.push('…');
    out
}

/// Renders a badge spec to coloured segments. The badge is a single
/// unbreakable unit: if the result exceeds `opts.width_budget`
/// (when non-zero) the label is dropped first, then the message is
/// truncated with a trailing `…` (a degenerate budget smaller than
/// the padding still yields the `…` message segment).
#[must_use]
pub fn render_badge(spec: &BadgeSpec, opts: &RenderOptions) -> Vec<BadgeSegment> {
    let label_display = spec
        .label
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| display_transform(spec, s));
    let message_display = display_transform(spec, &spec.message);

    let full = build_segments(spec, label_display.as_deref(), &message_display, opts);
    if opts.width_budget == 0 || badge_width(&full) <= opts.width_budget {
        return full;
    }
    // Too wide: message-only (drops the label segment entirely).
    let msg_only = build_segments(spec, None, &message_display, opts);
    if badge_width(&msg_only) <= opts.width_budget {
        return msg_only;
    }
    // Still too wide: truncate the message content to the space the
    // message-only segments leave for it.
    let overhead = badge_width(&msg_only) - tide_text::display_width(&message_display);
    let avail = opts.width_budget.saturating_sub(overhead);
    let truncated = truncate_to_width(&message_display, avail);
    build_segments(spec, None, &truncated, opts)
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(label: Option<&str>, message: &str, color: Rgb) -> BadgeSpec {
        let mut s = BadgeSpec::new(message);
        s.label = label.map(str::to_string);
        s.color = color;
        s
    }

    fn static_of(url: &str) -> BadgeSpec {
        match parse_badge_url(url, "img.shields.io") {
            Some(BadgeRef::Static(s)) => s,
            other => panic!("expected static for {url:?}, got {other:?}"),
        }
    }

    fn texts(segs: &[BadgeSegment]) -> Vec<String> {
        segs.iter().map(|s| s.text.clone()).collect()
    }

    const BRIGHTGREEN: Rgb = (0x44, 0xcc, 0x11);

    // --- grammar -----------------------------------------------------

    #[test]
    fn static_three_part_and_escapes() {
        let s = static_of("https://img.shields.io/badge/hello--world-foo__bar-brightgreen");
        assert_eq!(s.label.as_deref(), Some("hello-world"));
        assert_eq!(s.message, "foo_bar");
        assert_eq!(s.color, BRIGHTGREEN);
        assert_eq!(s.label_color, DEFAULT_LABEL_COLOR);
        assert_eq!(s.state, BadgeState::Static);
        assert_eq!(s.alt, "hello-world: foo_bar");
    }

    #[test]
    fn static_underscore_space_and_percent() {
        let s = static_of("https://img.shields.io/badge/code_coverage-98%25-yellow");
        assert_eq!(s.label.as_deref(), Some("code coverage"));
        assert_eq!(s.message, "98%");
        assert_eq!(s.color, (0xdf, 0xb3, 0x17));
    }

    #[test]
    fn static_two_part_message_color() {
        let s = static_of("https://img.shields.io/badge/passing-brightgreen");
        assert_eq!(s.label, None);
        assert_eq!(s.message, "passing");
        assert_eq!(s.color, BRIGHTGREEN);
    }

    #[test]
    fn static_two_part_label_message_defaults_blue() {
        let s = static_of("https://img.shields.io/badge/build-passing");
        assert_eq!(s.label.as_deref(), Some("build"));
        assert_eq!(s.message, "passing");
        assert_eq!(s.color, DEFAULT_COLOR);
    }

    #[test]
    fn static_query_overrides_and_ignored_params() {
        let s = static_of(
            "https://img.shields.io/badge/build-passing-red?style=flat-square&logo=GitHub&logoColor=white&labelColor=101010&cacheSeconds=3600&logoSize=auto&link=https://example.com",
        );
        assert_eq!(s.style, BadgeStyle::FlatSquare);
        assert_eq!(s.logo.as_deref(), Some("github"));
        assert_eq!(s.logo_color, Some((255, 255, 255)));
        assert_eq!(s.label_color, (0x10, 0x10, 0x10));
        assert_eq!(s.link, None, "query link param is ignored per plan §2");
        assert_eq!(s.color, (0xe0, 0x5d, 0x44));
    }

    #[test]
    fn static_v1_query_form() {
        let s = static_of(
            "https://img.shields.io/static/v1?label=License&message=MIT&color=blue&style=for-the-badge",
        );
        assert_eq!(s.label.as_deref(), Some("License"));
        assert_eq!(s.message, "MIT");
        assert_eq!(s.color, (0x00, 0x7e, 0xc6));
        assert_eq!(s.style, BadgeStyle::ForTheBadge);
    }

    #[test]
    fn static_hex_color_in_path() {
        let s = static_of("https://img.shields.io/badge/docs-latest-%23abc123");
        assert_eq!(s.color, (0xab, 0xc1, 0x23));
        let s = static_of("https://img.shields.io/badge/docs-latest-abc");
        assert_eq!(s.color, (0xaa, 0xbb, 0xcc), "3-digit hex expands");
    }

    #[test]
    fn badgen_simple_form() {
        let s = match parse_badge_url(
            "https://badgen.net/badge/build/passing/green",
            "img.shields.io",
        ) {
            Some(BadgeRef::Static(s)) => s,
            other => panic!("expected badgen static, got {other:?}"),
        };
        assert_eq!(s.label.as_deref(), Some("build"));
        assert_eq!(s.message, "passing");
        assert_eq!(s.color, (0x97, 0xca, 0x00));
        // Non-/badge/ badgen paths are not badges in this round.
        assert!(parse_badge_url("https://badgen.net/npm/v/react", "img.shields.io").is_none());
    }

    #[test]
    fn custom_endpoint_host_recognised() {
        let url = "https://badges.example.com/badge/build-ok-green";
        let s = match parse_badge_url(url, "badges.example.com") {
            Some(BadgeRef::Static(s)) => s,
            other => panic!("expected static, got {other:?}"),
        };
        assert_eq!(s.message, "ok");
        assert!(parse_badge_url(url, "img.shields.io").is_none());
        // Endpoint may be given as a full URL (config default form).
        assert!(parse_badge_url(url, "https://badges.example.com").is_some());
    }

    // --- colours / contrast ------------------------------------------

    #[test]
    fn colour_table_and_hex() {
        assert_eq!(parse_color("brightgreen"), Some(BRIGHTGREEN));
        assert_eq!(parse_color("success"), Some(BRIGHTGREEN));
        assert_eq!(parse_color("important"), Some((0xfe, 0x7d, 0x37)));
        assert_eq!(parse_color("critical"), Some((0xe0, 0x5d, 0x44)));
        assert_eq!(parse_color("informational"), Some(DEFAULT_COLOR));
        assert_eq!(parse_color("inactive"), Some((0x9f, 0x9f, 0x9f)));
        assert_eq!(parse_color("lightgray"), Some((0x9f, 0x9f, 0x9f)));
        assert_eq!(parse_color("grey"), Some(DEFAULT_LABEL_COLOR));
        assert_eq!(parse_color("#abc"), Some((0xaa, 0xbb, 0xcc)));
        assert_eq!(parse_color("A0B1C2"), Some((0xa0, 0xb1, 0xc2)));
        assert_eq!(parse_color("#a0b1c2"), Some((0xa0, 0xb1, 0xc2)));
        assert_eq!(parse_color("not-a-colour"), None);
        assert_eq!(parse_color(""), None);
        assert_eq!(parse_color("#abcd"), None);
    }

    #[test]
    fn unknown_colour_falls_back_to_defaults() {
        // Message colour position: shields blue.
        let s = static_of("https://img.shields.io/badge/build-passing-chartreuse");
        assert_eq!(s.color, DEFAULT_COLOR);
        // labelColor position: #555.
        let s = static_of("https://img.shields.io/badge/build-passing-red?labelColor=chartreuse");
        assert_eq!(s.label_color, DEFAULT_LABEL_COLOR);
    }

    #[test]
    fn contrast_known_pairs() {
        assert_eq!(contrast_foreground((255, 255, 255)), (0, 0, 0));
        assert_eq!(contrast_foreground((0, 0, 0)), (255, 255, 255));
        assert_eq!(contrast_foreground(DEFAULT_LABEL_COLOR), (255, 255, 255));
        assert_eq!(contrast_foreground((0xdf, 0xb3, 0x17)), (0, 0, 0), "yellow");
        assert_eq!(
            contrast_foreground(DEFAULT_COLOR),
            (0, 0, 0),
            "shields blue"
        );
        assert_eq!(contrast_foreground(BRIGHTGREEN), (0, 0, 0));
    }

    // --- dynamic -------------------------------------------------------

    #[test]
    fn dynamic_json_path_query_stripped_overrides_kept() {
        let url = "https://img.shields.io/github/v/tag/bethropolis/podbox?style=flat-square&label=Version&color=orange&cacheSeconds=60";
        match parse_badge_url(url, "img.shields.io") {
            Some(BadgeRef::Dynamic {
                host,
                json_path,
                overrides,
                placeholder,
            }) => {
                assert_eq!(host, "img.shields.io");
                assert_eq!(json_path, "/github/v/tag/bethropolis/podbox.json");
                assert!(!json_path.contains('?'));
                assert_eq!(overrides.label.as_deref(), Some("Version"));
                assert_eq!(overrides.color, Some((0xfe, 0x7d, 0x37)));
                assert_eq!(overrides.style, Some(BadgeStyle::FlatSquare));
                assert_eq!(placeholder.label.as_deref(), Some("Version"));
                assert_eq!(placeholder.message, "…");
                assert_eq!(placeholder.state, BadgeState::Pending);
                assert_eq!(placeholder.color, (0xfe, 0x7d, 0x37));
            }
            other => panic!("expected dynamic, got {other:?}"),
        }
    }

    #[test]
    fn dynamic_placeholder_label_table() {
        let cases = [
            ("/github/v/tag/o/r", "tag"),
            ("/github/v/release/o/r", "release"),
            ("/github/license/o/r", "license"),
            ("/github/actions/workflow/status/o/r/ci.yml", "build"),
            ("/github/stars/o/r", "stars"),
            ("/npm/v/react", "npm"),
            ("/crates/v/tide", "crates.io"),
            ("/pypi/v/requests", "pypi"),
            ("/docker/v/o/img", "docker"),
            ("/twitter/follow/o", "o"),
        ];
        for (path, expected) in cases {
            assert_eq!(placeholder_label_for_path(path), expected, "{path}");
            let url = format!("https://img.shields.io{path}");
            match parse_badge_url(&url, "img.shields.io") {
                Some(BadgeRef::Dynamic { placeholder, .. }) => {
                    assert_eq!(placeholder.label.as_deref(), Some(expected), "{path}");
                }
                other => panic!("{path}: expected dynamic, got {other:?}"),
            }
        }
    }

    #[test]
    fn dynamic_svg_and_json_suffixes() {
        match parse_badge_url(
            "https://img.shields.io/github/v/tag/o/r.svg",
            "img.shields.io",
        ) {
            Some(BadgeRef::Dynamic { json_path, .. }) => {
                assert_eq!(json_path, "/github/v/tag/o/r.json")
            }
            other => panic!("expected dynamic, got {other:?}"),
        }
        match parse_badge_url(
            "https://img.shields.io/github/v/tag/o/r.json",
            "img.shields.io",
        ) {
            Some(BadgeRef::Dynamic { json_path, .. }) => {
                assert_eq!(json_path, "/github/v/tag/o/r.json")
            }
            other => panic!("expected dynamic, got {other:?}"),
        }
    }

    // --- rendering -----------------------------------------------------

    #[test]
    fn render_flat_padded_squares_without_icons() {
        let s = spec(Some("build"), "passing", BRIGHTGREEN);
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), [" build ", " passing "]);
        assert_eq!(segs[0].bg, DEFAULT_LABEL_COLOR);
        assert_eq!(segs[0].fg, (255, 255, 255));
        assert_eq!(segs[1].bg, BRIGHTGREEN);
        assert_eq!(segs[1].fg, (0, 0, 0));
        assert!(!segs[0].bold && !segs[1].bold);
    }

    #[test]
    fn render_flat_powerline_caps_with_file_icons() {
        let s = spec(Some("build"), "passing", BRIGHTGREEN);
        let opts = RenderOptions {
            file_icons: true,
            width_budget: 0,
        };
        let segs = render_badge(&s, &opts);
        assert_eq!(
            texts(&segs),
            [
                format!("{LEFT_CAP} build "),
                format!(" passing {RIGHT_CAP}")
            ]
        );
    }

    #[test]
    fn render_flat_square_and_plastic_are_squared() {
        for style in [BadgeStyle::FlatSquare, BadgeStyle::Plastic] {
            let mut s = spec(Some("build"), "passing", BRIGHTGREEN);
            s.style = style;
            let opts = RenderOptions {
                file_icons: true,
                width_budget: 0,
            };
            let segs = render_badge(&s, &opts);
            assert_eq!(texts(&segs), [" build ", " passing "], "{style:?}");
        }
    }

    #[test]
    fn render_for_the_badge_uppercase_bold_extra_padding() {
        let mut s = spec(Some("build"), "passing", BRIGHTGREEN);
        s.style = BadgeStyle::ForTheBadge;
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), ["  BUILD  ", "  PASSING  "]);
        assert!(segs.iter().all(|x| x.bold));
    }

    #[test]
    fn render_social_bordered_best_effort() {
        let mut s = spec(Some("stars"), "1.2k", BRIGHTGREEN);
        s.style = BadgeStyle::Social;
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), [" stars ", " 1.2k "]);
        assert!(
            segs.iter()
                .all(|x| x.bg == (255, 255, 255) && x.fg == (0x33, 0x33, 0x33))
        );
        assert!(!segs[0].bold && segs[1].bold);
    }

    #[test]
    fn render_logo_glyph_only_with_file_icons_and_known_name() {
        let mut s = spec(Some("build"), "passing", BRIGHTGREEN);
        s.logo = Some("github".to_string());
        let plain = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&plain), [" build ", " passing "]);
        let icons = render_badge(
            &s,
            &RenderOptions {
                file_icons: true,
                width_budget: 0,
            },
        );
        assert_eq!(
            texts(&icons)[0],
            format!("{LEFT_CAP} \u{F09B} build "),
            "github glyph in label segment"
        );
        // Unknown logo dropped silently.
        s.logo = Some("no-such-brand".to_string());
        let dropped = render_badge(
            &s,
            &RenderOptions {
                file_icons: true,
                width_budget: 0,
            },
        );
        assert_eq!(
            texts(&dropped),
            [
                format!("{LEFT_CAP} build "),
                format!(" passing {RIGHT_CAP}")
            ]
        );
    }

    #[test]
    fn render_width_budget_shrinks_then_truncates() {
        let s = spec(Some("build"), "passing", BRIGHTGREEN);
        let opts = |width_budget| RenderOptions {
            file_icons: false,
            width_budget,
        };
        // Full width is 16 (" build "+" passing "); budget 16 keeps it.
        assert_eq!(render_badge(&s, &opts(16)).len(), 2);
        // Budget 10: message-only.
        let segs = render_badge(&s, &opts(10));
        assert_eq!(texts(&segs), [" passing "]);
        assert_eq!(segs[0].bg, BRIGHTGREEN);
        // Budget 6: message-only truncated with ellipsis.
        let segs = render_badge(&s, &opts(6));
        assert_eq!(texts(&segs), [" pas… "]);
        assert_eq!(badge_width(&segs), 6);
        // Degenerate tiny budget still yields the ellipsis segment.
        let segs = render_badge(&s, &opts(1));
        assert_eq!(texts(&segs), [" … "]);
    }

    #[test]
    fn render_message_only_spec() {
        let s = spec(None, "passing", BRIGHTGREEN);
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), [" passing "]);
        let icons = render_badge(
            &s,
            &RenderOptions {
                file_icons: true,
                width_budget: 0,
            },
        );
        assert_eq!(texts(&icons), [format!("{LEFT_CAP} passing {RIGHT_CAP}")]);
    }

    // --- podbox goldens (representative URLs built from plan §0) -------
    //
    // Plan §0 describes the four podbox snippet badges (License and
    // Platform static; Version `/github/v/tag/bethropolis/podbox`
    // dynamic with a verified `.json` example; CI workflow dynamic)
    // but does not spell out the two static URLs verbatim, so the
    // static goldens below are representative shields URLs matching
    // the described forms. Nothing is bundled; tests only.

    #[test]
    fn podbox_golden_urls() {
        let license = static_of("https://img.shields.io/badge/License-MIT-blue");
        let segs = render_badge(&license, &RenderOptions::default());
        assert_eq!(texts(&segs), [" License ", " MIT "]);
        assert_eq!(segs[1].bg, (0x00, 0x7e, 0xc6));

        let platform =
            static_of("https://img.shields.io/badge/Platform-Linux%20%7C%20macOS-lightgrey");
        assert_eq!(platform.label.as_deref(), Some("Platform"));
        assert_eq!(platform.message, "Linux | macOS");
        assert_eq!(platform.color, (0x9f, 0x9f, 0x9f));
        let segs = render_badge(&platform, &RenderOptions::default());
        assert_eq!(texts(&segs), [" Platform ", " Linux | macOS "]);

        match parse_badge_url(
            "https://img.shields.io/github/v/tag/bethropolis/podbox",
            "img.shields.io",
        ) {
            Some(BadgeRef::Dynamic {
                json_path,
                placeholder,
                ..
            }) => {
                assert_eq!(json_path, "/github/v/tag/bethropolis/podbox.json");
                assert_eq!(placeholder.label.as_deref(), Some("tag"));
                let segs = render_badge(&placeholder, &RenderOptions::default());
                assert_eq!(texts(&segs), [" tag ", " … "]);
            }
            other => panic!("expected dynamic version, got {other:?}"),
        }

        match parse_badge_url(
            "https://img.shields.io/github/actions/workflow/status/bethropolis/podbox/.github/workflows/ci.yml",
            "img.shields.io",
        ) {
            Some(BadgeRef::Dynamic {
                json_path,
                placeholder,
                ..
            }) => {
                assert_eq!(
                    json_path,
                    "/github/actions/workflow/status/bethropolis/podbox/.github/workflows/ci.yml.json"
                );
                assert_eq!(placeholder.label.as_deref(), Some("build"));
            }
            other => panic!("expected dynamic CI, got {other:?}"),
        }
    }

    // --- robustness / sanitising ---------------------------------------

    #[test]
    fn malicious_urls_rejected() {
        let huge = format!("https://img.shields.io/badge/{}-x-y", "a".repeat(5000));
        let bad = [
            "",
            "not a url",
            "https://img.shields.io",
            "http://img.shields.io/badge/build-passing-red",
            "//evil.com/badge/build-passing-red",
            "https://evil.com/badge/build-passing-red",
            "https://img.shields.io@evil.com/badge/build-passing-red",
            "https://img.shields.io:8443/badge/build-passing-red",
            "https://img.shields.io\\badge\\build-passing-red",
            "https://img.shields.io/badge/%zz-x-y",
            "https://img.shields.io/badge/%2-x-y",
            "https://img.shields.io/badge/a\u{1B}-b-c",
            "https://img.shields.io/github/v/tag/../../etc/passwd",
            "https://img.shields.io//evil.com/github/v/tag/o/r",
            "https://img.shields.io/badge/",
            "https://img.shields.io/badge",
            "https://img.shields.io/static/v1",
            "javascript:alert(1)",
            huge.as_str(),
        ];
        for url in bad {
            assert!(
                parse_badge_url(url, "img.shields.io").is_none(),
                "must reject {url:?}"
            );
        }
    }

    #[test]
    fn sanitize_strips_ansi_osc_and_controls_and_caps() {
        assert_eq!(sanitize_badge_text("a\u{1B}[31mred\u{1B}[0mb"), "aredb");
        assert_eq!(
            sanitize_badge_text("x\u{1B}]8;;https://evil.example\u{7}link\u{1B}]8;;\u{7}y"),
            "xlinky"
        );
        assert_eq!(sanitize_badge_text("a\u{7}b\tc\nd\u{85}e"), "abcde");
        assert_eq!(sanitize_text("abcdef", 3), "abc");
        let long = "x".repeat(200);
        assert_eq!(sanitize_badge_text(&long).chars().count(), MAX_TEXT_CHARS);
        // Unterminated escape at end of string: dropped, no panic.
        assert_eq!(sanitize_badge_text("ok\u{1B}["), "ok");
        assert_eq!(sanitize_badge_text("ok\u{1B}]unterminated"), "ok");
    }

    #[test]
    fn parsed_text_is_sanitised() {
        // Percent-encoded ESC in the label must not survive parsing.
        let s = static_of("https://img.shields.io/badge/a%1B[31mb-passing-red");
        assert_eq!(s.label.as_deref(), Some("ab"));
    }

    #[test]
    fn style_from_query_names() {
        assert_eq!(BadgeStyle::from_query("flat"), Some(BadgeStyle::Flat));
        assert_eq!(
            BadgeStyle::from_query("FLAT-SQUARE"),
            Some(BadgeStyle::FlatSquare)
        );
        assert_eq!(
            BadgeStyle::from_query("for-the-badge"),
            Some(BadgeStyle::ForTheBadge)
        );
        assert_eq!(BadgeStyle::from_query("social"), Some(BadgeStyle::Social));
        assert_eq!(BadgeStyle::from_query("plastic"), Some(BadgeStyle::Plastic));
        assert_eq!(BadgeStyle::from_query("rounded"), None);
    }

    // --- GitHub workflow badge.svg (Phase C parser) ------------------

    fn github_of(svg: &str) -> BadgeSpec {
        match parse_github_workflow_svg(svg) {
            Some(s) => s,
            other => panic!("expected github badge for {svg:?}, got {other:?}"),
        }
    }

    const GITHUB_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="98" height="20" role="img" aria-label="build: passing"><title>build: passing</title><rect width="37" height="20" fill="#555"/><rect x="37" width="61" height="20" fill="#2cbe4e"/><g fill="#ffffff" font-family="Verdana" font-size="11"><text aria-hidden="true" x="18" y="15" fill="#010101">build</text><text aria-hidden="true" x="67" y="15" fill="#010101">passing</text></g></svg>"##;

    #[test]
    fn github_svg_realistic_fixture_exact_spec_and_render() {
        let s = github_of(GITHUB_SVG);
        assert_eq!(s.label.as_deref(), Some("build"));
        assert_eq!(s.message, "passing");
        assert_eq!(s.label_color, (0x55, 0x55, 0x55));
        assert_eq!(s.color, (0x2c, 0xbe, 0x4e));
        assert_eq!(s.style, BadgeStyle::Flat);
        assert_eq!(s.logo, None);
        assert_eq!(s.logo_color, None);
        assert_eq!(s.link, None);
        assert_eq!(s.alt, "build: passing");
        assert_eq!(s.state, BadgeState::Static);

        // Smoke through the existing renderer: two non-empty
        // segments, message background is the status rect colour.
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), [" build ", " passing "]);
        assert!(segs.iter().all(|seg| !seg.text.trim().is_empty()));
        assert_eq!(segs[1].bg, (0x2c, 0xbe, 0x4e));
    }

    #[test]
    fn github_svg_aria_preferred_over_title_first_colon_splits() {
        // Root aria-label wins over a disagreeing <title>; only the
        // first colon separates name from status.
        let svg = r##"<svg aria-label="ci workflow: passing: again"><title>other: failing</title><rect fill="#555"/><rect fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label.as_deref(), Some("ci workflow"));
        assert_eq!(s.message, "passing: again");
        assert_eq!(s.alt, "ci workflow: passing: again");

        // No root aria-label: the first element carrying one wins.
        let nested = r##"<svg><g aria-label="nested: ok"><rect fill="#555"/><rect fill="#2cbe4e"/></g></svg>"##;
        let s = github_of(nested);
        assert_eq!(s.label.as_deref(), Some("nested"));
        assert_eq!(s.message, "ok");
    }

    #[test]
    fn github_svg_title_only_fallback() {
        let svg = r##"<svg><title>  tests: 42 passing  </title><rect fill="#555"/><rect fill="#dfb317"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label.as_deref(), Some("tests"));
        assert_eq!(s.message, "42 passing");
        assert_eq!(s.color, (0xdf, 0xb3, 0x17));
    }

    #[test]
    fn github_svg_colon_less_text_is_message_only() {
        let svg = r##"<svg aria-label="passing"><rect fill="#555"/><rect fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label, None);
        assert_eq!(s.message, "passing");
        assert_eq!(s.alt, "passing");
        let segs = render_badge(&s, &RenderOptions::default());
        assert_eq!(texts(&segs), [" passing "]);
    }

    #[test]
    fn github_svg_colon_edge_cases() {
        // Empty label part: message-only.
        let s = github_of(r##"<svg aria-label=": passing"/>"##);
        assert_eq!(s.label, None);
        assert_eq!(s.message, "passing");
        // Empty message part: no badge (message is never empty).
        assert!(parse_github_workflow_svg(r##"<svg aria-label="build:"/>"##).is_none());
        assert!(parse_github_workflow_svg(r##"<svg aria-label=":"/>"##).is_none());
    }

    #[test]
    fn github_svg_single_rect_fill_is_message_colour() {
        let svg = r##"<svg aria-label="build: passing"><rect width="98" height="20" fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label_color, DEFAULT_LABEL_COLOR);
        assert_eq!(s.color, (0x2c, 0xbe, 0x4e));

        // A rect without a fill does not consume the slot.
        let svg = r##"<svg aria-label="build: passing"><rect width="98" height="20"/><rect fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.color, (0x2c, 0xbe, 0x4e));
    }

    #[test]
    fn github_svg_missing_rects_and_non_rect_fills_use_defaults() {
        // No rects at all; fills on other elements are ignored.
        let svg = r##"<svg aria-label="build: passing"><g fill="#ff0000"><path fill="#00ff00"/><text>build</text></g></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label_color, DEFAULT_LABEL_COLOR);
        assert_eq!(s.color, DEFAULT_COLOR);
    }

    #[test]
    fn github_svg_named_short_hex_and_rgb_fills() {
        let svg = r##"<svg aria-label="build: passing"><rect fill="brightgreen"/><rect fill="#abc"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label_color, BRIGHTGREEN);
        assert_eq!(s.color, (0xaa, 0xbb, 0xcc));

        let svg = r##"<svg aria-label="build: passing"><rect fill="#555"/><rect fill="rgb(44, 190, 78)"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.color, (44, 190, 78));
    }

    #[test]
    fn github_svg_extra_rects_and_interleaved_non_rect_fills_ignored() {
        // A gradient/overlay rect past the second changes nothing,
        // and a <path> fill between the two segment rects does not
        // shift the positional mapping.
        let svg = r##"<svg aria-label="build: passing"><rect fill="#555"/><path fill="#000000"/><rect fill="#2cbe4e"/><rect fill="url(#g)"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label_color, (0x55, 0x55, 0x55));
        assert_eq!(s.color, (0x2c, 0xbe, 0x4e));
    }

    #[test]
    fn github_svg_entity_decoding() {
        let svg = r##"<svg aria-label="R&amp;D: passing &#40;100%&#41;"><title>ignored: x</title><rect fill="#555"/><rect fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label.as_deref(), Some("R&D"));
        assert_eq!(s.message, "passing (100%)");
        assert_eq!(s.alt, "R&D: passing (100%)");

        // Entities in <title> text decode too (hex form included).
        let svg = r##"<svg><title>salt &amp; vinegar: &#x41;+</title></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label.as_deref(), Some("salt & vinegar"));
        assert_eq!(s.message, "A+");

        // &quot; inside a single-quoted attribute is data, not the
        // delimiter: the value survives to be decoded.
        let svg = r##"<svg aria-label='say &quot;hi&quot;: ok'></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label.as_deref(), Some(r#"say "hi""#));
        assert_eq!(s.message, "ok");
    }

    #[test]
    fn github_svg_hostile_inputs_never_panic() {
        assert!(parse_github_workflow_svg("").is_none());
        assert!(parse_github_workflow_svg("not svg at all").is_none());
        assert!(parse_github_workflow_svg("<svg></svg>").is_none());
        // Tag never closed (EOF before `>`): attributes discarded.
        assert!(parse_github_workflow_svg(r##"<svg aria-label="build: passing""##).is_none());
        // Unclosed <title> yields no text.
        assert!(parse_github_workflow_svg("<svg><title>build: passing</svg>").is_none());
        // Deeply tagged garbage without badge text.
        let garbage = format!("{}<svg></svg>", "<div><span>".repeat(2000));
        assert!(parse_github_workflow_svg(&garbage).is_none());
        // Over the 64 KiB cap even though the prefix is a valid badge.
        let huge = format!("<!--{}-->", "x".repeat(100 * 1024));
        let oversize = format!("<svg aria-label=\"build: passing\">{huge}</svg>");
        assert!(oversize.len() > MAX_SVG_LEN);
        assert!(parse_github_workflow_svg(&oversize).is_none());
    }

    #[test]
    fn github_svg_control_chars_sanitised_and_bad_fills_default() {
        // Raw escape sequences in the status must not reach a terminal.
        let svg = "<svg aria-label=\"build: pass\u{1B}[31ming\u{1B}[0m\"><rect fill=\"#555\"/><rect fill=\"#2cbe4e\"/></svg>";
        let s = github_of(svg);
        assert_eq!(s.message, "passing");

        // fill="url(#…)" occupies its positional slot and falls back
        // to that segment's default instead of crashing or shifting.
        let svg = r##"<svg aria-label="build: passing"><rect fill="url(#g)"/><rect fill="#2cbe4e"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.label_color, DEFAULT_LABEL_COLOR);
        assert_eq!(s.color, (0x2c, 0xbe, 0x4e));

        let svg =
            r##"<svg aria-label="build: passing"><rect fill="#555"/><rect fill="url(#g)"/></svg>"##;
        let s = github_of(svg);
        assert_eq!(s.color, DEFAULT_COLOR);
    }

    #[test]
    fn github_workflow_badge_url_recognised_as_dynamic_svg() {
        let url = "https://github.com/bethropolis/podbox/actions/workflows/ci.yml/badge.svg";
        match parse_badge_url(url, "img.shields.io") {
            Some(BadgeRef::Dynamic {
                host,
                json_path,
                overrides,
                placeholder,
            }) => {
                assert_eq!(host, "github.com");
                assert_eq!(
                    json_path,
                    "/bethropolis/podbox/actions/workflows/ci.yml/badge.svg"
                );
                assert_eq!(placeholder.label.as_deref(), Some("build"));
                assert_eq!(placeholder.message, "…");
                assert_eq!(placeholder.state, BadgeState::Pending);
                assert_eq!(overrides.label, None);
            }
            other => panic!("expected dynamic github badge, got {other:?}"),
        }

        // Minimal 3-segment form, with query overrides honoured.
        let url = "https://github.com/o/r/badge.svg?label=ci&color=red";
        match parse_badge_url(url, "img.shields.io") {
            Some(BadgeRef::Dynamic {
                placeholder,
                overrides,
                ..
            }) => {
                assert_eq!(overrides.label.as_deref(), Some("ci"));
                assert_eq!(placeholder.label.as_deref(), Some("ci"));
                assert_eq!(placeholder.color, (0xe0, 0x5d, 0x44));
            }
            other => panic!("expected dynamic github badge, got {other:?}"),
        }

        // Too few segments, non-badge.svg tail, percent and traversal
        // shapes, and a non-workflow github path are not badges here.
        for bad in [
            "https://github.com/badge.svg",
            "https://github.com/o/badge.svg",
            "https://github.com/o/r/actions/workflows/ci.yml/badge.png",
            "https://github.com/o%2Fr/badge.svg",
            "https://github.com/o/r/README.md",
        ] {
            assert_eq!(
                parse_badge_url(bad, "img.shields.io"),
                None,
                "{bad:?} must not be a github workflow badge"
            );
        }
    }
}
