//! `curl`-subprocess implementation of [`BadgeFetcher`].
//!
//! Per `docs/plans/badges-and-html-headers.md` §4 this is the decided
//! mechanism for dynamic badges: no HTTP crate, and no shell —
//! `curl` is spawned with an argv vector only:
//!
//! ```text
//! curl -q --silent --show-error --fail --max-redirs 0 --proto =https \
//!      --max-time <secs> --max-filesize 65536 \
//!      --header "Accept: application/json" -- https://<host><json_path>
//! ```
//!
//! `-q` must be the first option: it disables `~/.curlrc`, so a local
//! curlrc cannot inject `--insecure`/`--output` etc. The child also
//! runs with a scrubbed environment (only a small allowlist of safe
//! variables), so proxy/`LD_*`/curl-specific variables cannot weaken
//! the request. stdout/stderr are read with hard byte caps (child
//! killed on overflow) rather than trusting `Command::output()`.
//!
//! Safety properties, all enforced *before* any process is spawned:
//! - https only (`--proto =https` and the URL is built by us);
//! - the host must be on this fetcher's allow-list;
//! - the path must match `[A-Za-z0-9/_.-]`, start with `/`, end with
//!   `.json`, and contain no `..`/`.`/empty segments — so no query,
//!   credentials, or shell/argv metacharacters can ever appear (the
//!   `--` separator is belt-and-braces);
//! - redirects are failures (`--max-redirs 0`): a 3xx could move the
//!   request off the allow-listed host, and curl cannot pin a host
//!   across redirects;
//! - the body is capped at 64 KiB before parsing (also via
//!   `--max-filesize`), and label/message are sanitised (ANSI/OSC and
//!   control characters stripped, ≤ 64 chars) before they can reach
//!   a terminal.

#![forbid(unsafe_code)]

use std::io::Read;
use std::process::{Command, Stdio};

use tide_badge::{parse_color, sanitize_badge_text};
use tide_badge_api::{BadgeFetcher, FetchError, FetchedBadge};

/// Maximum accepted response-body size, enforced pre-parse (and via
/// curl's `--max-filesize`). Badge JSON is a few hundred bytes; the
/// cap exists so a hostile/broken endpoint cannot make us buffer or
/// parse unbounded input.
pub const MAX_BODY_BYTES: usize = 65_536;

/// Cap on collected curl stderr bytes (display-only error detail).
const MAX_STDERR_BYTES: usize = 8_192;

/// Default per-fetch timeout in seconds (`--max-time`).
pub const DEFAULT_TIMEOUT_SECS: u64 = 5;

/// A [`BadgeFetcher`] backed by the system `curl` binary.
///
/// The allow-list is configuration (policy lives in the app/config
/// layer — this crate only enforces the list it is given). Provider
/// selection belongs in `tide-bootstrap`.
#[derive(Debug, Clone)]
pub struct CurlBadgeFetcher {
    allowed_hosts: Vec<String>,
    timeout_secs: u64,
}

impl Default for CurlBadgeFetcher {
    /// Allow-list `["img.shields.io"]`, timeout [`DEFAULT_TIMEOUT_SECS`].
    fn default() -> Self {
        Self::new(["img.shields.io"], DEFAULT_TIMEOUT_SECS)
    }
}

