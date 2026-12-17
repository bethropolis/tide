# Plan: shields.io badges + README-style HTML headers, rendered natively in the terminal

Status: PLAN ONLY — decisions answered 2026-12-13 (§7). Trigger: a real README header (podbox) — centered `<p align="center">` blocks with `<picture>`, `<a><img></a>` shields.io badges, `<em>`. Fixture text = that snippet (kept inline in tests only; nothing is bundled).

## 0. Findings (verified 2026-12-13, clean HEAD ab6e621 + live curl)
- **Today the whole snippet renders as raw HTML source lines** (`BlockKind::HtmlBlock` passthrough, `tide-markdown-pulldown/src/events.rs:259`); only a small inline-tag whitelist (`inline.rs::html_tag_kind`) is interpreted. Markdown badges `![static](https://img.shields.io/badge/build-passing-brightgreen)` render as bare alt text (`static`) — remote images are never fetched (policy).
- Rasterizing shields SVGs (Task 4 pipeline) is the wrong tool: flat badges are 20 px, `for-the-badge` 28 px tall = 10-14 terminal rows of half-blocks with Verdana text — illegible. A **native text renderer** (coloured segments) is the right output.
- Shields badge data is mostly derivable offline: static badges (`/badge/<label>-<message>-<color>`, `?label=&color=&labelColor=&style=&logo=`) are fully described by the URL. In the snippet: License + Platform are static; Version (`/github/v/tag/o/r`) and CI (`.../workflows/ci.yml`) are dynamic.
- Dynamic data is available as JSON: `GET https://img.shields.io/github/v/tag/bethropolis/podbox.json` -> `{"label":"tag","message":"v0.10.0","color":"orange",...}` (verified). The static `/badge/...` path does not need the network.
- Layout/model today: images are block slots only (sole-image paragraphs); spans carry theme style *names* (no arbitrary RGB per span); no per-block alignment (no centering).

## 0b. How VS Code does it (primary source, read 2026-12-13)
Source: `microsoft/vscode`, `extensions/markdown-language-features/src/preview/{security.ts,documentRenderer.ts}` (main branch).
- **Secure-by-default, but remote https images DO load by default.** The default level is `Strict` (`getSecurityLevelForResource` falls back to `Strict`). Its CSP is deny-by-default: `default-src 'none'; img-src 'self' <webview> https: data:; media-src ... https: data:; script-src 'nonce-…'; style-src ... https: data:`. So **https and `data:` images load with no opt-in; plain `http:` is blocked; scripts only with a per-render nonce**. This is why shields.io badges just work in the VS Code preview.
- **Levels** (`MarkdownPreviewSecurityLevel`): `Strict` (only secure content), `AllowInsecureLocalContent` (http from localhost), `AllowInsecureContent` (any http), `AllowScriptsAndAllContent` (empty CSP). Chosen via the command *"Markdown: Change Preview Security Settings"* (quick-pick), **stored per workspace root** (`security_level_key + root`) in extension state; not a global setting.
- **Visible feedback when something is blocked**: the preview shows an alert ("Some content has been disabled in this document", lock icon) with a way to change the level, plus a per-workspace "disable security warning" switch.
- **Layout stability**: `#getImageStabilizerStyles(imageInfo)` reserves image sizes (from previously measured dimensions) so late-loading images do not make the document jump.
- **SVG gating**: `shouldAllowSvgsForResource` exists and is true only for the two permissive levels; I could not locate (in the files read, nor via web search) an allow-list of trusted badge/SVG providers, so **no claim is made about one**.
- Not found in these files: any Workspace-Trust interplay for the preview; treated as unknown.
Ideas adopted below: deny-by-default allow-list, https-only, `data:` allowed, visible blocked/offline indicator, per-workspace remembered choice with a one-key way to change it, and size-stable placeholders from a persisted cache.

