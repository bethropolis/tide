# tide-vcs-git

`git`-subprocess implementation of `tide_vcs_api::VcsProvider`. No git
library: `git` is spawned by argv (never a shell) with
`--no-pager --no-ext-diff --no-textconv`, `GIT_TERMINAL_PROMPT=0`,
`GIT_OPTIONAL_LOCKS=0`, `core.fsmonitor=false`, a hard stdout byte cap
and a wall-clock timeout. Revisions are validated before use and passed
after `--end-of-options`; paths after `--`.

`commit_diff` runs `git show --pretty=medium --stat -p` for one validated revision (header, stat and every file's diff), capped like every other call with a trailing truncation note.
