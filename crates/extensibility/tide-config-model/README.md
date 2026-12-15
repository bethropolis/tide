# tide-config-model

Typed, provider-independent Tide configuration: `Config { editor, badges, theme, log_level, terminal }`
and `EditorConfig { tab_width, scroll_off, file_icons, copy_on_select, image_mode, svg_background, max_markdown_bytes }`, with serde derives,
`Default` impls (tab_width 4, scroll_off 3, file_icons `true`, copy_on_select `true`, image_mode `"auto"`, svg_background `"theme"`, max_markdown_bytes 16 MiB, theme `"default"`,
log_level `"info"`, terminal all `None`), and validation.

`file_icons` (`editor.file_icons`, default **true** via `DEFAULT_FILE_ICONS`, so
documents without the key parse as `true`) controls the Nerd Font file/folder icons
in the explorer sidebar and the palette. It requires a Nerd Font as the terminal
font (e.g. an OpenMonoNerd bundle); set `[editor] file_icons = false` on terminals
without one to avoid tofu placeholders.

`copy_on_select` (`editor.copy_on_select`, default **true** via
`DEFAULT_COPY_ON_SELECT`, so documents without the key parse as `true`)
makes finishing a mouse selection copy it automatically ("highlight =
copy"); set `[editor] copy_on_select = false` to require an explicit
`Ctrl+C`/`y`. Like `file_icons`, it needs no validation.

`image_mode` (`editor.image_mode`, default `"auto"` via `DEFAULT_IMAGE_MODE`) selects
image rendering: `"auto"`, `"halfblock"`, or `"card"`; unknown values are treated as
`"auto"` by consumers. `[terminal]` (`TerminalConfig`) holds optional capability
overrides — `kitty_graphics`, `sixel`, `osc8`, `kitty_keyboard`, each `Option<bool>`
with `None` = no override/auto-detect — so documents without the section or keys load
as all-`None`.

`svg_background` (`editor.svg_background`, default `"theme"` via `DEFAULT_SVG_BACKGROUND`) is a
free `String` like `image_mode`, but validated: `"theme"`/`"white"`/`"black"` (case-insensitive,
whitespace-trimmed) or `"#rrggbb"` (exactly six hex digits); anything else is a
`ConfigError::InvalidSvgBackground` (`field()` = `"editor.svg_background"`). `"theme"` preserves
SVG alpha (terminal background shows through); other values are baked in opaque by the rasterizer.

`[badges]` (`BadgesConfig`; defaults via `DEFAULT_BADGES_MODE`/`DEFAULT_BADGES_ENDPOINT`/`DEFAULT_BADGES_CACHE_TTL_SECS`):
`mode` is `"strict"` (default) or `"off"` (case-insensitive; anything else is
`ConfigError::InvalidBadgesMode`); `endpoint` must be an `https://<host>` URL
(`http://` is always rejected — `InvalidBadgesEndpoint`), only its host is used for
fetch routing; `allow_hosts` entries must be bare hostnames
(`InvalidBadgesAllowHost`); `cache_ttl_secs` defaults to 3600 (`0` = always stale).

`max_markdown_bytes` (`editor.max_markdown_bytes`, default 16 MiB = 16,777,216 bytes
via `DEFAULT_MAX_MARKDOWN_BYTES`) caps the Markdown files given Markdown semantics:
a larger `.md` file opens as plain, read-only source. `0` is invalid (there is no
"no limit" sentinel; use a large value instead).

Validation policy: invalid values are **errors, never clamped/reset** — `tab_width`
must be `1..=64`, `max_markdown_bytes` must be at least 1, theme and log level must be non-empty,
and `svg_background` must be an accepted value (above). `file_icons`/`copy_on_select`/`image_mode` and
the terminal overrides need no validation (unknown image modes fall back to `"auto"`
in consumers). Use `validate()` for the first problem, `problems()` for
all of them, and `ConfigError::field()` for the stable dotted field name.
Persistence (TOML) lives in `tide-config-toml`.

Layered merging uses the partial overlays `ConfigOverlay` / `EditorConfigOverlay`
(`None` = unset; `image_mode`/`svg_background` are mirrored there as `Option<String>`). Their
`apply_to(base)` is **fallible**: `Result<_, ConfigError>` — it validates the
overlay's set fields and the merged result (an invalid base with an empty overlay
also errors), instead of silently manufacturing an invalid config. `validate()`/`problems()`
on an overlay check only the fields that are set; `is_empty()` reports a no-op overlay.
`ConfigOverlay::apply_to` merges `[terminal]` overrides field-wise
(`TerminalConfig::merged_over`): a capability set in the overlay replaces the base's
value, an unset one keeps it.
