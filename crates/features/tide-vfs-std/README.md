# tide-vfs-std

`std::fs`-backed `VirtualFileSystem` (`StdFileSystem`). Provider
(`std::fs`) types and errors stay inside this crate; callers only see
the `tide-vfs-api` contract.
