# tide-config-toml

TOML persistence for `tide_config_model::Config`.

- `load(path)` — missing file yields defaults (not an error); partial files merge
  over defaults; loaded config is validated and invalid values are an error.
- `load_from_str(text)` — same, from a string.
- `save(path, &config)` / `render(&config, existing)` — writes only the known keys
  via `toml_edit`, preserving unknown keys and comments already in the file. An
  existing file that does not parse is an error and is left untouched.

Limitations: writes are plain truncating writes (no atomic rename, no lock);
parent directory of `path` must exist. Unknown keys survive saves but are not
visible through the typed `Config` model.
