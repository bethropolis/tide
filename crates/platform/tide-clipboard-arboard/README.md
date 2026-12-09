# tide-clipboard-arboard

`arboard`-backed implementation of `tide-clipboard-api`. `ArboardClipboard::new()`
probes the platform clipboard up front and fails with
`ClipboardError::Unavailable` when none exists (e.g. headless hosts); the
backend handle is kept alive for the adapter's lifetime.