impl CurlBadgeFetcher {
    /// Creates a fetcher for `allowed_hosts` (normalised to
    /// lowercase) with a per-fetch timeout; a timeout of `0` selects
    /// [`DEFAULT_TIMEOUT_SECS`].
    #[must_use]
    pub fn new(
        allowed_hosts: impl IntoIterator<Item = impl Into<String>>,
        timeout_secs: u64,
    ) -> Self {
        Self {
            allowed_hosts: allowed_hosts
                .into_iter()
                .map(|h| h.into().trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            timeout_secs: if timeout_secs == 0 {
                DEFAULT_TIMEOUT_SECS
            } else {
                timeout_secs
            },
        }
    }

    /// Validates `<host>`/`<json_path>` and builds the exact curl
    /// argv (program name first). This is the single gate every fetch
    /// goes through; unit tests pin its output without spawning.
    ///
    /// # Errors
    /// [`FetchError::InvalidRequest`] if the host is not allow-listed
    /// or well-formed, or the path fails the §4 charset/shape rules.
    pub fn build_argv(&self, host: &str, json_path: &str) -> Result<Vec<String>, FetchError> {
        let host = validate_host(host, &self.allowed_hosts)?;
        let path = validate_json_path(json_path)?;
        let url = format!("https://{host}{path}");
        Ok(self.base_argv(url, Some("application/json")))
    }

    /// Like [`Self::build_argv`] for a GitHub workflow `badge.svg`
    /// text fetch: the path must end `/badge.svg` (≥3 segments) in
    /// the same validated charset, and no JSON `Accept` header is
    /// sent (plain text fetch). Unit tests pin the argv; nothing is
    /// spawned here.
    ///
    /// # Errors
    /// [`FetchError::InvalidRequest`] on any validation failure.
    pub fn build_text_argv(&self, host: &str, path: &str) -> Result<Vec<String>, FetchError> {
        let host = validate_host(host, &self.allowed_hosts)?;
        let path = validate_svg_path(path)?;
        let url = format!("https://{host}{path}");
        Ok(self.base_argv(url, None))
    }

    /// Shared argv skeleton for both fetch kinds (`accept` is the
    /// optional `Accept:` header value).
    fn base_argv(&self, url: String, accept: Option<&str>) -> Vec<String> {
        let mut argv = vec![
            "curl".to_string(),
            "-q".to_string(),
            "--silent".to_string(),
            "--show-error".to_string(),
            "--fail".to_string(),
            "--max-redirs".to_string(),
            "0".to_string(),
            "--proto".to_string(),
            "=https".to_string(),
            "--max-time".to_string(),
            self.timeout_secs.to_string(),
            "--max-filesize".to_string(),
            MAX_BODY_BYTES.to_string(),
        ];
        if let Some(accept) = accept {
            argv.push("--header".to_string());
            argv.push(format!("Accept: {accept}"));
        }
        argv.push("--".to_string());
        argv.push(url);
        argv
    }

    /// Runs a validated argv and returns the stdout body (shared by
    /// the JSON and text fetches). The child environment is scrubbed
    /// to an allowlist, and both streams are read with hard caps so a
    /// slow/oversized response cannot make us buffer unboundedly even
    /// if curl's `--max-filesize` is bypassed.
    fn run_curl(&self, argv: &[String]) -> Result<Vec<u8>, FetchError> {
        let Some((program, args)) = argv.split_first() else {
            return Err(FetchError::Failed("empty curl argv".to_string()));
        };
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();
        // Preserve only what curl genuinely needs (program lookup,
        // home-independent default paths, and system CA overrides
        // some distributions rely on). Proxy variables, LD_* and
        // CURL_* environment configuration are deliberately dropped.
        for name in ["PATH", "HOME", "TMPDIR", "SSL_CERT_FILE", "SSL_CERT_DIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(FetchError::Failed("curl not found".to_string()));
            }
            Err(e) => {
                return Err(FetchError::Failed(format!("failed to run curl: {e}")));
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        // Drain stderr on a helper thread while stdout is read with
        // the cap below, so a chatty stderr can never fill its pipe
        // and deadlock the child.
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(stderr) = stderr {
                let _ = stderr
                    .take((MAX_STDERR_BYTES + 1) as u64)
                    .read_to_end(&mut buf);
            }
            buf
        });
        let mut body = Vec::new();
        let read_result = match stdout {
            Some(mut stdout) => stdout
                .by_ref()
                .take((MAX_BODY_BYTES + 1) as u64)
                .read_to_end(&mut body),
            None => Ok(0),
        };
        if read_result.is_err() || body.len() > MAX_BODY_BYTES {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            return Err(if body.len() > MAX_BODY_BYTES {
                FetchError::Failed("response too large".to_string())
            } else {
                FetchError::Failed("failed to read curl stdout".to_string())
            });
        }
        let status = child
            .wait()
            .map_err(|e| FetchError::Failed(format!("failed to wait for curl: {e}")))?;
        let stderr = stderr_handle.join().unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr);
            let detail = sanitize_badge_text(stderr.trim());
            let detail: String = detail.chars().take(200).collect();
            return Err(FetchError::Failed(if detail.is_empty() {
                format!("curl exited with {status}")
            } else {
                format!("curl exited with {status}: {detail}")
            }));
        }
        Ok(body)
    }
}

