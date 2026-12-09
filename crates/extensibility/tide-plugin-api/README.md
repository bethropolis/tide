# tide-plugin-api

Runtime-independent plugin contracts (types only — no scripting runtime yet):
`PluginId`, `PluginVersion`, `PluginIdentity`, `PluginManifest` (identity +
requested capabilities), the `Capability` enum (ReadBuffer, WriteBuffer,
ReadWorkspace, WriteWorkspace, ClipboardRead, ClipboardWrite, RunCommand,
ShowNotification), `CommandContribution`, `KeymapContribution`,
`EventKind`/`EventSubscription`, and `PluginContributions`.

A manifest is a declaration of intent, not a security boundary. Enforcement is
the host's job: see `tide-plugin-host`.
