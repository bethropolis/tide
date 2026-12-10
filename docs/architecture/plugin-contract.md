# Plugin contract (runtime deferred)

Status: contracts and host registry implemented in `tide-plugin-api` and
`tide-plugin-host`; no plugin runtime exists (see
[ADR 0005](adr/0005-plugin-runtime-deferred.md)).

## Scope

This page describes only in-process, typed contracts: plugin identity,
manifests, the capability vocabulary, declarative contributions, and the
host-side registry that resolves and capability-checks them. There is **no
plugin execution, loading, discovery, or I/O** — no scripting runtime
(Lua/Luau/WASM or another), no code runs when a plugin is registered or a
command is dispatched, and no Rust-internal or Ratatui widget types appear
in the API. `dispatch_command` returns the stored `CommandContribution`;
it does not invoke plugin code. Event names and key chords are contract
strings: there is no event runtime and no host keymap layer yet.

A manifest is a declaration of intent, not a security boundary. A plugin
may write any capabilities into its manifest; only the host decides what is
granted, and it must re-check every operation against its own grants.

## Identity (`tide-plugin-api`)

- `PluginId` — validated stable id (e.g. `com.example.word-count`).
  `PluginId::new`/`FromStr` reject empty or whitespace-only ids
  (`PluginApiError::EmptyPluginId`) and any character outside
  `[A-Za-z0-9._-]` (`InvalidPluginId { value }`). Serde deserialization is
  transparent and bypasses validation, so deserialized ids must be
  re-checked with `validate()`; the host does this via
  `PluginManifest::validate()`.
- `PluginVersion` — opaque non-empty string; Tide does no semver parsing.
  Empty/whitespace is `EmptyPluginVersion`.
- `PluginIdentity { id, name, version }` — `validate()` reports the first
  problem in id → name → version order (`EmptyPluginName` for a blank name).

## Capabilities and grant semantics

`Capability` (serde/`as_str` snake_case names, `Capability::ALL` in this
order) is the complete vocabulary — 8 variants:

| Variant | Name | Meaning |
|---|---|---|
| `ReadBuffer` | `read_buffer` | Read contents of open buffers |
| `WriteBuffer` | `write_buffer` | Modify open buffers |
| `ReadWorkspace` | `read_workspace` | Read files inside the workspace |
| `WriteWorkspace` | `write_workspace` | Write files inside the workspace |
| `ClipboardRead` | `clipboard_read` | Read the system clipboard |
| `ClipboardWrite` | `clipboard_write` | Write to the system clipboard |
| `RunCommand` | `run_command` | Run an external command |
| `ShowNotification` | `show_notification` | Show a user-visible notification |

Adding a variant is a contract change requiring host enforcement and
integrator sign-off (per the source doc comment), not just a manifest entry.

`PluginManifest { identity, requested_capabilities }` holds what a plugin
*requests* (`PluginManifest::new` requests nothing; `with_capability`
dedupes; a hand-built manifest may contain duplicates, which host checks
treat as a set). `PluginManifest::validate()` checks identity only — it
does not check grants.

The host rule, applied uniformly by `tide-plugin-host::PluginHost`, is
**requested ∧ granted**: an operation requiring capability `C` for plugin
`P` is allowed iff (a) `P`'s manifest requests `C` **and** (b) the host has
granted `C` to `P`.

- (a) alone → denied (`CapabilityNotGranted`): the manifest is not trusted.
- (b) alone → denied (`CapabilityNotRequested`): least privilege; an
  unrequested capability is never granted silently. When neither holds,
  the denial reported is `CapabilityNotRequested` (checked first).
- `PluginHost::new()`/`Default` is deny-all: no grants, so every plugin
  starts denied. `tide-bootstrap::plugin_host()` returns such a host;
  nothing in `tide-app` or `tide-cli` calls it.
- Grants are host-side only (`grant`, `grant_many`, `revoke`, `revoke_all`,
  `is_granted`, `granted_capabilities`); plugins cannot mutate the table.
  `authorize(manifest)` validates the manifest and requires every requested
  capability to be granted (`MissingCapabilities` lists all missing,
  sorted/deduped); a valid manifest requesting nothing always authorizes.

## Contributions

`PluginContributions { commands, keymaps, event_subscriptions }` (all
default empty) is the declarative surface a plugin ships:

