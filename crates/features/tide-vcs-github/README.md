# tide-vcs-github

GitHub extras for the commit viewer: who wrote each commit and their avatar.
Purely cosmetic — everything fails silently and the sidebar falls back to
initials.

- **Authors**: one `gh api repos/{owner}/{repo}/commits` call per log page
  (`--jq` TSV, so no JSON parser) maps commit SHAs to `login` + `avatar_url`.
  Uses the user's existing `gh` login; Tide never reads tokens. Owner/repo come
  from `git remote get-url origin` and only `github.com` remotes qualify.
- **Avatars**: `curl` (argv only, `-q`, https only, no redirects, size/time caps,
  scrubbed environment, no credentials) fetches
  `https://avatars.githubusercontent.com/{u|in}/<id>?s=64`; the URL shape is
  validated first. Pixels are decoded by `tide-image`, then circle-masked.

Nothing runs at launch or without native terminal graphics: the app only asks
after a History page has loaded. Selected only in `tide-bootstrap`.
