# tide-clipboard-api

Clipboard contract: the `Clipboard` trait (`get_text`/`set_text`/`clear`) and the
Tide-owned `ClipboardError` (`Unavailable`/`ContentNotAvailable`/`Failed`, with
`unavailable()`/`failed()`, `message()`, and `is_unavailable()`/
`is_content_not_available()`/`is_failed()` helpers). No backend types leak into
this API.

`probe()` (replacing the old `is_available() -> Result<bool, _>`, whose `bool`
could never be `false` in `Ok`) returns `Ok(())` when a backend exists and is
readable — including when the clipboard is merely empty
(`ContentNotAvailable` is not an error here). The trait default implements this
via `get_text()` and propagates `Unavailable`/`Failed` unchanged;
`MemoryClipboard` overrides it to always succeed, since in-memory storage has
no display server to miss. Callers probing at startup typically treat any
`Err` as "fall back to `MemoryClipboard`".