## 1. Goals (all in scope; sequenced §6)
1. **Badge renderer**: shields.io (and compatible) badges render as inline coloured text "pills" (label | message), colours from the URL, flowing/wrapping with surrounding text, linkable.
2. **Native renderer using shields.io**: a native local renderer driven by shields.io's URL grammar and JSON data (user decision: no separate proxy/server process). Static badges are fully offline; dynamic data comes from `https://img.shields.io` (the `[badges] endpoint` key stays as a minor override, default shields.io).
3. **Dynamic badges** via a cached, background, allow-listed fetch of the JSON endpoint (VS Code-style `strict` mode, §4); placeholder/cached value until data arrives.
4. **HTML-subset rendering** for README headers: `<p|div|center|h1-h6 align>`, `<br>`, `<img>`, `<a>`, `<picture><source><img>`, `<em|strong|code|kbd|sub|sup>`; centered text; falls back to raw source when a block uses unsupported HTML.
5. Both syntaxes work: Markdown `![alt](badge-url)`, `[![alt](badge-url)](link)` and HTML `<a href><img src alt></a>`.

## 2. Badge model and renderer
**New pure crate `tide-badge`** (layer: markdown; no I/O, no provider types):
- `BadgeSpec { label: Option<String>, message: String, label_color: Rgb, color: Rgb, style: Flat|FlatSquare|Plastic|ForTheBadge|Social, logo: Option<String>, logo_color: Option<Rgb>, link: Option<String>, alt: String, state: Static|Pending|Failed }`.
- `parse_badge_url(url: &str, endpoint_host: &str) -> Option<BadgeRef>` (`BadgeRef::Static(BadgeSpec)` | `BadgeRef::Dynamic{ json_path, overrides, placeholder }`).
  - Static grammar: `/badge/<label>-<message>-<color>`, `/badge/<message>-<color>`, `/badge/<label>-<message>`; escapes `--` = `-`, `__` = `_`, `_` = space, percent-decoding; `/static/v1?label=&message=&color=`; query: `label`, `labelColor`, `color`, `style`, `logo`, `logoColor`; ignore `logoSize`, `cacheSeconds`, `link`.
  - Colours: shields named table (brightgreen, green, yellowgreen, yellow, orange, red, blue, lightgrey/lightgray, grey/gray, success, important, critical, informational, inactive), `#rgb/#rrggbb`/`rrggbb`, 3-digit hex; unknown -> default grey/blue per shields rules.
  - Dynamic = any other path under the endpoint host: derive `json_path` (`path` + `.json`, query dropped before sending), keep local overrides (`label`, `color`, `labelColor`, `style`, `logo`). Offline placeholder label from `label` query, else a small table by path family (github/v/tag->`tag`, github/v/release->`release`, github/license->`license`, github/actions/workflow/status->`build`, github/stars->`stars`, npm/v->`npm`, crates/v->`crates.io`, pypi/v->`pypi`, docker/..., else last path segment); message `…`.
- Recognised hosts: the configured endpoint (default `img.shields.io`), plus `badgen.net` (simple `/badge/<label>/<msg>/<color>`) in Phase C.
- `render_badge(spec, opts{file_icons, width_budget}) -> Vec<BadgeSegment{text, fg, bg, bold}>`: label segment bg = `label_color` (default `#555`), message segment bg = `color`; fg = auto contrast (WCAG luminance, white/black). Styles: `flat` rounded caps `` `` when `file_icons` (Nerd Font) else padded squares; `flat-square`/`plastic` squared; `for-the-badge` UPPERCASE + bold + extra padding; `social` = bordered label + count. Logo -> glyph when `file_icons` (map of ~30 simple-icons names: github, gitlab, linux, apple, windows, rust, python, node/nodedotjs, npm, docker, git, discord, telegram, x/twitter, ...); unknown logos dropped. Width via `tide-text::display_width`; badge is an unbreakable unit in line wrapping; if wider than the viewport, shrink to message only, then truncate with `…`.
- Truecolor assumed (same as half-block images today); ratatui downgrades colours on 256-colour terminals.

