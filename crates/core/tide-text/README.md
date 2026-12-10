# tide-text

Text positions, ranges, and coordinate conversion. Tide keeps three
coordinate systems strictly separate — source offsets (UTF-8 byte
offsets), logical cursor positions (grapheme-cluster indexes), and
screen positions (terminal cell columns) — and this crate converts
between byte offsets and grapheme indexes and measures display width.
It never conflates them: a grapheme may be several bytes wide and zero,
one, or two terminal cells wide.
