//! GitHub author/avatar lookups for the commit viewer (see README).

#![forbid(unsafe_code)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tide_vcs_api::{AvatarImage, CommitAuthor, VcsError};

/// Avatar edge (pixels) requested and decoded.
const AVATAR_PX: u32 = 64;
/// Cap on an avatar download.
const MAX_AVATAR_BYTES: usize = 512 * 1024;
/// Cap on `gh` stdout (100 commits is a few KiB).
const MAX_GH_BYTES: usize = 256 * 1024;
/// How long a child may linger after closing stdout before it is killed.
const REAP_GRACE: Duration = Duration::from_millis(500);
const TIMEOUT: Duration = Duration::from_secs(12);
const AVATAR_HOST_PREFIX: &str = "https://avatars.githubusercontent.com/";

/// Env vars the children may see (everything else is dropped).
const ENV_ALLOW: &[&str] = &["PATH", "HOME", "USER", "LANG", "TMPDIR", "XDG_CONFIG_HOME"];
/// Extra env `gh` needs to authenticate the way the user already does.
const GH_ENV_ALLOW: &[&str] = &["GH_TOKEN", "GITHUB_TOKEN", "GH_HOST", "GH_CONFIG_DIR"];

/// GitHub lookups rooted at a repository directory.
pub struct GithubSource {
    start: PathBuf,
    /// Cached `(owner, repo, head)` of the checkout (`None` = not GitHub).
    repo: Mutex<Option<Option<(String, String)>>>,
}

impl GithubSource {
    /// No process runs here; everything is resolved on first use.
    #[must_use]
    pub fn new(start: PathBuf) -> Self {
        Self {
            start,
            repo: Mutex::new(None),
        }
    }

    fn repo(&self) -> Option<(String, String)> {
        let mut guard = self.repo.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(known) = guard.as_ref() {
            return known.clone();
        }
        let found = run(
            "git",
            &["remote", "get-url", "origin"],
            &self.start,
            &[],
            4096,
        )
        .ok()
        .and_then(|out| parse_github_remote(out.trim()));
        *guard = Some(found.clone());
        found
    }

    /// Authors of the log page `skip..skip + limit` of `HEAD`.
    pub fn authors(&self, skip: usize, limit: usize) -> Result<Vec<CommitAuthor>, VcsError> {
        let Some((owner, repo)) = self.repo() else {
            return Ok(Vec::new());
        };
        let head = run("git", &["rev-parse", "HEAD"], &self.start, &[], 128)
            .map_err(VcsError)?
            .trim()
            .to_owned();
        if head.len() < 7 || !head.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(Vec::new());
        }
        let per_page = limit.clamp(1, 100);
        let page = skip / per_page + 1;
        let endpoint = format!("repos/{owner}/{repo}/commits");
        let out = run(
            "gh",
            &[
                "api",
                "-X",
                "GET",
                &endpoint,
                "-f",
                &format!("per_page={per_page}"),
                "-f",
                &format!("page={page}"),
                "-f",
                &format!("sha={head}"),
                "--jq",
                ".[] | [.sha, (.author.login // \"\"), (.author.avatar_url // \"\")] | @tsv",
            ],
            &self.start,
            GH_ENV_ALLOW,
            MAX_GH_BYTES,
        )
        .map_err(VcsError)?;
        Ok(parse_authors_tsv(&out))
    }

    /// Fetches, decodes and circle-masks one avatar.
    pub fn avatar(&self, url: &str) -> Result<AvatarImage, VcsError> {
        let url = avatar_request_url(url).ok_or_else(|| VcsError("invalid avatar url".into()))?;
        let cache_file = cache_path(&url);
        let (bytes, cached) = match cache_file.as_deref().and_then(read_fresh) {
            Some(bytes) => (bytes, true),
            None => (curl_bytes(&url).map_err(VcsError)?, false),
        };
        let image = tide_image::load_scaled_bytes(&bytes, None, AVATAR_PX, AVATAR_PX)
            .map_err(|e| VcsError(format!("avatar decode failed: {e}")))?;
        let (width, height) = (image.width, image.height);
        if !cached && let Some(file) = &cache_file {
            write_cache(file, &bytes);
        }
        let mut rgba = image.rgba;
        circle_mask(&mut rgba, width, height);
        Ok(AvatarImage {
            width,
            height,
            rgba,
        })
    }
}

/// `(owner, repo)` of a `github.com` remote URL.
#[must_use]
pub fn parse_github_remote(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.strip_prefix("git://github.com/"))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, repo) = rest.split_once('/')?;
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    (valid(owner) && valid(repo)).then(|| (owner.to_owned(), repo.to_owned()))
}

