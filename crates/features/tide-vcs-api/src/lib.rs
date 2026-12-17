//! Provider-independent contract for the commit/diff viewer.
//!
//! The application never names a provider type: it queues
//! [`VcsRequest`]s, a worker thread answers them through a
//! [`VcsProvider`], and results come back as [`VcsResponse`]s tagged
//! with the request id (workers never touch application state).

#![forbid(unsafe_code)]

mod diff;

pub use diff::{
    CommitHeader, DiffFile, DiffHunk, DiffLine, FileStatus, LineKind, ParsedDiff,
    parse_unified_diff,
};

use thiserror::Error;

/// A failed VCS query (message is user-presentable, single line).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct VcsError(pub String);

/// One commit in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    /// Author time, seconds since the Unix epoch (the app formats it
    /// relative to now, so labels stay fresh while the panel is open).
    pub timestamp: i64,
    pub subject: String,
    /// Branch/tag decorations (`main`, `origin/main`, …), `HEAD ->` stripped.
    pub refs: Vec<String>,
    /// Written by (or with) a coding agent / bot (heuristic, display only).
    pub is_agent: bool,
}

/// One file touched by a commit or by the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Path relative to the repository top (the new path for renames).
    pub path: String,
    /// Added line count; `None` for binary files.
    pub added: Option<usize>,
    /// Removed line count; `None` for binary files.
    pub removed: Option<usize>,
    /// Untracked in the working tree (always fully added).
    pub untracked: bool,
}

/// Who wrote a commit on the hosting service (GitHub): the login and the
/// avatar to show beside it. Absent when the commit's email is not
/// linked to an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAuthor {
    pub sha: String,
    pub login: String,
    /// `https://avatars.githubusercontent.com/…` (validated by the
    /// provider before it is ever fetched).
    pub avatar_url: String,
}

/// A decoded avatar: straight-alpha RGBA, already circle-masked.
#[derive(Clone, PartialEq, Eq)]
pub struct AvatarImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for AvatarImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AvatarImage({}x{})", self.width, self.height)
    }
}

/// What a diff is taken against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffTarget {
    /// The changes introduced by one commit.
    Commit(String),
    /// Uncommitted changes (tracked changes vs `HEAD`, plus untracked files).
    Working,
}

/// Blocking provider contract (called from a worker thread).
pub trait VcsProvider: Send + Sync {
    /// `limit` commits starting `skip` commits back from `HEAD`.
    fn log(&self, skip: usize, limit: usize) -> Result<Vec<Commit>, VcsError>;
    /// Files changed by `target`.
    fn files(&self, target: &DiffTarget) -> Result<Vec<ChangedFile>, VcsError>;
    /// Unified diff text of one file of `target`.
    fn diff(&self, target: &DiffTarget, path: &str) -> Result<String, VcsError>;
    /// The whole commit `rev`: header, stat and the diff of every file.
    fn commit_diff(&self, rev: &str) -> Result<String, VcsError>;
    /// Hosting-service authors of the log page `skip..skip + limit`
    /// (avatars). Providers without a hosting service return nothing.
    fn authors(&self, _skip: usize, _limit: usize) -> Result<Vec<CommitAuthor>, VcsError> {
        Ok(Vec::new())
    }
    /// Downloads and decodes one avatar.
    fn avatar(&self, _url: &str) -> Result<AvatarImage, VcsError> {
        Err(VcsError("avatars are not available".to_owned()))
    }
}

/// A request for the VCS worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsRequest {
    pub id: u64,
    pub query: VcsQuery,
}

/// What to ask the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcsQuery {
    Log {
        skip: usize,
        limit: usize,
    },
    Files(DiffTarget),
    Diff(DiffTarget, String),
    /// Everything one commit changed (hash).
    CommitDiff(String),
    /// Hosting-service authors for a log page (cosmetic: failures are
    /// silent).
    Authors {
        skip: usize,
        limit: usize,
    },
    /// One avatar image by URL (cosmetic: failures are silent).
    Avatar(String),
}

/// The worker's answer to one [`VcsRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsResponse {
    pub id: u64,
    pub reply: Result<VcsReply, String>,
}

/// Successful query results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VcsReply {
    Log {
        skip: usize,
        commits: Vec<Commit>,
    },
    Files(DiffTarget, Vec<ChangedFile>),
    Diff {
        target: DiffTarget,
        path: String,
        text: String,
    },
    CommitDiff {
        hash: String,
        text: String,
    },
    Authors {
        skip: usize,
        authors: Vec<CommitAuthor>,
    },
    Avatar {
        url: String,
        image: AvatarImage,
    },
}

/// Runs `query` against `provider`.
pub fn run_query(provider: &dyn VcsProvider, query: &VcsQuery) -> Result<VcsReply, String> {
    let map = |e: VcsError| e.0;
    match query {
        VcsQuery::Log { skip, limit } => provider
            .log(*skip, *limit)
            .map(|commits| VcsReply::Log {
                skip: *skip,
                commits,
            })
            .map_err(map),
        VcsQuery::Files(target) => provider
            .files(target)
            .map(|files| VcsReply::Files(target.clone(), files))
            .map_err(map),
        VcsQuery::Diff(target, path) => provider
            .diff(target, path)
            .map(|text| VcsReply::Diff {
                target: target.clone(),
                path: path.clone(),
                text,
            })
            .map_err(map),
        VcsQuery::Authors { skip, limit } => provider
            .authors(*skip, *limit)
            .map(|authors| VcsReply::Authors {
                skip: *skip,
                authors,
            })
            .map_err(map),
        VcsQuery::Avatar(url) => provider
            .avatar(url)
            .map(|image| VcsReply::Avatar {
                url: url.clone(),
                image,
            })
            .map_err(map),
        VcsQuery::CommitDiff(hash) => provider
            .commit_diff(hash)
            .map(|text| VcsReply::CommitDiff {
                hash: hash.clone(),
                text,
            })
            .map_err(map),
    }
}

