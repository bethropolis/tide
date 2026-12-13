# tide-image

Local-file image probing/decoding behind Tide-owned types (`probe_dimensions`,
`load_scaled` → RGBA8): no remote fetch, `image`-crate types never leak through the API.
Remote images are never fetched, full stop — including this crate's
SVG rasterizer, which only ever reads local files and `data:` URIs.
(The one allow-listed network exception in Tide is dynamic *badges*:
small JSON/SVG *text* fetched via `curl` by `tide-badge-curl` under
the `[badges]` strict policy and parsed to text pills by
`tide-badge` — never rasterized here.)
Limits: files over 32 MiB (`MAX_FILE_BYTES`) or images over 24 MP (`MAX_PIXELS`, checked before
decode in `load_scaled`) are `TooLarge`; corrupt/truncated data is `Unsupported`, missing files `Io`.

Returned pixels are straight-alpha RGBA with alpha preserved in every path — except SVG decoded
through `load_scaled_with_background`/`load_scaled_bytes_with_background` with an
`SvgBackground::Opaque(rgb)`, which composites SVG pixels source-over that colour (opaque output).
Raster inputs are never affected by the background. `SvgBackground::parse` accepts `"theme"`
(preserve alpha), `"white"`, `"black"`, and `"#rrggbb"`; `load_scaled`/`load_scaled_bytes` delegate
with `SvgBackground::Theme`.

## In-memory decoding (`load_scaled_bytes`)

`load_scaled_bytes(bytes, hint, max_w, max_h)` mirrors `load_scaled` without touching the
filesystem (for `data:`-URI image destinations). `hint` is an extension or media type
(case-insensitive, e.g. `"svg"`, `"image/svg+xml"`, `"png"`); when it does not identify SVG,
the bytes are sniffed (gzip magic ⇒ SVGZ, `<svg` within the first 4 KiB ⇒ SVG).
`decode_data_uri(uri)` is the companion capped RFC 2397 decoder (base64 and
percent-encoded payloads, `MAX_DATA_URI_BYTES` = 4 MiB decoded; malformed input is
`Unsupported`, never a panic) — no `base64` crate is used.

## SVG/SVGZ (`svg` feature, off by default)

With the cargo feature `svg` (enabled by `tide-bootstrap`, not by this crate), SVG and
SVGZ inputs — from `load_scaled` paths or `load_scaled_bytes` — are rasterized with
`resvg` directly at the fitted target size (never upscaled past the intrinsic size),
un-premultiplied, alpha preserved. Without the feature, SVG inputs are `Unsupported`.

Caps: `MAX_SVG_BYTES` = 8 MiB (compressed input), `MAX_SVG_DECOMPRESSED_BYTES` = 32 MiB
after gunzip (the gzip ISIZE trailer is checked before decompressing, and the actual
length again afterwards), plus the existing `MAX_PIXELS` on the rendered output.
Parsing runs with `resources_dir = None` and a strict nesting depth; embedded `<image>`
elements resolve **only** `data:` URIs (capped, dimension-probed) — `file:`, relative and
`http(s):` hrefs are never read. System fonts load lazily and only when the document
contains `<text>`; font failures skip the text instead of failing the image.
