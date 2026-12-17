# tide-vcs-api

Provider-independent contract for the commit/diff viewer: the blocking
`VcsProvider` trait, the plain-data types it exchanges (`Commit`,
`ChangedFile`, `DiffTarget`), the request/response envelope a worker
thread carries (`VcsRequest`, `VcsResponse`, `run_query`), and the pure
parsers for NUL-delimited `git log`/`--numstat` output.

No provider types appear here and nothing runs a process; `tide-vcs-git`
implements the trait and is selected only in `tide-bootstrap`. Nothing is
queried until the user opens the viewer (lazy worker, see
`docs/plans/git-viewer.md`).
