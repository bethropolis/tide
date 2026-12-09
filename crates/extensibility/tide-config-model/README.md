# tide-config-model

Typed, provider-independent Tide configuration: `Config { editor, theme, log_level }`
and `EditorConfig { tab_width, scroll_off }`, with serde derives, `Default` impls
(tab_width 4, scroll_off 3, theme `"default"`, log_level `"info"`), and validation.

Validation policy: invalid values are **errors, never clamped/reset** — `tab_width`
must be `1..=64`, theme and log level must be non-empty. Persistence (TOML) lives in
`tide-config-toml`.
