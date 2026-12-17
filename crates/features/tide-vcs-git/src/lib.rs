//! `git`-subprocess implementation of [`VcsProvider`] (see README).

#![forbid(unsafe_code)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tide_vcs_api::{
    ChangedFile, Commit, DiffTarget, VcsError, VcsProvider, is_safe_rev, parse_log_z,
    parse_numstat_z,
};

/// Hard cap on captured stdout per git invocation.
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
/// Wall-clock limit per git invocation.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Env vars kept for the child (everything else is dropped).
const ENV_ALLOW: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "XDG_CONFIG_HOME",
    "SYSTEMROOT",
];

/// Git provider rooted at a working directory (resolved lazily).
pub struct GitProvider {
    start: PathBuf,
    top: Mutex<Option<PathBuf>>,
}

struct Output {
    stdout: String,
    truncated: bool,
    code: Option<i32>,
}

impl GitProvider {
    /// No process is spawned here; the repo is located on first query.
    #[must_use]
    pub fn new(start: PathBuf) -> Self {
        Self {
            start,
            top: Mutex::new(None),
        }
    }

    fn top(&self) -> Result<PathBuf, VcsError> {
        let mut guard = self.top.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(top) = guard.as_ref() {
            return Ok(top.clone());
        }
        let out = run_git(&self.start, &["rev-parse", "--show-toplevel"])
            .map_err(|_| VcsError("git not found".to_owned()))?;
        if out.code != Some(0) {
            return Err(VcsError("not a git repository".to_owned()));
        }
        let top = PathBuf::from(out.stdout.trim());
        *guard = Some(top.clone());
        Ok(top)
    }

    fn git(&self, args: &[&str]) -> Result<Output, VcsError> {
        let top = self.top()?;
        run_git(&top, args).map_err(|e| VcsError(format!("git failed: {e}")))
    }

    fn has_head(&self) -> bool {
        self.git(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .is_ok_and(|o| o.code == Some(0))
    }
}

/// A path is safe to pass after `--`: non-empty, no NUL, not option-like,
/// and no `..` path *component* (names like `a..b.txt` are valid files).
fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && !path.starts_with('-')
        && !path.split(['/', '\\']).any(|part| part == "..")
}

/// How long a child may linger after closing stdout before it is killed.
const REAP_GRACE: Duration = Duration::from_millis(500);

