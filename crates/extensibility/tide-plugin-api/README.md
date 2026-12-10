# tide-plugin-api

Runtime-independent plugin contracts (types only — no scripting runtime yet):
`PluginId`, `PluginVersion`, `PluginIdentity`, `PluginManifest` (identity +
requested capabilities), the `Capability` enum (ReadBuffer, WriteBuffer,
ReadWorkspace, WriteWorkspace, ClipboardRead, ClipboardWrite, RunCommand,
ShowNotification), `CommandContribution`, `KeymapContribution`,
`EventKind`/`EventSubscription`, and `PluginContributions`.

A manifest is a declaration of intent, not a security boundary. Enforcement is
the host's job: see `tide-plugin-host`.

Validation mirrors the error-taxonomy style used across Tide:
`PluginApiError::field()` gives the stable field name, and `validate()` (first
problem) / `problems()` (all problems) are available on identities,
contributions, and individual command/keymap contributions.
`PluginContributions::validate_references()` additionally checks that keymaps
target contributed commands; `required_capabilities()` /
`commands_requiring(cap)` summarise command capability needs.
