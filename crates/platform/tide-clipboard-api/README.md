# tide-clipboard-api

Clipboard contract: the `Clipboard` trait (`get_text`/`set_text`) and the
Tide-owned `ClipboardError` (`Unavailable`/`ContentNotAvailable`/`Failed`).
No backend types leak into this API.
