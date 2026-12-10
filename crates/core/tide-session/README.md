# tide-session

Open-document / session state model: a pure value type (`Session`)
tracking the set of open paths in first-opened order, the
most-recently-used order, and the active path, plus per-document view
state (`DocumentViewState`). The `store` module persists it as
`session.toml` (`load_session` / `save_session`) under the config
directory.
