# tide-config-model

Typed, provider-independent Tide configuration: `Config { editor, theme, log_level }`
and `EditorConfig { tab_width, scroll_off }`, with serde derives, `Default` impls
(tab_width 4, scroll_off 3, theme `"default"`, log_level `"info"`), and validation.

Validation policy: invalid values are **errors, never clamped/reset** — `tab_width`
must be `1..=64`, theme and log level must be non-empty. Use `validate()` for the
first problem, `problems()` for all of them, and `ConfigError::field()` for the
stable dotted field name. Persistence (TOML) lives in `tide-config-toml`.

Layered merging uses the partial overlays `ConfigOverlay` / `EditorConfigOverlay`
(`None` = unset). Their `apply_to(base)` is now **fallible**:
`Result<_, ConfigError>` — it validates the overlay's set fields and the merged
result (an invalid base with an empty overlay also errors), instead of silently
manufacturing an invalid config. `validate()`/`problems()` on an overlay check
only the fields that are set; `is_empty()` reports a no-op overlay.
