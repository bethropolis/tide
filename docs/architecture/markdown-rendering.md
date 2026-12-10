# Markdown rendering

Pipeline: parser adapter → Tide semantic document → width-aware layout → render model →
hit-testing/source mapping → Ratatui adapter.

GFM is the initial dialect. The buffer remains canonical. Start with full-document parsing for
correctness; optimise incrementally only after profiling. The render model must not expose
Ratatui types.