**Render-model/layout changes (needed because spans only carry theme style names):**
- `tide-render-model::Span` gains optional explicit colours (`fg: Option<Rgb>`, `bg: Option<Rgb>`, `bold`) honoured by `tide-render-ratatui` ahead of the theme style; layout preserves them across wrapping, search and selection overlays (selection still wins).
- New inline kind `InlineKind::Badge` (parse-local, carries `BadgeRef` key + destination/link); layout asks a `BadgeResolver` (passed in `LayoutOptions`, like `images`) for the current `BadgeSpec` of each badge key, so the app owns state/caching and the layout cache key includes a badge-state epoch.
- Source mapping: the badge occupies the whole source range of the image/tag (one synthetic grapheme source per cell), so cursor/selection/hybrid-reveal in Insert mode behave like other synthetic content; Insert mode reveals the raw `![..](..)` / `<img ...>` source as for any block.
- Link: when wrapped in `[...]()` or `<a href>`, the badge cell range carries the link destination -> existing Enter-activation, Alt+Enter copy-destination and OSC 8 hyperlinks work.

## 3. HTML subset (header blocks)
- Today `HtmlBlock` = raw lines. New: a small tolerant tokenizer for HTML blocks built on the existing `parse_html_tag` (no new dependency). Supported: containers `p`, `div`, `center`, `h1`-`h6` (with `align`), `br`, `hr`; inline `a`, `img`, `picture`/`source` (use `<img>` as the fallback; if a `<source media="(prefers-color-scheme: dark|light)">` matches the active theme, prefer its `srcset`), `em/i`, `strong/b`, `code`, `kbd`, `sub`, `sup`, `span`; text nodes (entities `&amp; &lt; &gt; &quot; &nbsp; &#NN;`).
- **Partial rendering (user decision; replaces the earlier raw-source fallback)**: render whatever is understood and degrade the rest per tag instead of falling back to raw source for the whole block:
  - *Unknown or presentational inline tags* (`span`, `font`, `small`, `big`, `u`, `s`/`del`/`strike`, `ins`, `mark`, `abbr`, `cite`, `q`, `var`, `samp`, `time`, ...): tag dropped, inner text kept (`s/del` -> strikethrough, `mark` -> highlight if styles exist).
  - *Unknown block containers* (`section`, `article`, `header`, `footer`, `main`, `nav`, `aside`, `figure`, `figcaption`, `address`): act as paragraph breaks; inner content rendered.
  - `ul/ol/li`, `blockquote`, `pre/code`, `hr`: mapped to the existing list/quote/code/rule blocks when well-formed, else paragraph lines.
  - `table/tr/th/td`: mapped best-effort to the existing table layout (th = header row, rowspan/colspan ignored); if not rectangular, rows are laid out as `a | b` lines.
  - *Non-renderable*: `script`, `style`, `head`, comments `<!-- -->` hidden (content never shown or executed); `iframe`, `video`, `audio`, `object`, `embed`, `canvas` -> muted placeholder `[video]`/`[iframe: src]`; inline `<svg>...</svg>` -> muted `[svg]` placeholder (inline SVG is not rasterized in this plan).
  - Unbalanced/mis-nested tags: tolerant (auto-close at block end, ignore stray closers), never panics, never drops visible text.
  - The buffer is never modified; the raw HTML is always visible by moving the cursor into the block (Insert-mode hybrid reveal) and every rendered grapheme keeps its source range.
- **Alignment**: new block attribute `align: Left|Center|Right` in `tide-document::Block` + `tide-layout` (centre/right-pad lines within the content width; hit-test column mapping must account for the offset).
- `<img>`: local file -> existing block-image slot (SVG/PNG via Task 4, centred, `width`/`height` attrs used only as an upper bound hint in cells/px); badge URL -> badge (inline); other remote -> card/alt text as today. Several `<a><img></a>` on consecutive lines in one `<p>` flow inline as a row of badges (whitespace-separated).
- Heading `align` applies to `h1`-`h6`.