/// Whether `rev` is a safe revision argument: a hex object id or a
/// conservative ref name (never starting with `-`).
#[must_use]
pub fn is_safe_rev(rev: &str) -> bool {
    !rev.is_empty()
        && rev.len() <= 200
        && !rev.starts_with('-')
        && !rev.contains("..")
        && rev.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '.' | '-' | '^' | '~' | '@')
        })
}

/// Heuristic: does this commit look agent/bot-authored?
#[must_use]
pub fn looks_like_agent(author: &str, trailers: &str) -> bool {
    let hay = format!("{author} {trailers}").to_ascii_lowercase();
    [
        "[bot]",
        "claude",
        "anthropic",
        "codex",
        "copilot",
        "openai",
        "cursor agent",
        "aider",
        "opencode",
        "gemini",
    ]
    .iter()
    .any(|needle| hay.contains(needle))
}

/// Strips control characters (terminal-escape safety) from provider text.
#[must_use]
pub fn sanitize_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Splits `%D` decorations (`HEAD -> main, origin/main, tag: v1`).
fn parse_refs(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|r| sanitize_line(r.trim().trim_start_matches("HEAD -> ")))
        .filter(|r| !r.is_empty() && r != "HEAD")
        .collect()
}

/// Parses `git log -z --format=%H%x1f%an%x1f%at%x1f%s%x1f<trailers>%x1f%D`
/// output (`%at` = epoch seconds): one NUL-terminated record per commit, fields
/// separated by `0x1f`. Malformed records are skipped.
#[must_use]
pub fn parse_log_z(output: &str) -> Vec<Commit> {
    output
        .split('\0')
        .filter_map(|record| {
            let record = record.trim_start_matches('\n');
            let mut fields = record.split('\u{1f}');
            let hash = fields.next()?.trim();
            let author = fields.next()?;
            let timestamp = fields.next()?;
            let subject = fields.next()?;
            let trailers = fields.next().unwrap_or("");
            let refs = fields.next().unwrap_or("");
            if hash.len() < 7 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            Some(Commit {
                short: hash.chars().take(7).collect(),
                hash: hash.to_owned(),
                is_agent: looks_like_agent(author, trailers),
                author: sanitize_line(author),
                timestamp: timestamp.trim().parse().unwrap_or(0),
                subject: sanitize_line(subject),
                refs: parse_refs(refs),
            })
        })
        .collect()
}

/// Parses `git diff --numstat -z` output. Plain entries are
/// `added\tremoved\tpath\0`; renames are `added\tremoved\t\0old\0new\0`
/// (the new path is kept). `-` counts mean binary.
#[must_use]
pub fn parse_numstat_z(output: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut parts = output.split('\0').peekable();
    while let Some(entry) = parts.next() {
        let entry = entry.trim_start_matches('\n');
        if entry.is_empty() {
            continue;
        }
        let mut fields = entry.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            let _old = parts.next();
            parts.next().unwrap_or("").to_owned()
        } else {
            path.to_owned()
        };
        if path.is_empty() {
            continue;
        }
        files.push(ChangedFile {
            path,
            added: added.parse().ok(),
            removed: removed.parse().ok(),
            untracked: false,
        });
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_records_parse_and_flag_agents() {
        let out = "aaaaaaa1111\u{1f}Fauzan\u{1f}1781700000\u{1f}fix: thing\u{1f}\u{1f}HEAD -> main, origin/main\0\
                   bbbbbbb2222\u{1f}Fauzan\u{1f}1781600000\u{1f}feat: x\u{1f}Claude <noreply@anthropic.com>\n\0";
        let commits = parse_log_z(out);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short, "aaaaaaa");
        assert_eq!(commits[0].timestamp, 1_781_700_000);
        assert!(!commits[0].is_agent);
        assert_eq!(commits[0].refs, vec!["main", "origin/main"]);
        assert!(commits[1].is_agent);
        assert_eq!(commits[1].subject, "feat: x");
    }

    #[test]
    fn log_skips_malformed_records() {
        assert!(parse_log_z("garbage\0\0nothex!!\u{1f}a\u{1f}b\u{1f}c\u{1f}\0").is_empty());
    }

    #[test]
    fn numstat_plain_binary_and_rename() {
        let out = "3\t1\tsrc/a.rs\0-\t-\timg.png\0\x35\t0\t\0old.rs\0new.rs\0";
        let files = parse_numstat_z(out);
        assert_eq!(files.len(), 3);
        assert_eq!((files[0].added, files[0].removed), (Some(3), Some(1)));
        assert_eq!(files[1].added, None);
        assert_eq!(files[2].path, "new.rs");
    }

    #[test]
    fn rev_validation() {
        assert!(is_safe_rev("abc123"));
        assert!(is_safe_rev("HEAD~2"));
        assert!(!is_safe_rev("--output=/x"));
        assert!(!is_safe_rev("a b"));
        assert!(!is_safe_rev("a..b"));
        assert!(!is_safe_rev(""));
    }

    #[test]
    fn sanitize_strips_escapes() {
        assert_eq!(sanitize_line("a\u{1b}[31mb\n"), "a [31mb");
    }
}
