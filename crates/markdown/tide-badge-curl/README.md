# tide-badge-curl

`BadgeFetcher` implementation via the system `curl` binary
(markdown-layer provider adapter for the dynamic-badge JSON
endpoint). Argv only, never a shell:
`curl --silent --show-error --fail --max-redirs 0 --proto =https
--max-time <secs> --max-filesize 65536 --header "Accept:
application/json" -- https://<host><json_path>`.

Before spawning anything, the host must be on the configured
allow-list and the path must match `[A-Za-z0-9/_.-]`, start with
`/`, and end in `.json` (query stripped, no `..` segments);
redirects are failures by design. Missing `curl` yields
`Failed("curl not found")`. Response bodies are capped at 64 KiB
pre-parse, parsed with serde (`label`/`message`/optional `color`,
unknown fields ignored), and label/message are sanitised
(ANSI/OSC/control stripped, ≤64 chars) with colours resolved
through the shields table in `tide-badge`.

Policy (modes, allow-list defaults, caching, worker threads) is
the app layer's job, not this crate's.
