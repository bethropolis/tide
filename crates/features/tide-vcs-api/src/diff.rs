//! Pure parser for the unified-diff text the providers return
//! (`git show` / `git diff`, plus the `commit …` header `git show`
//! prints first). The diff view lays the result out; nothing here
//! touches a process or the terminal.

/// How a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    /// Binary content differs (no hunks).
    Binary,
}

/// Role of one diff line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

/// One line of a hunk with its line numbers (1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub text: String,
    /// Line number in the old file (`None` for added lines).
    pub old_no: Option<u32>,
    /// Line number in the new file (`None` for removed lines).
    pub new_no: Option<u32>,
}

/// One `@@ -a,b +c,d @@ section` hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// Text after the closing `@@` (usually the enclosing function).
    pub section: String,
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<DiffLine>,
}

/// One file's section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub old_path: String,
    pub new_path: String,
    pub status: FileStatus,
    pub hunks: Vec<DiffHunk>,
    pub added: usize,
    pub removed: usize,
}

impl DiffFile {
    /// The path to show (the new one, except for deletions).
    #[must_use]
    pub fn display_path(&self) -> &str {
        if self.status == FileStatus::Deleted {
            &self.old_path
        } else {
            &self.new_path
        }
    }
}

/// The `commit …` header `git show` prints before the diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitHeader {
    pub hash: String,
    pub author: String,
    pub date: String,
    /// Message lines (subject first), indentation removed.
    pub message: Vec<String>,
}

/// A whole parsed diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDiff {
    pub commit: Option<CommitHeader>,
    pub files: Vec<DiffFile>,
    /// Provider notes worth showing (`diff truncated …`).
    pub notes: Vec<String>,
}

fn parse_range(spec: &str) -> Option<(u32, u32)> {
    let spec = spec.trim_start_matches(['-', '+']);
    let (start, count) = match spec.split_once(',') {
        Some((start, count)) => (start, count),
        None => (spec, "1"),
    };
    Some((start.parse().ok()?, count.parse().ok()?))
}

/// Strips a leading `a/` / `b/` and quotes git adds around odd paths.
fn clean_path(raw: &str) -> String {
    let raw = raw.trim().trim_matches('"');
    raw.strip_prefix("a/")
        .or_else(|| raw.strip_prefix("b/"))
        .unwrap_or(raw)
        .to_owned()
}

/// Parses `diff --git a/old b/new` into `(old, new)`.
fn parse_git_header(rest: &str) -> (String, String) {
    match rest.split_once(" b/") {
        Some((old, new)) => (clean_path(old), new.trim().trim_matches('"').to_owned()),
        None => (clean_path(rest), clean_path(rest)),
    }
}

