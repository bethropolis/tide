# tide-config-toml

TOML persistence for `tide_config_model::Config`.

- `load(path)` — missing file yields defaults (not an error); partial files merge
  over defaults; loaded config is validated and invalid values are an error.
- `load_str(text)` — same, from a string (formerly `load_from_str`).
- `load_merged_over(path, &base)` / `load_str_merged_over(text, &base)` — parse a
  `ConfigOverlay` and merge it over `base` (missing file yields `base`); merging
  goes through the now-fallible `ConfigOverlay::apply_to`, so invalid overlay or
  merged values are `ConfigTomlError::Invalid`, never silently accepted.
- `save(path, &config)` / `render(&config, existing)` — writes only the known keys
  via `toml_edit`, preserving unknown keys and comments already in the file. An
  existing file that does not parse is an error and is left untouched.

`[editor] file_icons` (default **true**, so files without the key parse as `true`)
controls the Nerd Font file/folder icons in the explorer sidebar and the palette.
It requires a Nerd Font as the terminal font (e.g. an OpenMonoNerd bundle); set
`file_icons = false` on terminals without one to avoid tofu placeholders.
`render`/`save` write the key like the other known keys, and the overlay loaders
treat an absent key as "keep the base value".

`[editor] image_mode` (default `"auto"` via `DEFAULT_IMAGE_MODE`; recognised
`auto`/`halfblock`/`card`, unknown values treated as `auto` by consumers) is always
written by `render`/`save` — the one deliberate change to default render output —
and merged by the overlay loaders like the other editor keys. `[terminal]` keys
(`kitty_graphics`, `sixel`, `osc8`, `kitty_keyboard`, each an optional `bool`
override, `None` = no override) load from `[terminal]` in `load`/`load_str` and are
written by `render`/`save` only when `Some`. Old files without either key load the
defaults. There is no terminal overlay layer yet, so the merged-over loaders ignore
`[terminal]` keys in an overlay document and keep the base terminal value.

Errors are one taxonomy, `ConfigTomlError`: `Io { path, source }`,
`Parse { path: Option<PathBuf>, source }` (`None` for in-memory strings),
`ExistingDocumentParse { source }` (render-only), `Invalid(ConfigError)`, and the
defensive `ValueOutOfRange { field, value }`. Inspect via `path()`, `is_invalid()`,
and `is_parse()`. The CLI layers the per-user file (`load`, missing
file = defaults) under an optional `--config` overlay
(`load_merged_over`); see `tide-cli::layered_config`.

Limitations: writes are atomic-ish (temporary sibling file in the same
directory, renamed over the target — the same pattern `tide-session` and
`tide-workspace` use), but there is no lock, so concurrent saves are
last-writer-wins; parent directory of `path` must exist (unlike the
session/workspace stores, `save` does not create it). Unknown keys survive
saves but are not visible through the typed `Config` model. A symlinked
`path` is written through to its target (the link is preserved) and an
existing file's Unix permissions are carried over to the replacement;
other hard links to the old file are not updated (the rename replaces
the directory entry, as with any atomic-write-by-rename).
