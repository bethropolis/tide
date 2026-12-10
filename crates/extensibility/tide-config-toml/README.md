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

Errors are one taxonomy, `ConfigTomlError`: `Io { path, source }`,
`Parse { path: Option<PathBuf>, source }` (`None` for in-memory strings),
`ExistingDocumentParse { source }` (render-only), `Invalid(ConfigError)`, and the
defensive `ValueOutOfRange { field, value }`. Inspect via `path()`, `is_invalid()`,
and `is_parse()`. The CLI load path (`load`, missing file = defaults) is unchanged.

Limitations: writes are plain truncating writes (no atomic rename, no lock);
parent directory of `path` must exist. Unknown keys survive saves but are not
visible through the typed `Config` model.