impl BadgeFetcher for CurlBadgeFetcher {
    /// Runs the validated curl argv (blocking — call from a worker
    /// thread) and parses the JSON body.
    ///
    /// # Errors
    /// - [`FetchError::InvalidRequest`] — validation failed; nothing
    ///   was spawned.
    /// - [`FetchError::Failed`] — `curl` missing (`"curl not found"`),
    ///   non-zero exit (HTTP error or redirect), or oversized body.
    /// - [`FetchError::InvalidResponse`] — body is not usable badge
    ///   JSON.
    fn fetch(&self, host: &str, json_path: &str) -> Result<FetchedBadge, FetchError> {
        let argv = self.build_argv(host, json_path)?;
        let body = self.run_curl(&argv)?;
        parse_badge_json(&body)
    }

    /// Runs the validated text argv (blocking — call from a worker
    /// thread) and returns the body as UTF-8 text. The caller parses
    /// it (`tide_badge::parse_github_workflow_svg`); this crate only
    /// enforces the allow-list, path shape, and the 64 KiB cap.
    ///
    /// # Errors
    /// Same taxonomy as [`Self::fetch`], plus
    /// [`FetchError::InvalidResponse`] for a non-UTF-8 body.
    fn fetch_text(&self, host: &str, path: &str) -> Result<String, FetchError> {
        let argv = self.build_text_argv(host, path)?;
        let body = self.run_curl(&argv)?;
        String::from_utf8(body)
            .map_err(|_| FetchError::InvalidResponse("badge SVG is not UTF-8".to_string()))
    }
}

fn validate_host(host: &str, allowed_hosts: &[String]) -> Result<String, FetchError> {
    let invalid = |why: &str| FetchError::InvalidRequest(format!("host {host:?}: {why}"));
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err(invalid("empty or too long"));
    }
    if host.contains(['@', ':', '/', '%', '_', '?', '#', '\\'])
        || host.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid("forbidden character"));
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return Err(invalid("malformed label"));
        }
    }
    if !allowed_hosts.iter().any(|h| h == &host) {
        return Err(invalid("not on the allow-list"));
    }
    Ok(host)
}

/// Validates a `badge.svg` text-fetch path: same charset/shape
/// rules as [`validate_json_path`], plus a `/badge.svg` tail with at
/// least three segments (mirrors the recognition rule in
/// `tide_badge::parse_badge_url`).
fn validate_svg_path(path: &str) -> Result<String, FetchError> {
    let invalid = |why: &str| FetchError::InvalidRequest(format!("svg path {path:?}: {why}"));
    if path.is_empty() || path.len() > 2048 {
        return Err(invalid("empty or too long"));
    }
    if !path.starts_with('/') || !path.ends_with("/badge.svg") {
        return Err(invalid("must start with / and end with /badge.svg"));
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'.' | b'-'))
    {
        return Err(invalid("character outside [A-Za-z0-9/_.-]"));
    }
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    if segments.len() < 3
        || segments
            .iter()
            .any(|seg| seg.is_empty() || *seg == "." || *seg == "..")
    {
        return Err(invalid("needs >=3 segments, no empty/. /.. segment"));
    }
    Ok(path.to_string())
}

fn validate_json_path(json_path: &str) -> Result<String, FetchError> {
    let invalid = |why: &str| FetchError::InvalidRequest(format!("json path {json_path:?}: {why}"));
    if json_path.is_empty() || json_path.len() > 2048 {
        return Err(invalid("empty or too long"));
    }
    if !json_path.starts_with('/') {
        return Err(invalid("must start with /"));
    }
    if !json_path.ends_with(".json") {
        return Err(invalid("must end with .json"));
    }
    if !json_path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'.' | b'-'))
    {
        return Err(invalid("character outside [A-Za-z0-9/_.-]"));
    }
    if json_path
        .split('/')
        .skip(1)
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(invalid("empty, . or .. segment"));
    }
    Ok(json_path.to_string())
}