## 4. Network — dynamic badges (VS Code-style "strict" policy)
**Default changed to ON for the strict allow-list (following the VS Code precedent that https badges load by default); everything is bounded, visible and switchable.** Previous recommendation (off by default) is superseded by the user's instruction to follow VS Code — flagged in §7.
- **Policy levels** (`[badges] mode`): `strict` (default) = fetch only from the allow-list over **https** with text-only data; `off` = never touch the network (placeholders, lock marker). (`allow_hosts = []` extends the allow-list, e.g. a self-hosted shields server; `endpoint` default `https://img.shields.io`.) No "allow http" level: `http://` badge URLs are always blocked (VS Code Strict parity).
- **Allow-list (deny by default)**: `img.shields.io`, `badgen.net`, `github.com` (workflow `badge.svg`, Phase C), plus user `allow_hosts`. Anything else -> not fetched, shown as the muted alt text/pill with a lock glyph (like VS Code's "content disabled" notice).
- **Per-workspace remembered choice** (VS Code stores the level per workspace root): persist `badges_mode` per root in `workspace.toml` (`tide-workspace` model) overriding the config default; session-volatile toggle in the help overlay (`b`) writes it. Config key `[badges] mode` is the global default.
- **Visible feedback**: status/footer hint when badges are active — `Badges: online (img.shields.io) · b to change`, shown once per document open; blocked/offline badges render with a muted lock `` (or `x` without Nerd Font); failures show `?`.
- **Lazy by viewport** (VS Code loads on preview, not at startup): resolve only badges within the viewport +- ~2 screens; never during startup/first frame; max 4 concurrent, dedupe by URL, per-session failure memo.
- **Layout stability** (VS Code image stabilizer): persist the last known `{label, message, color}` in the disk cache and render it instantly on next open (stale-while-revalidate), so the pill width is stable; first-ever load uses a placeholder pill sized `label + "…"` and re-flows once.
- **Mechanism (decided: `curl` subprocess)** behind a Tide-owned trait `BadgeFetcher` (`tide-badge-api`, impl crate `tide-badge-curl`): argv only, no shell: `curl --silent --show-error --fail --max-redirs 0 --proto =https --max-time N --max-filesize 65536 --header "Accept: application/json" -- <url>`. **`--max-redirs 0`**: a redirect (3xx) is a failure — a redirect could move the request off the allow-listed host (curl cannot pin the host on redirects). URL built only from allow-listed host + validated path (`[A-Za-z0-9/_.-]`, `.json` suffix), query stripped (only the path — e.g. repo name — and the client IP leave the machine). `curl` missing -> `Failed("curl not found")`, placeholders stay. (HTTP crates such as `ureq` rejected by the user.)
- Worker thread + `mpsc` with request ids (`docs/architecture/event-model.md`); results applied via `App::apply_badge_result(key, spec)` -> redraw. Never blocks the first frame or key handling.
- **Disk cache**: `$XDG_CACHE_HOME/tide/badges.toml` (else `~/.cache/tide`), atomic write like the session store, TTL (`cache_ttl_secs`, default 3600) + stale-while-revalidate; only parsed `{label,message,color}` stored (never raw bodies), caps on entries/size, strings sanitised (strip control chars/ANSI/OSC — **terminal-injection guard** for remote-supplied label/message), each <= 64 chars.
- **JSON (decided: serde)**: `#[derive(Deserialize)] struct BadgeJson { label: String, message: String, color: Option<String> }` via `serde_json::from_str` with `#[serde(default)]`, no `deny_unknown_fields` (shields adds fields), body capped at 64 KiB before parsing; unknown colour -> shields table or default.
- **Privacy statement (README)**: with `mode = "strict"` Tide contacts the allow-listed badge hosts for badges present in documents you open (same exposure as the VS Code preview or a browser); set `mode = "off"` (or press `b`) to disable.

## 5. Interactions / constraints
- **Policy change**: "remote images are never fetched" stays true for pixels; badges are the single, allow-listed, text-only exception (on by default in `strict` mode, `off` per workspace or globally; documented in README and `tide-image/README`).
- Depends on / conflicts with: Task 4 SVG (logo `<img src="docs/assets/x.svg">` needs SVG raster; build Task 4 first or in the same sequence), Task 3 (`input.rs`/`view.rs`), performance plan (async worker infra reused; badge layout must stay cheap — resolve badge state from a hash map, no I/O in `refresh`), fix-pass review/commit first.
- Hybrid editing invariant: buffer text unchanged; badges are a derived view.
- No samples/fixtures bundled; the podbox snippet lives only in test code.
- New deps: **`serde_json = "1"`** (workspace dep; `serde` with `derive` is already in the root manifest — user: "use serde"). Note: `serde_json` was not in `[workspace.dependencies]`; add it there, to the `tide-badge-api`/`tide-badge-curl` crate that parses fetched JSON, and record the reason in `docs/architecture/dependency-rules.md`. `curl` is a system tool (no crate). No other new dependencies for Phases A-C.

## 6. Phases
- **A1 (offline, markdown syntax)**: `tide-badge` crate (URL parse, colours, contrast, segments) + render-model `Span` colours + `InlineKind::Badge` + layout/renderer + `![]()` and `[![]()]()` badges; static badges final, dynamic = placeholder. Tests incl. golden strings for the four podbox badge URLs.
- **A2 (HTML partial rendering)**: tokenizer + per-tag degradation rules, `align`, `<img>`/`<a>`/`<picture>`/`<br>`, centered paragraphs, inline badge rows, local `<img>` -> image slot (with Task 4).
- **B (network)**: config, `tide-badge-api`/`tide-badge-curl`, worker + cache + sanitising, status/hints, README privacy section.
- **C (breadth)**: `badgen.net` provider, GitHub `.../badge.svg` workflow badges (allow-listed fetch of the SVG under the same `strict` policy, extract `aria-label`/`<title>` "name: status" + the two `<rect fill>` colours -> `BadgeSpec`; never rasterized), logo glyph map growth, `style=social`.
- **D**: help overlay entry, README/keymap, perf check (first frame with a badge-heavy README), fuzz probes extended with HTML/badge inputs.

## 7. Decisions (answered by user 2026-12-13)
1. **Backend = native renderer using shields.io** (no separate server/proxy). Endpoint override key kept, default shields.io.
2. **Dynamic badges via `curl`** (no HTTP crate). **Default = ON in `strict` mode** (allow-listed https hosts only), following how VS Code's Markdown preview behaves (user instruction: "investigate how VS Code implements it … and use the idea"). Reverses my earlier off-by-default recommendation; per-workspace `off` and the `b` toggle are the escape hatches. Veto = set default `mode = "off"`.
3. **Nerd Font pill caps/logos when `file_icons = true`, plain padded text otherwise: YES.**
4. **HTML: partial rendering** (not raw fallback) — §3.
5. **Phase C providers (`badgen.net`, GitHub `badge.svg`) included now**, not later.
6. **Use serde** for badge JSON -> `serde` (derive) + `serde_json` (new workspace dep, see §5).

## 8. Tests (summary)
- `tide-badge`: every shields grammar form + escapes; colour table/hex/contrast; style variants; width/truncate; dynamic path -> `.json` path (query stripped, charset validated); malicious inputs (`..`, `//evil.com`, scheme tricks, huge strings, ANSI/OSC in JSON strings) rejected/sanitised.
- Layout/render: badge row wraps with prose; selection over a badge; search ignores synthetic text; centered `align`; hit-test columns with centering offset.
- Pulldown: podbox snippet parses to centered blocks + badge inlines; partial-rendering cases (unknown inline/block tags, `table`, `ul`, `script`/`style`/comments hidden, `iframe`/`video`/inline `svg` placeholders, mis-nested/unbalanced input never panics and never drops visible text); entities; `<picture>` source choice by theme.
- App: placeholders -> result applied -> redraw; cache TTL/stale; fetch off => zero processes spawned (assert via fake fetcher); Enter on a linked badge activates the link.
- Network layer: fake `BadgeFetcher`; curl argv builder unit-tested (no process in CI); timeouts/size caps.
- Gates: fmt, check, test, clippy `-D warnings`, `check-dependency-boundaries.sh`, first-frame bench.