- `CommandContribution { id, title, description, required_capability }` —
  `new(id, title)` requires no capability; `requiring_capability(C)` sets
  the optional required capability (`None` = no grant needed, manifest
  still validated). `validate()` rejects blank id/title
  (`EmptyCommandId` / `EmptyCommandTitle`).
- `KeymapContribution { key, command }` — `key` is an opaque chord string
  (e.g. `ctrl+k`); `command` is a command id. `validate()` rejects blank
  key/target (`EmptyKeymapKey` / `EmptyKeymapCommand`).
- `EventKind` — `BufferOpened`/`BufferModified`/`BufferSaved`/`BufferClosed`
  (`buffer_*` snake_case, `EventKind::ALL`), carried by
  `EventSubscription { event }`. These are contract names only.

`PluginContributions::validate()` validates every command and keymap and
rejects duplicate command ids (`DuplicateCommandId`) and duplicate keymap
chords (`DuplicateKeymapKey`), returning the first error.
`validate_references()` additionally requires each keymap target to be a
contributed command (`KeymapForUnknownCommand`); it is separate from
`validate()` at the API level because a keymap may legitimately target a
built-in Tide command — but `PluginHost::register` enforces it (below).
Helpers: `command(id)`, `subscribes_to(event)`, `commands_requiring(cap)`,
and `required_capabilities()` (sorted/deduped).

Unknown `Capability`/`EventKind` strings fail parsing with
`UnknownCapability` / `UnknownEventKind`; names are exact (case- and
whitespace-sensitive).

## Host registry (`tide-plugin-host`)

`PluginHost` keeps a grant table and an in-process registry of
`RegisteredPlugin { manifest, contributions }` (accessors `manifest()`,
`contributions()`, `id()`).

- `register(manifest, contributions)` — host decision, fully re-checked:
  `AlreadyRegistered` if the id is registered (original kept, never
  replaced); then `authorize`, `contributions.validate()`,
  `validate_references()`, and `check_command` for every command (each
  command's required capability must be requested ∧ granted). Nothing is
  stored on failure.
- `unregister(plugin_id) -> bool` — removes the registration only; grants
  are untouched (`revoke_all` handles those). `is_registered`,
  `registered_ids` (sorted), and `registered_plugin` query the registry.
- `dispatch_command(plugin_id, command_id) -> &CommandContribution` —
  resolves the contributed command and **re-checks its required capability
  at dispatch time** via `check_command`, so a grant revoked after
  registration takes effect immediately; capability-free commands still
  dispatch. Errors: `PluginNotRegistered`, `CommandNotFound`, or a
  capability denial. No plugin code runs.
- `subscribers(event) -> Vec<PluginId>` (sorted by id) and
  `check_event_subscription(plugin_id, event)` (`PluginNotRegistered` /
  `EventNotSubscribed`). Event subscription checks are unaffected by
  grants.

## Error taxonomy

- `PluginApiError` (`tide-plugin-api`) — contract validation:
  `EmptyPluginId`, `InvalidPluginId { value }`, `EmptyPluginName`,
  `EmptyPluginVersion`, `EmptyCommandId`, `EmptyCommandTitle`,
  `EmptyKeymapKey`, `EmptyKeymapCommand`, `UnknownCapability { value }`,
  `UnknownEventKind { value }`, `DuplicateCommandId { value }`,
  `DuplicateKeymapKey { value }`, `KeymapForUnknownCommand { value }`.
- `CapabilityError` (`tide-plugin-host`) — host denials:
  `InvalidManifest(PluginApiError)` (via `#[from]`),
  `InvalidContribution(PluginApiError)`,
  `CapabilityNotGranted { plugin, capability }`,
  `CapabilityNotRequested { plugin, capability }`,
  `MissingCapabilities { plugin, missing }`,
  `AlreadyRegistered { plugin }`, `PluginNotRegistered { plugin }`,
  `CommandNotFound { plugin, command }`, `EventNotSubscribed { plugin, event }`.

## Limits and deferrals

No loader, discovery, sandbox, IPC, or hot-reload exists; selecting a
runtime is deferred ([ADR 0005](adr/0005-plugin-runtime-deferred.md)).
When a runtime is chosen, the host wrapper must route every privileged
operation through these checks — the registry and grant checks here are
the enforcement boundary that runtime would build on.