/// Parses a badge JSON body into a [`FetchedBadge`].
///
/// The body is size-capped *before* parsing. Fields use
/// `#[serde(default)]` and unknown fields are ignored (shields adds
/// fields such as `schemaVersion`/`value`). Label/message are
/// sanitised and capped at 64 chars; an unknown colour string maps
/// to `None` (caller keeps its default/override). An empty message
/// after sanitising is an invalid response.
///
/// # Errors
/// [`FetchError::Failed`] if the body exceeds [`MAX_BODY_BYTES`];
/// [`FetchError::InvalidResponse`] for malformed JSON or an empty
/// message.
pub fn parse_badge_json(body: &[u8]) -> Result<FetchedBadge, FetchError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(FetchError::Failed("response too large".to_string()));
    }
    #[derive(serde::Deserialize)]
    struct RawBadgeJson {
        #[serde(default)]
        label: String,
        #[serde(default)]
        message: String,
        #[serde(default)]
        color: Option<String>,
    }
    let raw: RawBadgeJson = serde_json::from_slice(body)
        .map_err(|e| FetchError::InvalidResponse(format!("malformed badge JSON: {e}")))?;
    let message = sanitize_badge_text(&raw.message);
    if message.is_empty() {
        return Err(FetchError::InvalidResponse(
            "empty message after sanitising".to_string(),
        ));
    }
    Ok(FetchedBadge {
        label: sanitize_badge_text(&raw.label),
        message,
        color: raw.color.as_deref().and_then(parse_color),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetcher() -> CurlBadgeFetcher {
        CurlBadgeFetcher::new(["img.shields.io", "badgen.net"], 7)
    }

    #[test]
    fn argv_is_exact() {
        let argv = fetcher()
            .build_argv("img.shields.io", "/github/v/tag/bethropolis/podbox.json")
            .expect("valid argv");
        assert_eq!(
            argv,
            [
                "curl",
                "-q",
                "--silent",
                "--show-error",
                "--fail",
                "--max-redirs",
                "0",
                "--proto",
                "=https",
                "--max-time",
                "7",
                "--max-filesize",
                "65536",
                "--header",
                "Accept: application/json",
                "--",
                "https://img.shields.io/github/v/tag/bethropolis/podbox.json",
            ]
        );
    }

    #[test]
    fn argv_defaults_timeout_when_zero() {
        let f = CurlBadgeFetcher::new(["img.shields.io"], 0);
        let argv = f
            .build_argv("img.shields.io", "/github/v/tag/o/r.json")
            .expect("valid argv");
        let pos = argv.iter().position(|a| a == "--max-time").expect("flag");
        assert_eq!(argv[pos + 1], DEFAULT_TIMEOUT_SECS.to_string());
    }

    #[test]
    fn hostile_inputs_rejected_without_spawning() {
        // build_argv is the pre-spawn gate: every case must error
        // there, i.e. no argv (hence no process) is ever produced.
        let f = fetcher();
        let cases: &[(&str, &str)] = &[
            ("evil.example", "/github/v/tag/o/r.json"), // not allow-listed
            ("img.shields.io@evil.example", "/x.json"), // userinfo trick
            ("img.shields.io:443", "/x.json"),          // port trick
            ("IMG.SHIELDS.IO.evil.example", "/x.json"),
            ("img.shields.io", "/github/v/tag/o/r"), // no .json
            ("img.shields.io", "/github/v/tag/o/r.json?x=1"), // query
            ("img.shields.io", "/github/v/tag/o/r.json#frag"), // fragment
            ("img.shields.io", "/../etc/passwd.json"), // traversal
            ("img.shields.io", "/github//tag/o/r.json"), // empty segment
            ("img.shields.io", "github/v/tag/o/r.json"), // no leading /
            ("img.shields.io", "/github/v/tag/o/r;x.json"), // bad charset
            ("img.shields.io", "/github/v/tag/o/r y.json"), // space
            ("img.shields.io", "/github/v/tag/o/%72.json"), // percent
            ("img.shields.io", "/github/v/tag/o/r.json\n"), // control
            ("", "/x.json"),
            ("img.shields.io", ""),
        ];
        for (host, path) in cases {
            assert!(
                matches!(f.build_argv(host, path), Err(FetchError::InvalidRequest(_))),
                "must reject host={host:?} path={path:?}"
            );
            // And the trait entry point fails the same way, pre-spawn.
            assert!(matches!(
                f.fetch(host, path),
                Err(FetchError::InvalidRequest(_))
            ));
        }
    }

    #[test]
    fn host_match_is_case_insensitive() {
        let argv = fetcher()
            .build_argv("IMG.Shields.IO", "/npm/v/react.json")
            .expect("case-insensitive host");
        assert_eq!(
            argv.last().map(String::as_str),
            Some("https://img.shields.io/npm/v/react.json")
        );
    }

    #[test]
    fn parse_valid_json_with_unknown_fields() {
        let body = br#"{"label":"tag","message":"v0.10.0","color":"orange","schemaVersion":1,"value":"v0.10.0"}"#;
        let got = parse_badge_json(body).expect("valid badge json");
        assert_eq!(got.label, "tag");
        assert_eq!(got.message, "v0.10.0");
        assert_eq!(got.color, Some((0xfe, 0x7d, 0x37)));
    }

    #[test]
    fn parse_missing_fields_default() {
        let got = parse_badge_json(br#"{"message":"ok"}"#).expect("missing fields default");
        assert_eq!(got.label, "");
        assert_eq!(got.message, "ok");
        assert_eq!(got.color, None);
        // Unknown colour name -> None (caller applies its default).
        let got =
            parse_badge_json(br#"{"message":"ok","color":"chartreuse"}"#).expect("unknown colour");
        assert_eq!(got.color, None);
        // Hex colour through the shields table.
        let got = parse_badge_json(br##"{"message":"ok","color":"#abc123"}"##).expect("hex colour");
        assert_eq!(got.color, Some((0xab, 0xc1, 0x23)));
    }

    #[test]
    fn parse_rejects_malformed_and_empty_message() {
        assert!(matches!(
            parse_badge_json(b"not json"),
            Err(FetchError::InvalidResponse(_))
        ));
        assert!(matches!(
            parse_badge_json(br#"{"label":"x"}"#),
            Err(FetchError::InvalidResponse(_))
        ));
        assert!(matches!(
            parse_badge_json(b""),
            Err(FetchError::InvalidResponse(_))
        ));
    }

    #[test]
    fn parse_rejects_oversized_body_pre_parse() {
        // Oversized *and* otherwise-valid JSON: the cap fires first.
        let mut body = br#"{"message":""#.to_vec();
        body.extend(std::iter::repeat_n(b'x', MAX_BODY_BYTES));
        body.extend(br#" "}"#);
        assert!(body.len() > MAX_BODY_BYTES);
        assert!(matches!(
            parse_badge_json(&body),
            Err(FetchError::Failed(ref why)) if why.contains("too large")
        ));
    }

    #[test]
    fn text_argv_is_exact_and_validated() {
        let f = CurlBadgeFetcher::new(["github.com"], 7);
        let argv = f
            .build_text_argv("github.com", "/o/r/actions/workflows/ci.yml/badge.svg")
            .expect("valid text argv");
        assert_eq!(
            argv,
            [
                "curl",
                "-q",
                "--silent",
                "--show-error",
                "--fail",
                "--max-redirs",
                "0",
                "--proto",
                "=https",
                "--max-time",
                "7",
                "--max-filesize",
                "65536",
                "--",
                "https://github.com/o/r/actions/workflows/ci.yml/badge.svg",
            ]
        );
        for (host, path) in [
            ("evil.example", "/o/r/badge.svg"),
            ("github.com", "/o/r/badge.png"),
            ("github.com", "/badge.svg"),
            ("github.com", "/o/badge.svg"),
            ("github.com", "/o/r/badge.svg?x=1"),
            ("github.com", "/../badge.svg"),
            ("github.com", "/o/r/x/badge.svg "),
        ] {
            assert!(
                matches!(
                    f.build_text_argv(host, path),
                    Err(FetchError::InvalidRequest(_))
                ),
                "must reject host={host:?} path={path:?}"
            );
            assert!(
                matches!(f.fetch_text(host, path), Err(FetchError::InvalidRequest(_))),
                "fetch_text must reject pre-spawn host={host:?} path={path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_curl_caps_oversized_stdout_without_buffering_it_all() {
        // Defense-in-depth: even if the spawned helper ignores
        // --max-filesize and emits more than the cap, run_curl stops
        // reading at MAX_BODY_BYTES + 1, kills it, and reports the
        // body as too large instead of buffering unbounded output.
        let f = fetcher();
        let argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "head -c 200000 /dev/zero".to_string(),
        ];
        assert!(matches!(
            f.run_curl(&argv),
            Err(FetchError::Failed(ref why)) if why.contains("too large")
        ));
    }

    #[test]
    fn parse_sanitises_ansi_and_controls_and_caps_length() {
        let body = "{\"label\":\"a\\u001b[31mred\",\"message\":\"x\\u001b]8;;https://evil\\u0007y\\u0001z\"}";
        let got = parse_badge_json(body.as_bytes()).expect("sanitised json");
        assert_eq!(got.label, "ared");
        assert_eq!(got.message, "xyz");

        let long = "m".repeat(200);
        let body = format!("{{\"message\":\"{long}\"}}");
        let got = parse_badge_json(body.as_bytes()).expect("long message");
        assert_eq!(got.message.chars().count(), 64);
    }
}
