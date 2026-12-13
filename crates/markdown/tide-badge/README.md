# tide-badge

Pure shields.io badge domain crate (markdown layer): `BadgeSpec` /
`BadgeRef::{Static, Dynamic}` types, `parse_badge_url` for the
shields grammar (`/badge/<label>-<message>-<color>` with
`--`/`__`/`_` escapes, `/static/v1?…`, query overrides) and the
badgen.net simple form, the shields named-colour table plus hex,
WCAG auto-contrast, and `render_badge` producing coloured
`BadgeSegment`s (flat/flat-square/plastic/for-the-badge/social;
powerline pill caps and logo glyphs only with `file_icons`; width
budget shrinks label → truncates message with `…`).
`parse_github_workflow_svg` extracts a `BadgeSpec` from an already
fetched GitHub workflow `badge.svg` body (≤64 KiB): `aria-label`/
`<title>` "name: status" text (XML entities decoded, sanitised) plus
the first two `<rect fill>` colours, positionally. Fetching/policy
is the caller's job (Phase B); the SVG is never rasterized.

Colours are `tide_theme::Rgb` re-exported — no local colour type.
There is no I/O, no process spawning, and no serde here: dynamic
data arrives via `tide-badge-api` results applied by the app layer.
All parsing is total: malformed/hostile URLs yield `None`, and
label/message text is sanitised (ANSI/OSC/control stripped,
≤64 chars) before it can reach a terminal.
