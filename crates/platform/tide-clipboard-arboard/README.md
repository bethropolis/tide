# tide-clipboard-arboard

`arboard`-backed implementation of `tide-clipboard-api`. `ArboardClipboard::new()`
is the probe: it constructs the platform backend up front and fails when none
is usable (e.g. headless hosts: `ClipboardNotSupported` maps to
`ClipboardError::Unavailable`; other construction failures, such as a locked/
occupied clipboard, map to `ClipboardError::Failed`). There is no separate
static `probe()`/`is_available()` anymore — once an instance exists, the
trait's `Clipboard::probe` (via `get_text`) is the probe.

Startup fallback therefore keys off construction: `tide-bootstrap` uses
`choose_clipboard(ArboardClipboard::new().is_ok())`, so any construction error
(headless *or* locked at startup) degrades to `MemoryClipboard`, and a second
`new()` failure after a successful probe also falls back. The backend handle
is kept alive for the adapter's lifetime; `arboard` types never escape.
