# tide-plugin-host

Pure-logic, host-side capability enforcement. `PluginHost` holds the grant table
(host/user-owned; plugins cannot mutate it) and allows an operation iff the
manifest **requests** the capability and the host has **granted** it:

- `authorize(&manifest)` — validate manifest; every requested capability granted.
- `check_capability(&manifest, capability)` — per-operation check.
- `check_command(&manifest, &command)` — additionally enforces a command's
  declared `required_capability`.
- `grant` / `grant_many` / `revoke` / `revoke_all` / `is_granted` /
  `granted_capabilities` / `ungranted_requests`. Note `granted_capabilities`
  now returns `Option<&BTreeSet<Capability>>` (borrowed; `None` = no grant
  entry) instead of an owned set.

`PluginHost` also carries an in-process registry: `register` validates and
authorizes a plugin's manifest and contributions, `plugin_ids()` / `plugin(id)`
list and look up registrations (formerly `registered_ids` /
`registered_plugin`), `resolve_command(plugin, command_id)` returns the stored
contribution while re-checking its required capability at lookup time (so
revocation takes effect immediately; formerly `dispatch_command` — resolving
runs no plugin code), and `ensure_subscribed(plugin, event)` replaces
`check_event_subscription`, with `subscribers(event)` listing subscribers.
No plugin code is executed — there is no runtime, loader, or I/O; when one is
chosen, every privileged operation must route through these checks. See
`docs/architecture/plugin-contract.md`.
