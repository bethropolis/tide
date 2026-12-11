# tide-image

Local-file image probing/decoding behind Tide-owned types (`probe_dimensions`,
`load_scaled` → RGBA8): no remote fetch, `image`-crate types never leak through the API.
Limits: files over 32 MiB (`MAX_FILE_BYTES`) or images over 24 MP (`MAX_PIXELS`, checked before
decode in `load_scaled`) are `TooLarge`; corrupt/truncated data is `Unsupported`, missing files `Io`.