/// Parses unified diff text. Unknown lines are ignored, so a partial
/// (truncated) diff still yields what it contains.
#[must_use]
pub fn parse_unified_diff(text: &str) -> ParsedDiff {
    let mut out = ParsedDiff::default();
    let mut header = CommitHeader::default();
    let mut has_header = false;
    // A blank line inside the message (git may print it without the
    // 4-space indent) only counts when more message follows.
    let mut pending_blank = false;
    let mut file: Option<DiffFile> = None;
    // Remaining old/new line counts of the open hunk.
    let (mut left_old, mut left_new) = (0_u32, 0_u32);
    let (mut next_old, mut next_new) = (0_u32, 0_u32);

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            out.files.extend(file.take());
            let (old_path, new_path) = parse_git_header(rest);
            file = Some(DiffFile {
                old_path,
                new_path,
                status: FileStatus::Modified,
                hunks: Vec::new(),
                added: 0,
                removed: 0,
            });
            left_old = 0;
            left_new = 0;
            continue;
        }
        let Some(current) = file.as_mut() else {
            // Preamble: the `git show` commit header.
            if let Some(hash) = line.strip_prefix("commit ") {
                has_header = true;
                header.hash = hash.split_whitespace().next().unwrap_or("").to_owned();
            } else if let Some(author) = line.strip_prefix("Author:") {
                header.author = author.trim().to_owned();
            } else if let Some(date) = line.strip_prefix("Date:") {
                header.date = date.trim().to_owned();
            } else if let Some(message) = line.strip_prefix("    ") {
                if std::mem::take(&mut pending_blank) {
                    header.message.push(String::new());
                }
                header.message.push(message.to_owned());
            } else if line.trim().is_empty() && !header.message.is_empty() {
                pending_blank = true;
            } else if line.contains("diff truncated") {
                out.notes.push(line.trim().to_owned());
            }
            continue;
        };
        // Inside an open hunk the leading character decides the role.
        if left_old > 0 || left_new > 0 {
            let (kind, body) = match line.chars().next() {
                Some('+') => (LineKind::Added, &line[1..]),
                Some('-') => (LineKind::Removed, &line[1..]),
                Some(' ') => (LineKind::Context, &line[1..]),
                // Some tools trim the lone space of an empty context line.
                None => (LineKind::Context, ""),
                Some('\\') => continue, // "\ No newline at end of file"
                Some(_) => {
                    left_old = 0;
                    left_new = 0;
                    continue;
                }
            };
            let (old_no, new_no) = match kind {
                LineKind::Context => {
                    left_old = left_old.saturating_sub(1);
                    left_new = left_new.saturating_sub(1);
                    let n = (Some(next_old), Some(next_new));
                    next_old += 1;
                    next_new += 1;
                    n
                }
                LineKind::Added => {
                    left_new = left_new.saturating_sub(1);
                    current.added += 1;
                    next_new += 1;
                    (None, Some(next_new - 1))
                }
                LineKind::Removed => {
                    left_old = left_old.saturating_sub(1);
                    current.removed += 1;
                    next_old += 1;
                    (Some(next_old - 1), None)
                }
            };
            if let Some(hunk) = current.hunks.last_mut() {
                hunk.lines.push(DiffLine {
                    kind,
                    text: body.to_owned(),
                    old_no,
                    new_no,
                });
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("@@ ") {
            let (ranges, section) = rest.split_once(" @@").unwrap_or((rest, ""));
            let mut parts = ranges.split_whitespace();
            if let (Some(old), Some(new)) = (
                parts.next().and_then(parse_range),
                parts.next().and_then(parse_range),
            ) {
                next_old = old.0;
                next_new = new.0;
                left_old = old.1;
                left_new = new.1;
                current.hunks.push(DiffHunk {
                    section: section.trim().to_owned(),
                    old_start: old.0,
                    new_start: new.0,
                    lines: Vec::new(),
                });
            }
        } else if line.starts_with("new file mode") {
            current.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            current.status = FileStatus::Deleted;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            current.status = FileStatus::Renamed;
            current.old_path = path.trim().to_owned();
        } else if let Some(path) = line.strip_prefix("rename to ") {
            current.status = FileStatus::Renamed;
            current.new_path = path.trim().to_owned();
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            current.status = FileStatus::Binary;
        } else if let Some(path) = line.strip_prefix("--- ") {
            if path != "/dev/null" {
                current.old_path = clean_path(path);
            }
        } else if let Some(path) = line.strip_prefix("+++ ") {
            if path != "/dev/null" {
                current.new_path = clean_path(path);
            }
        } else if line.contains("diff truncated") {
            out.notes.push(line.trim().to_owned());
        }
    }
    out.files.extend(file);
    if has_header {
        out.commit = Some(header);
    }
    if text.contains("diff truncated (output cap reached)") && out.notes.is_empty() {
        out.notes
            .push("… diff truncated (output cap reached)".to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: &str = "commit abc1234def\nAuthor: Ada <a@example.com>\nDate:   Wed Dec 17 10:00:00 2026 +0000\n\n    fix: thing\n\n    More words.\n\n a.rs | 3 ++-\n 1 file changed, 2 insertions(+), 1 deletion(-)\n\ndiff --git a/src/a.rs b/src/a.rs\nindex 111..222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,4 +10,5 @@ fn main() {\n keep\n-old\n+new\n+extra\n keep2\n\\ No newline at end of file\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\ndiff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n";

    #[test]
    fn commit_header_and_files_parse() {
        let diff = parse_unified_diff(SHOW);
        let commit = diff.commit.expect("header");
        assert_eq!(commit.hash, "abc1234def");
        assert!(commit.author.starts_with("Ada"));
        assert_eq!(commit.message, vec!["fix: thing", "", "More words."]);
        assert_eq!(diff.files.len(), 3);
        let a = &diff.files[0];
        assert_eq!(a.new_path, "src/a.rs");
        assert_eq!((a.added, a.removed), (2, 1));
        let hunk = &a.hunks[0];
        assert_eq!(hunk.section, "fn main() {");
        assert_eq!(hunk.lines.len(), 5);
        assert_eq!(hunk.lines[0].old_no, Some(10));
        assert_eq!(hunk.lines[0].new_no, Some(10));
        assert_eq!(hunk.lines[1].kind, LineKind::Removed);
        assert_eq!(
            (hunk.lines[1].old_no, hunk.lines[1].new_no),
            (Some(11), None)
        );
        assert_eq!(
            (hunk.lines[2].old_no, hunk.lines[2].new_no),
            (None, Some(11))
        );
        assert_eq!(
            (hunk.lines[4].old_no, hunk.lines[4].new_no),
            (Some(12), Some(13))
        );
        assert_eq!(diff.files[1].status, FileStatus::Binary);
        let gone = &diff.files[2];
        assert_eq!(gone.status, FileStatus::Deleted);
        assert_eq!(gone.display_path(), "gone.txt");
    }

    #[test]
    fn new_renamed_and_truncated_files() {
        let text = "diff --git a/old.rs b/new.rs\nsimilarity index 90%\nrename from old.rs\nrename to new.rs\n@@ -1,2 +1,2 @@\n a\n-b\n+c\ndiff --git a/dev/null b/fresh.txt\nnew file mode 100644\n--- /dev/null\n+++ b/fresh.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n\n… diff truncated (output cap reached)\n";
        let diff = parse_unified_diff(text);
        assert!(diff.commit.is_none());
        assert_eq!(diff.files[0].status, FileStatus::Renamed);
        assert_eq!(diff.files[0].new_path, "new.rs");
        assert_eq!(diff.files[1].status, FileStatus::Added);
        assert_eq!(diff.files[1].new_path, "fresh.txt");
        assert_eq!(diff.files[1].added, 2);
        assert_eq!(diff.notes, vec!["… diff truncated (output cap reached)"]);
    }

    #[test]
    fn empty_context_lines_and_garbage_are_tolerated() {
        let text = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n a\n\n-b\n+c\nnot a diff line\n";
        let diff = parse_unified_diff(text);
        let lines = &diff.files[0].hunks[0].lines;
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[1].kind, LineKind::Context);
        assert!(parse_unified_diff("just words").files.is_empty());
    }
}
