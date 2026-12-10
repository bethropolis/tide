# tide-markdown-pulldown

GFM Markdown parser adapter backed by `pulldown-cmark`
(`PulldownParser`): converts pulldown-cmark's offset-tagged event stream
(tables, strikethrough, task lists, and footnotes enabled) into Tide's
semantic `tide_document::Document`. Every grapheme of a block's plain
text is mapped back to the source byte range it was parsed from, which
is what makes rendered-view editing lossless: edits always target
source ranges in the canonical buffer, never reconstructed text.
