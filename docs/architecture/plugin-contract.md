# Plugin contract (runtime deferred)

Define plugin identity, manifests, permissions, commands, keymaps, events, notifications,
workspace access and declarative UI contributions before choosing a runtime. Do not expose
Rust internals or Ratatui widget types. The host enforces capabilities; a manifest alone is not
a security boundary. Lua/Luau/WASM choice is deferred.