fn run_git(cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .env_clear()
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "0")
        .args([
            "--no-pager",
            "-c",
            "core.quotepath=off",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for key in ENV_ALLOW {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let capped = Arc::new(AtomicBool::new(false));
    let capped_writer = Arc::clone(&capped);
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let mut truncated = false;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() + n > MAX_OUTPUT_BYTES {
                        buf.extend_from_slice(&chunk[..MAX_OUTPUT_BYTES - buf.len()]);
                        truncated = true;
                        capped_writer.store(true, Ordering::SeqCst);
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
        (buf, truncated)
    });
    let started = Instant::now();
    let code = loop {
        if let Some(status) = child.try_wait()? {
            break status.code();
        }
        if started.elapsed() > TIMEOUT || reader.is_finished() {
            // Timed out or the cap closed the pipe: stop the child. At a
            // plain EOF the child is exiting on its own: give it a moment
            // so a normal exit keeps its real status instead of a kill.
            if !capped.load(Ordering::SeqCst) && started.elapsed() <= TIMEOUT {
                let grace = Instant::now();
                while grace.elapsed() < REAP_GRACE {
                    if let Some(status) = child.try_wait()? {
                        let (bytes, truncated) = reader.join().unwrap_or_default();
                        return Ok(Output {
                            stdout: String::from_utf8_lossy(&bytes).into_owned(),
                            truncated,
                            code: status.code(),
                        });
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            break child.wait().ok().and_then(|s| s.code());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let (bytes, truncated) = reader.join().unwrap_or_default();
    Ok(Output {
        stdout: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
        code,
    })
}

impl VcsProvider for GitProvider {
    fn log(&self, skip: usize, limit: usize) -> Result<Vec<Commit>, VcsError> {
        // No up-front HEAD probe (an extra process per query): an
        // unborn branch makes `git log` fail, and only then is HEAD
        // checked to tell "no commits yet" from a real failure.
        let skip = format!("--skip={skip}");
        let max = format!("--max-count={}", limit.clamp(1, 500));
        let out = self.git(&[
            "log",
            "-z",
            &max,
            &skip,
            "--format=%H%x1f%an%x1f%at%x1f%s%x1f%(trailers:key=Co-Authored-By,valueonly,separator=%x2C )%x1f%D",
        ])?;
        if out.code != Some(0) && !out.truncated {
            if !self.has_head() {
                return Ok(Vec::new());
            }
            return Err(VcsError("git log failed".to_owned()));
        }
        Ok(parse_log_z(&out.stdout))
    }

    fn files(&self, target: &DiffTarget) -> Result<Vec<ChangedFile>, VcsError> {
        match target {
            DiffTarget::Commit(rev) => {
                if !is_safe_rev(rev) {
                    return Err(VcsError("invalid revision".to_owned()));
                }
                let out = self.git(&[
                    "diff-tree",
                    "--no-commit-id",
                    "--numstat",
                    "-r",
                    "-z",
                    "-M",
                    "--root",
                    "--no-ext-diff",
                    "--end-of-options",
                    rev,
                ])?;
                if out.code != Some(0) {
                    return Err(VcsError("git diff-tree failed".to_owned()));
                }
                Ok(parse_numstat_z(&out.stdout))
            }
            DiffTarget::Working => {
                // As in `log`: probe HEAD only when the diff fails.
                let out = self.git(&[
                    "diff",
                    "HEAD",
                    "--numstat",
                    "-z",
                    "-M",
                    "--no-ext-diff",
                    "--no-textconv",
                ])?;
                let mut files = if out.code == Some(0) || out.truncated || self.has_head() {
                    parse_numstat_z(&out.stdout)
                } else {
                    Vec::new()
                };
                let others = self.git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
                files.extend(
                    others
                        .stdout
                        .split('\0')
                        .filter(|p| !p.is_empty())
                        .map(|p| ChangedFile {
                            path: p.to_owned(),
                            added: None,
                            removed: None,
                            untracked: true,
                        }),
                );
                Ok(files)
            }
        }
    }

    fn diff(&self, target: &DiffTarget, path: &str) -> Result<String, VcsError> {
        if !safe_path(path) {
            return Err(VcsError("invalid path".to_owned()));
        }
        let out = match target {
            DiffTarget::Commit(rev) => {
                if !is_safe_rev(rev) {
                    return Err(VcsError("invalid revision".to_owned()));
                }
                self.git(&[
                    "show",
                    "--format=",
                    "-p",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "-M",
                    "--unified=3",
                    "--end-of-options",
                    rev,
                    "--",
                    path,
                ])?
            }
            DiffTarget::Working => {
                let tracked = if self.has_head() {
                    self.git(&[
                        "diff",
                        "HEAD",
                        "--no-color",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--unified=3",
                        "--",
                        path,
                    ])?
                } else {
                    Output {
                        stdout: String::new(),
                        truncated: false,
                        code: Some(0),
                    }
                };
                if tracked.stdout.is_empty() {
                    // Untracked: diff against /dev/null (exit 1 = differences).
                    self.git(&[
                        "diff",
                        "--no-index",
                        "--no-color",
                        "--no-ext-diff",
                        "--unified=3",
                        "--",
                        "/dev/null",
                        path,
                    ])?
                } else {
                    tracked
                }
            }
        };
        let mut text = out.stdout;
        if text.is_empty() {
            text = "(no textual changes)\n".to_owned();
        }
        if out.truncated {
            text.push_str("\n… diff truncated (output cap reached)\n");
        }
        Ok(text)
    }

    fn commit_diff(&self, rev: &str) -> Result<String, VcsError> {
        if !is_safe_rev(rev) {
            return Err(VcsError("invalid revision".to_owned()));
        }
        let out = self.git(&[
            "show",
            "--pretty=medium",
            "--stat",
            "-p",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "--unified=3",
            "--end-of-options",
            rev,
        ])?;
        if out.code != Some(0) && !out.truncated {
            return Err(VcsError("git show failed".to_owned()));
        }
        let mut text = out.stdout;
        if out.truncated {
            text.push_str("\n… diff truncated (output cap reached)\n");
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_available() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    fn sh(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .stdout(Stdio::null())
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn log_files_diff_and_working_changes() {
        if !git_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "tide-vcs-git-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        sh(&dir, &["init", "-q"]);
        let provider = GitProvider::new(dir.clone());
        assert!(provider.log(0, 10).expect("log").is_empty(), "no HEAD yet");
        std::fs::write(dir.join("a.txt"), "one\n").expect("write");
        // Unborn branch: the new file shows as untracked, no error.
        let work = provider.files(&DiffTarget::Working).expect("working files");
        assert_eq!(work.len(), 1);
        assert!(work[0].untracked);
        sh(&dir, &["add", "."]);
        sh(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").expect("write");
        sh(&dir, &["commit", "-q", "-am", "second"]);
        let log = provider.log(0, 10).expect("log");
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].subject, "second");
        let target = DiffTarget::Commit(log[0].hash.clone());
        let files = provider.files(&target).expect("files");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].added, Some(1));
        let diff = provider.diff(&target, "a.txt").expect("diff");
        assert!(diff.contains("+two"));
        // Root commit lists its files too.
        let root = DiffTarget::Commit(log[1].hash.clone());
        assert_eq!(provider.files(&root).expect("root files").len(), 1);
        // Working changes: one modified, one untracked.
        std::fs::write(dir.join("a.txt"), "changed\n").expect("write");
        std::fs::write(dir.join("new.txt"), "n\n").expect("write");
        let work = provider.files(&DiffTarget::Working).expect("work");
        assert!(work.iter().any(|f| f.path == "a.txt" && !f.untracked));
        assert!(work.iter().any(|f| f.path == "new.txt" && f.untracked));
        let untracked = provider
            .diff(&DiffTarget::Working, "new.txt")
            .expect("diff");
        assert!(untracked.contains("+n"));
        let whole = provider.commit_diff(&log[0].hash).expect("commit diff");
        assert!(
            whole.contains("second") && whole.contains("+two"),
            "{whole}"
        );
        assert!(whole.contains("a.txt"), "stat lists the file");
        assert!(provider.commit_diff("--output=x").is_err());
        assert!(provider.diff(&target, "../etc/passwd").is_err());
        assert!(
            provider
                .files(&DiffTarget::Commit("--output=x".into()))
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_a_repo_is_an_error_not_a_panic() {
        if !git_available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("tide-vcs-norepo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let provider = GitProvider::new(dir.clone());
        // A temp dir inside an unrelated repo would succeed; only assert no panic.
        let _ = provider.log(0, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_path_rejects_only_real_traversal() {
        for ok in [
            "a.txt",
            "src/lib.rs",
            "a..b.txt",
            "v1..v2/notes.md",
            "..foo",
            "foo..",
        ] {
            assert!(safe_path(ok), "{ok}");
        }
        for bad in [
            "../etc/passwd",
            "a/../b",
            "..",
            "a/..",
            "",
            "-rf",
            "a\0b",
            "..\\x",
        ] {
            assert!(!safe_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_normally_exiting_child_keeps_its_exit_status() {
        // `git --version` closes stdout and exits 0: it must not be killed.
        let dir = std::env::temp_dir();
        for _ in 0..20 {
            let out = run_git(&dir, &["--version"]).expect("run");
            assert_eq!(out.code, Some(0));
            assert!(out.stdout.starts_with("git version"));
        }
    }
}