/// Parses `sha<TAB>login<TAB>avatar_url` lines; rows without an account
/// (empty login) or with a foreign avatar host are dropped.
#[must_use]
pub fn parse_authors_tsv(output: &str) -> Vec<CommitAuthor> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (sha, login, url) = (fields.next()?, fields.next()?, fields.next()?);
            let login_ok = !login.is_empty()
                && login.len() <= 64
                && login
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '[' | ']'));
            let sha_ok = sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit());
            (login_ok && sha_ok && avatar_request_url(url).is_some()).then(|| CommitAuthor {
                sha: sha.to_ascii_lowercase(),
                login: login.to_owned(),
                avatar_url: url.to_owned(),
            })
        })
        .collect()
}

/// The exact URL to fetch for `url`, or `None` unless it is an avatar on
/// GitHub's avatar host (`/u/<id>`, `/in/<id>` or `/ml/<id>`).
#[must_use]
pub fn avatar_request_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix(AVATAR_HOST_PREFIX)?;
    let path = rest.split('?').next()?;
    let (kind, id) = path.split_once('/')?;
    let id_ok = !id.is_empty() && id.len() <= 20 && id.chars().all(|c| c.is_ascii_digit());
    (matches!(kind, "u" | "in" | "ml") && id_ok)
        .then(|| format!("{AVATAR_HOST_PREFIX}{kind}/{id}?s={AVATAR_PX}&v=4"))
}

/// How long a cached avatar is trusted.
const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

/// `<cache dir>/tide/avatars/<kind>-<id>` for a validated avatar URL.
fn cache_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix(AVATAR_HOST_PREFIX)?;
    let (kind, id) = rest.split('?').next()?.split_once('/')?;
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            Some(if cfg!(target_os = "macos") {
                home.join("Library/Caches")
            } else {
                home.join(".cache")
            })
        })?;
    Some(base.join("tide/avatars").join(format!("{kind}-{id}")))
}

/// The cached bytes when the file exists, is small and is not stale.
fn read_fresh(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    let age = meta.modified().ok()?.elapsed().unwrap_or(Duration::MAX);
    if age > CACHE_TTL || meta.len() > MAX_AVATAR_BYTES as u64 {
        return None;
    }
    std::fs::read(path).ok()
}

/// Best-effort atomic write (errors are ignored: the cache is optional).
fn write_cache(path: &Path, bytes: &[u8]) {
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Makes the corners transparent (anti-aliased circle).
fn circle_mask(rgba: &mut [u8], width: u32, height: u32) {
    let (cx, cy) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let radius = cx.min(cy);
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = (f64::from(x) + 0.5 - cx, f64::from(y) + 0.5 - cy);
            let edge = radius - (dx * dx + dy * dy).sqrt();
            let coverage = edge.clamp(0.0, 1.0);
            let index = ((y * width + x) * 4 + 3) as usize;
            if let Some(alpha) = rgba.get_mut(index) {
                *alpha = (f64::from(*alpha) * coverage).round() as u8;
            }
        }
    }
}

