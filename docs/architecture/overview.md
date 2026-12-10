# Architecture overview

Tide is a lightweight Markdown-first terminal workspace. The buffer is the source of truth;
parsed Markdown and layout are derived, revision-tagged representations.

Provider adapters implement Tide-owned contracts. `tide-bootstrap` selects implementations.
The first vertical slice is open Markdown → buffer → GFM parse → semantic document → layout →
Ratatui render → edit source → save.
