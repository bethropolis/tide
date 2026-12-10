# tide-vfs-api

Tide-owned virtual-filesystem contract: the `VirtualFileSystem` trait
plus `DirEntry`, `FileKind`, `Metadata`, and the Tide-owned `VfsError`.
Paths are `std::path::Path` values (filesystem paths, not source byte
offsets, grapheme positions, or terminal cells); provider
implementations such as `tide-vfs-std` stay behind this contract and no
provider-specific types appear here.
