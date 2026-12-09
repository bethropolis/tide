# tide-plugin-host

Pure-logic, host-side capability enforcement. `PluginHost` holds the grant table
(host/user-owned; plugins cannot mutate it) and allows an operation iff the
manifest **requests** the capability and the host has **granted** it:

- `authorize(&manifest)` — validate manifest; every requested capability granted.
- `check_capability(&manifest, capability)` — per-operation check.
- `check_command(&manifest, &command)` — additionally enforces a command's
  declared `required_capability`.
- `grant` / `grant_many` / `revoke` / `revoke_all` / `is_granted` /
  `granted_capabilities` / `ungranted_requests`.

No runtime or dispatch exists yet; when one is chosen, every privileged
operation must route through these checks.
