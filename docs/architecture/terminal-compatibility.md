# Terminal compatibility matrix

Status: **initialised, nothing verified yet**. This matrix follows
the verification gate in the project guide (§4.3): a feature cell is
only believed once it has been observed on a real terminal, with the
terminal version, OS, and path recorded below. Until then every
visual/protocol feature cell reads **NOT YET VERIFIED** — no manual
terminal runs have happened yet.

Two kinds of facts *are* recorded, both marked **code-derived**
(they describe what Tide's own code emits or reports, not what any
terminal does with it):

- `start()` in `tide-terminal-crossterm` enables mouse capture and
  bracketed paste; the adapter therefore reports `mouse_sgr` and
  `bracketed_paste` as `Support::Yes` — a fact about what Tide
  emits, not a claim that a given terminal honours it.
- `detect_capabilities` reports `true_color = Yes` only when
  `COLORTERM` is exactly `truecolor` or `24bit`, and never enables
  focus events (`focus_events = No`).

> **Brand names never imply support.** Being run in Kitty, Ghostty,
> or any other named terminal changes nothing by itself. Runtime
> capabilities (`Terminal::capabilities()` in `tide-terminal-api`,
> populated by the crossterm adapter's conservative detection) plus
> explicit config overrides (`[terminal]` in `tide-config-model`:
> `kitty_graphics`, `sixel`, `osc8`, `kitty_keyboard`, each
> `Option<bool>`) decide what Tide emits. Anything not positively
> determined is `Support::Unknown`, which always means "fall back
> to the safe behaviour", never support.

## Detection policy (code-derived)

`tide-terminal-crossterm::detect_capabilities` (pure, env injected;
`detect_capabilities_from_env` reads the process environment):

| Field | Reported value | Basis |
| --- | --- | --- |
| `true_color` | `Yes` iff `COLORTERM` ∈ {`truecolor`, `24bit`}, else `Unknown` | environment hint only |
| `mouse_sgr` | `Yes` | code-derived: `start()` enables mouse capture |
| `bracketed_paste` | `Yes` | code-derived: `start()` enables bracketed paste |
| `focus_events` | `No` | code-derived: never enabled (focus events are dropped if received) |
| `styled_underlines`, `synchronized_output`, `kitty_keyboard`, `osc8_hyperlinks`, `osc52_clipboard`, `kitty_graphics`, `sixel`, `cursor_style` | `Unknown` | no probe in v1 (see notes) |
| `unicode_width_profile` | `Unknown` | deferred to the Phase 6 grapheme-width battery |

Notes:

- The Kitty keyboard probe is **not** called: an interactive query
  risks hanging or desynchronising input on terminals that never
  answer, so `kitty_keyboard` stays `Unknown` absent an override.
- `set_cursor_shape` does emit DECSCUSR sequences, but that is
  harmless when ignored; `cursor_style` is honestly left `Unknown`
  rather than claimed `Yes`.
- The OSC 8 presenter (`present_links`) exists but is a no-op
  unless `osc8_hyperlinks == Yes`, which detection alone never
  grants — only a config override (`osc8 = true`) enables it, and
  its rendering on any terminal is still NOT YET VERIFIED.
- **Native graphics presenters are deferred.** There is no Kitty
  graphics or Sixel encoder in Tide yet, and none will be written
  from memory: `kitty_graphics`/`sixel` remain `Unknown` absent an
  override, and an override merely records the user's assertion —
  it makes no adapter emit a graphics protocol. Encoders land only
  after manual verification on real terminals passes this gate.
- Half-block image slots (`tide-render-ratatui`) need no capability:
  they are ordinary styled cells, drawn whenever layout supplied
  pixels (or a text card when it did not).

## Matrix

Columns: terminal, version, OS, path, feature, detection method,
observed result, date. Version/OS/date are `—` throughout: no runs
have been recorded yet, so there is nothing honest to put in them.

Feature groups per terminal:

- **(a)** `true_color` — detection method: code-derived env hint
  (`COLORTERM` exact match, above). The adapter's *report* is a
  code fact; a terminal actually rendering 24-bit colour is
  NOT YET VERIFIED.
- **(b)** `mouse_sgr`, `bracketed_paste` — detection method:
  code-derived emission (`start()` enables both). Terminal
  acceptance/behaviour is NOT YET VERIFIED.
- **(c)** `focus_events` — detection method: code-derived
  (`Support::No`; never enabled). No terminal behaviour to verify
  until Tide enables it.
- **(d)** `styled_underlines`, `synchronized_output`,
  `kitty_keyboard`, `cursor_style`, `osc8_hyperlinks`,
  `osc52_clipboard`, `kitty_graphics`, `sixel`,
  `unicode_width_profile` — detection method: none in v1
  (`Unknown` absent override; no probe is run).

| Terminal | Version | OS | Path | Feature | Detection method | Observed result | Date |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Kitty | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| Kitty | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| Kitty | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| Kitty | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| Ghostty | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| Ghostty | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| Ghostty | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| Ghostty | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| foot | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| foot | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| foot | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| foot | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| Alacritty | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| Alacritty | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| Alacritty | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| Alacritty | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| WezTerm | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| WezTerm | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| WezTerm | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| WezTerm | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| iTerm2 | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| iTerm2 | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| iTerm2 | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| iTerm2 | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |
| tmux | — | — | multiplexed (tmux passthrough) | true_color (a) | code-derived: `COLORTERM` hint (of the tmux server environment as seen by Tide) | NOT YET VERIFIED (report logic code-derived) | — |
| tmux | — | — | multiplexed (tmux passthrough) | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` (multiplexer may intercept/translate) | NOT YET VERIFIED (emission code-derived) | — |
| tmux | — | — | multiplexed (tmux passthrough) | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| tmux | — | — | multiplexed (tmux passthrough) | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override; passthrough behaviour also unverified) | NOT YET VERIFIED | — |
| xterm-256color | — | — | direct | true_color (a) | code-derived: `COLORTERM` hint | NOT YET VERIFIED (report logic code-derived) | — |
| xterm-256color | — | — | direct | mouse_sgr, bracketed_paste (b) | code-derived: emitted by `start()` | NOT YET VERIFIED (emission code-derived) | — |
| xterm-256color | — | — | direct | focus_events (c) | code-derived: never enabled | NOT YET VERIFIED (n/a until enabled) | — |
| xterm-256color | — | — | direct | styled_underlines, synchronized_output, kitty_keyboard, cursor_style, osc8_hyperlinks, osc52_clipboard, kitty_graphics, sixel, unicode_width_profile (d) | none in v1 (`Unknown` absent override) | NOT YET VERIFIED | — |

## How a cell gets filled in

Run Tide manually in the named terminal (recording its exact
version, the OS, and the path — direct vs. inside tmux), exercise
the feature, and replace `NOT YET VERIFIED` with the observed
result and the date. Until a cell says otherwise, assume the safe
fallback: `Unknown`/config override decides, never the brand name.
