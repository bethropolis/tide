# tide-config-model

Typed, provider-independent Tide configuration: `Config { editor, theme, log_level }`
and `EditorConfig { tab_width, scroll_off, file_icons }`, with serde derives,
`Default` impls (tab_width 4, scroll_off 3, file_icons `true`, theme `"default"`,
log_level `"info"`), and validation.

`file_icons` (`editor.file_icons`, default **true** via `DEFAULT_FILE_ICONS`, so
documents without the key parse as `true`) controls the Nerd Font file/folder icons
in the explorer sidebar and the palette. It requires a Nerd Font as the terminal
font (e.g. an OpenMonoNerd bundle); set `[editor] file_icons = false` on terminals
without one to avoid tofu placeholders.

Validation policy: invalid values are **errors, never clamped/reset** — `tab_width`
must be `1..=64`, theme and log level must be non-empty. `file_icons` is a `bool`
and needs no validation. Use `validate()` for the first problem, `problems()` for
all of them, and `ConfigError::field()` for the stable dotted field name.
Persistence (TOML) lives in `tide-config-toml`.

Layered merging uses the partial overlays `ConfigOverlay` / `EditorConfigOverlay`
(`None` = unset). Their `apply_to(base)` is now **fallible**:
`Result<_, ConfigError>` — it validates the overlay's set fields and the merged
result (an invalid base with an empty overlay also errors), instead of silently
manufacturing an invalid config. `validate()`/`problems()` on an overlay check
only the fields that are set; `is_empty()` reports a no-op overlay.