fn scrubbed(command: &mut Command, extra: &[&str]) {
    command.env_clear();
    for key in ENV_ALLOW.iter().chain(extra.iter()) {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
}

/// Runs `program` with argv only, capped stdout, a timeout, and a
/// scrubbed environment. Returns stdout as text on exit status 0.
fn run(
    program: &str,
    args: &[&str],
    cwd: &Path,
    extra_env: &[&str],
    cap: usize,
) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    scrubbed(&mut command, extra_env);
    let bytes = collect(command, cap, &format!("{program} failed"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Spawns `command`, reading at most `cap` stdout bytes within [`TIMEOUT`].
fn collect(mut command: Command, cap: usize, failure: &str) -> Result<Vec<u8>, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| failure.to_owned())?;
    let mut stdout = child.stdout.take().ok_or_else(|| failure.to_owned())?;
    let capped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let capped_writer = std::sync::Arc::clone(&capped);
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => return (buf, false),
                Ok(n) => {
                    if buf.len() + n > cap {
                        capped_writer.store(true, std::sync::atomic::Ordering::SeqCst);
                        return (buf, true);
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
        }
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|_| failure.to_owned())? {
            break Some(status);
        }
        if started.elapsed() > TIMEOUT || reader.is_finished() {
            // At a plain EOF the child is exiting by itself: let it keep
            // its real status. Kill on timeout or when the cap tripped.
            if !capped.load(std::sync::atomic::Ordering::SeqCst) && started.elapsed() <= TIMEOUT {
                let grace = Instant::now();
                while grace.elapsed() < REAP_GRACE {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if matches!(child.try_wait(), Ok(Some(_))) {
                break child.wait().ok();
            }
            let _ = child.kill();
            break child.wait().ok();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let (bytes, overflow) = reader.join().map_err(|_| failure.to_owned())?;
    match status {
        Some(status) if status.success() && !overflow => Ok(bytes),
        _ => Err(failure.to_owned()),
    }
}

/// Hardened `curl` download of one already-validated avatar URL.
fn curl_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut command = Command::new("curl");
    command.args([
        "-q",
        "--silent",
        "--show-error",
        "--fail",
        "--max-redirs",
        "0",
        "--proto",
        "=https",
        "--max-time",
        "8",
        "--max-filesize",
        &MAX_AVATAR_BYTES.to_string(),
        "--",
        url,
    ]);
    scrubbed(&mut command, &[]);
    collect(command, MAX_AVATAR_BYTES, "avatar download failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_parse_only_for_github() {
        let ok = Some(("bethropolis".to_owned(), "tide".to_owned()));
        assert_eq!(
            parse_github_remote("https://github.com/bethropolis/tide.git"),
            ok
        );
        assert_eq!(
            parse_github_remote("git@github.com:bethropolis/tide.git"),
            ok
        );
        assert_eq!(
            parse_github_remote("ssh://git@github.com/bethropolis/tide"),
            ok
        );
        assert_eq!(parse_github_remote("https://gitlab.com/a/b.git"), None);
        assert_eq!(parse_github_remote("https://github.com/a/../b"), None);
        assert_eq!(parse_github_remote("https://github.com/a/b c"), None);
        assert_eq!(parse_github_remote("https://github.com/onlyowner"), None);
    }

    #[test]
    fn authors_tsv_keeps_only_linked_accounts_on_the_avatar_host() {
        let tsv = "AAAAAAA1\tbethropolis\thttps://avatars.githubusercontent.com/u/123?v=4\n\
                   bbbbbbb2\t\t\n\
                   ccccccc3\tevil\thttps://evil.example/u/1\n\
                   ddddddd4\tbot[bot]\thttps://avatars.githubusercontent.com/in/15368?v=4\n\
                   garbage\n";
        let authors = parse_authors_tsv(tsv);
        assert_eq!(authors.len(), 2, "{authors:?}");
        assert_eq!(authors[0].sha, "aaaaaaa1");
        assert_eq!(authors[0].login, "bethropolis");
        assert_eq!(authors[1].login, "bot[bot]");
    }

    #[test]
    fn avatar_urls_are_rebuilt_from_validated_parts() {
        assert_eq!(
            avatar_request_url("https://avatars.githubusercontent.com/u/123?v=4&x=%0a"),
            Some("https://avatars.githubusercontent.com/u/123?s=64&v=4".to_owned())
        );
        for bad in [
            "http://avatars.githubusercontent.com/u/1",
            "https://avatars.githubusercontent.com/u/1/../../x",
            "https://avatars.githubusercontent.com/u/abc",
            "https://avatars.githubusercontent.com/x/1",
            "https://avatars.githubusercontent.com.evil.io/u/1",
            "--output=/tmp/x",
            "",
        ] {
            assert_eq!(avatar_request_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn circle_mask_clears_corners_and_keeps_the_centre() {
        let (w, h) = (16_u32, 16_u32);
        let mut rgba = vec![255_u8; (w * h * 4) as usize];
        circle_mask(&mut rgba, w, h);
        let alpha = |x: u32, y: u32| rgba[((y * w + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(w - 1, h - 1), 0);
        assert_eq!(alpha(w / 2, h / 2), 255);
    }

    #[test]
    fn cache_paths_come_from_validated_parts_and_roundtrip() {
        let url = "https://avatars.githubusercontent.com/u/42?s=64&v=4";
        let path = cache_path(url).expect("path");
        assert!(path.ends_with("tide/avatars/u-42"), "{path:?}");
        let dir = std::env::temp_dir().join(format!("tide-av-{}", std::process::id()));
        let file = dir.join("x/u-1");
        assert!(read_fresh(&file).is_none());
        write_cache(&file, b"abc");
        assert_eq!(read_fresh(&file).as_deref(), Some(&b"abc"[..]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Live check against GitHub (needs network and `gh`): `cargo test -p
    /// tide-vcs-github -- --ignored`.
    #[test]
    #[ignore = "network"]
    fn live_authors_and_avatar() {
        let source = GithubSource::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        let authors = source.authors(0, 5).expect("authors");
        assert!(!authors.is_empty());
        let image = source.avatar(&authors[0].avatar_url).expect("avatar");
        assert!(image.width > 8 && image.rgba.len() == (image.width * image.height * 4) as usize);
    }
}
