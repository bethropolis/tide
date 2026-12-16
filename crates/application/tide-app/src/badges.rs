//! App-owned badge resolver state and the dynamic-badge network
//! policy (Phase B, plan §4).
//!
//! Layout asks a [`tide_layout::BadgeResolver`] for the current spec
//! of each `Badge` inline's key (the badge URL). This module owns
//! that state: the `[badges]` policy snapshot (mode / endpoint host /
//! allow-list / cache TTL), resolved specs, in-flight fetches, the
//! per-session failure memo, the on-disk cache, and the epoch that
//! identifies resolver answers to the layout cache. `refresh` (in
//! `view.rs`) snapshots it into `LayoutOptions` exactly like decoded
//! block-image pixels, and calls [`App::queue_visible_badges`] after
//! each successful layout to enqueue fetches for dynamic badges near
//! the viewport (lazy by viewport, never on the first refresh).
//!
//! The app never spawns threads or processes: fetch requests queue
//! in an outbox drained by the CLI pump
//! ([`App::drain_badge_requests`]); results return through
//! [`App::apply_badge_result`]. The composition root selects the
//! `curl` fetcher and runs the worker (see `tide-bootstrap`).
//!
//! Policy rendering (plan §4): dynamic badges render their fetched
//! spec when online, the `…` placeholder while pending, `?` after a
//! failed fetch, and a lock marker (`🔒`-style Nerd Font glyph
//! U+F023, or `x` without Nerd Font icons) when badges are off or the
//! host is not allow-listed. Static badges need no network and are
//! unaffected by the mode. Cached specs already fetched stay in the
//! map when the mode flips off, but the resolver masks them behind
//! the blocked placeholder while off (no network, visible lock);
//! flipping back on reveals them again.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tide_badge::{BadgeRef, BadgeSpec, BadgeState as SpecState, Rgb};
use tide_buffer_api::TextBuffer;
use tide_config_model::BadgesConfig;
use tide_document::InlineKind;
use tide_layout::BadgeResolver;
use tide_markdown_api::MarkdownParser;

use crate::App;

/// Maximum retained disk-cache entries (oldest evicted first).
pub const MAX_BADGE_CACHE_ENTRIES: usize = 512;
/// Maximum on-disk cache file size in bytes (oldest entries dropped
/// until the serialised form fits; a larger existing file is ignored
/// on load as corrupt).
pub const MAX_BADGE_CACHE_BYTES: usize = 256 * 1024;
/// Maximum fetch requests enqueued by one refresh scan (flow
/// control: a document with thousands of distinct badge URLs must
/// not flood the single sequential fetch worker).
pub const MAX_BADGE_REQUESTS_PER_REFRESH: usize = 32;
/// Maximum simultaneously outstanding badge fetches (queued in the
/// outbox plus in flight). Further visible badges wait for a later
/// refresh once slots free up.
pub const MAX_BADGE_OUTSTANDING: usize = 64;
/// Minimum session refetch interval used when `cache_ttl_secs == 0`
/// (which makes every disk entry immediately stale): a badge that
/// just fetched successfully in this session is not refetched again
/// until this many seconds have passed, so TTL 0 cannot become a
/// fetch-per-keystroke loop.
pub const MIN_BADGE_REFETCH_SECS: u64 = 60;
/// Allowed clock skew for cached `fetched_at` timestamps: entries
/// stamped further than this in the future are treated as stale
/// (never pinned fresh forever by a hostile cache file).
pub const MAX_BADGE_CLOCK_SKEW_SECS: u64 = 300;
/// Coalescing bounds for write-through persistence: the cache file
/// is rewritten at most once per this many successful fetches, or
/// once this many seconds (injected clock) have elapsed — never on
/// every single fetch.
pub const BADGE_PERSIST_EVERY_N_SUCCESSES: usize = 16;
/// See [`BADGE_PERSIST_EVERY_N_SUCCESSES`].
pub const BADGE_PERSIST_INTERVAL_SECS: u64 = 30;

/// Nerd Font lock glyph (Font Awesome `lock`, U+F023) used for
/// blocked/off dynamic badges when `file_icons` is on.
pub const BADGE_LOCK_GLYPH: char = '\u{F023}';

/// Effective badges fetch mode (resolved: per-workspace override >
/// `[badges] mode` config).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgesMode {
    /// Fetch from allow-listed https hosts.
    #[default]
    Strict,
    /// Never touch the network; dynamic badges show the lock marker.
    Off,
}

impl BadgesMode {
    /// Parses a raw mode string (`"strict"`/`"off"`,
    /// case-insensitive, surrounding whitespace ignored). Unknown
    /// values yield `None` (callers fall back).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.eq_ignore_ascii_case("strict") {
            Some(Self::Strict)
        } else if raw.eq_ignore_ascii_case("off") {
            Some(Self::Off)
        } else {
            None
        }
    }

    /// Canonical config/workspace string for this mode.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Off => "off",
        }
    }
}

/// Which endpoint a [`BadgeRequest`] talks to: shields/badgen JSON,
/// or a GitHub workflow `badge.svg` text fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeFetchKind {
    /// `https://<host><path>.json` via the fetcher's JSON path.
    Json,
    /// `https://github.com/.../badge.svg` text fetch, parsed by
    /// `tide_badge::parse_github_workflow_svg` worker-side.
    Svg,
}

/// One queued dynamic-badge fetch (app outbox → CLI pump → worker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeRequest {
    /// Monotonic per-app request id (never 0); a result whose id does
    /// not match the in-flight entry for its key is stale and dropped.
    pub request_id: u64,
    /// Badge URL key, exactly as recognised in the document.
    pub key: String,
    /// Allow-listed host to fetch from.
    pub host: String,
    /// Validated path: `.json` path for [`BadgeFetchKind::Json`], the
    /// `badge.svg` path for [`BadgeFetchKind::Svg`].
    pub path: String,
    /// Routing kind.
    pub kind: BadgeFetchKind,
}

/// Fetched badge data as applied by the app (worker → app). For JSON
/// fetches `label_color` is `None`; for GitHub SVG fetches it carries
/// the SVG's first rect fill. The app overlays document-local
/// overrides (from the badge URL query) on top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeFetchData {
    /// Endpoint-supplied label (may be empty; the placeholder label
    /// is kept then).
    pub label: String,
    /// Endpoint-supplied message.
    pub message: String,
    /// Endpoint message colour, if parsed.
    pub color: Option<Rgb>,
    /// Endpoint label colour (SVG fetches only).
    pub label_color: Option<Rgb>,
}

/// One completed badge fetch (worker → app). `Err` carries a
/// displayable failure reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeResult {
    /// Id echoed from the originating [`BadgeRequest`].
    pub request_id: u64,
    /// Badge URL key echoed from the request.
    pub key: String,
    /// Fetched data, or the failure reason.
    pub result: Result<BadgeFetchData, String>,
}

/// One persisted disk-cache entry: only parsed `{label, message,
/// colour}` plus the fetch time — never raw response bodies (plan §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadgeCacheEntry {
    /// Badge URL key.
    pub key: String,
    /// Cached label (sanitised).
    pub label: String,
    /// Cached message (sanitised).
    pub message: String,
    /// Cached message colour (`"rrggbb"` hex on disk).
    pub color: Option<Rgb>,
    /// Cached label colour (`"rrggbb"` hex on disk), when the fetch
    /// supplied one (GitHub workflow SVG badges). Absent on older
    /// cache files; seeding then falls back to the placeholder's
    /// label colour.
    pub label_color: Option<Rgb>,
    /// Fetch time, unix seconds (TTL is judged against the injected
    /// clock in tests).
    pub fetched_at: u64,
}

/// Resolver state snapshot handed to layout (see module docs).
#[derive(Debug, Clone)]
pub(crate) struct BadgeState {
    /// Badge endpoint host badge URLs are parsed against (from
    /// `[badges] endpoint`, default shields.io).
    pub(crate) endpoint_host: String,
    /// Whether Nerd Font icons are available. Mirrored from
    /// `config.editor.file_icons` by `refresh`; the stored value is
    /// only the construction-time default.
    pub(crate) file_icons: bool,
    /// Resolved specs by badge URL key (dynamic fetch/cache results
    /// and failure placeholders).
    pub(crate) specs: HashMap<String, BadgeSpec>,
    /// Badge-state epoch copied into `LayoutOptions::badge_epoch`:
    /// bumped whenever resolver answers change.
    pub(crate) epoch: u64,
    /// Effective fetch mode (workspace override > config).
    pub(crate) mode: BadgesMode,
    /// Config-level mode (the fallback when no workspace override
    /// is set).
    pub(crate) config_mode: BadgesMode,
    /// Per-workspace override, if one was supplied/toggled.
    pub(crate) workspace_override: Option<BadgesMode>,
    /// Extra allow-listed hosts (lowercased) beyond the endpoint,
    /// `badgen.net`, and `github.com`.
    pub(crate) allow_hosts: Vec<String>,
    /// Disk-cache TTL in seconds.
    pub(crate) cache_ttl_secs: u64,
    /// In-flight requests by badge key (key → request id).
    pub(crate) inflight: HashMap<String, u64>,
    /// Queued fetch requests awaiting the CLI pump.
    pub(crate) outbox: Vec<BadgeRequest>,
    /// Per-session failure memo: keys whose fetch failed are not
    /// re-enqueued this session (plan §4).
    pub(crate) failures: HashSet<String>,
    /// Next request id to mint (starts at 1; 0 is never valid).
    pub(crate) next_id: u64,
    /// Disk-cache entries by badge key (seeded at startup, extended
    /// write-through on each successful fetch).
    pub(crate) cache_entries: HashMap<String, BadgeCacheEntry>,
    /// Cache file path for write-through persistence, if wired.
    pub(crate) cache_path: Option<PathBuf>,
    /// Test clock override (unix secs); `None` reads the system clock.
    pub(crate) clock_override: Option<u64>,
    /// Whether at least one `refresh` scan has run since the last
    /// document open (the first scan never enqueues and never clears
    /// the status hint — plan §4 "never during startup/first frame",
    /// applied conservatively to the first refresh after each open).
    pub(crate) seen_refresh: bool,
    /// Status-hint flag: set on each document open (and at
    /// construction); the hint renders while set, the mode is strict,
    /// and the document contains a dynamic badge. Cleared by the
    /// second scan after an open (see [`App::queue_visible_badges`]).
    pub(crate) hint_pending: bool,
    /// Whether the current document contains ≥1 dynamic badge (from
    /// the last refresh scan; drives the status hint).
    pub(crate) doc_has_dynamic: bool,
    /// Successful fetches applied since the last cache persist
    /// (coalescing counter; see [`BadgeState::note_cache_dirty`]).
    pub(crate) cache_dirty_successes: usize,
    /// Injected-clock seconds of the last cache persist (0 = never).
    pub(crate) cache_last_persisted_at: u64,
}

impl Default for BadgeState {
    fn default() -> Self {
        Self {
            endpoint_host: tide_badge::DEFAULT_ENDPOINT_HOST.to_owned(),
            file_icons: false,
            specs: HashMap::new(),
            epoch: 0,
            mode: BadgesMode::Strict,
            config_mode: BadgesMode::Strict,
            workspace_override: None,
            allow_hosts: Vec::new(),
            cache_ttl_secs: tide_config_model::DEFAULT_BADGES_CACHE_TTL_SECS,
            inflight: HashMap::new(),
            outbox: Vec::new(),
            failures: HashSet::new(),
            next_id: 1,
            cache_entries: HashMap::new(),
            cache_path: None,
            clock_override: None,
            seen_refresh: false,
            hint_pending: true,
            doc_has_dynamic: false,
            cache_dirty_successes: 0,
            cache_last_persisted_at: 0,
        }
    }
}

impl BadgeState {
    /// A resolver snapshot for one `refresh`, with `file_icons` taken
    /// from the live config (see the field docs).
    pub(crate) fn resolver(&self, file_icons: bool) -> Arc<dyn BadgeResolver> {
        let mut snapshot = self.clone();
        snapshot.file_icons = file_icons;
        Arc::new(snapshot)
    }

    /// Current unix time (injected override in tests).
    pub(crate) fn now_secs(&self) -> u64 {
        self.clock_override.unwrap_or_else(now_unix_secs)
    }

    /// Whether `host` (lowercased fetch host) is on the allow-list:
    /// the endpoint host, `badgen.net`, `github.com`, or a configured
    /// `allow_hosts` entry.
    pub(crate) fn host_allowed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        host == self.endpoint_host
            || host == tide_badge::BADGEN_HOST
            || host == tide_badge::GITHUB_HOST
            || self.allow_hosts.contains(&host)
    }

    /// Whether the disk-cache entry for `key` is within its TTL
    /// (injected-clock aware; exactly TTL seconds old is stale).
    /// Entries stamped implausibly far in the future (beyond
    /// [`MAX_BADGE_CLOCK_SKEW_SECS`]) are never fresh: a hostile
    /// cache file cannot pin spoofed badge text forever.
    pub(crate) fn badges_fresh(&self, key: &str) -> bool {
        let Some(entry) = self.cache_entries.get(key) else {
            return false;
        };
        let now = self.now_secs();
        if entry.fetched_at > now.saturating_add(MAX_BADGE_CLOCK_SKEW_SECS) {
            return false;
        }
        now.saturating_sub(entry.fetched_at) < self.cache_ttl_secs
    }

    /// Whether `key` was fetched successfully this session recently
    /// enough that refetching now would be a loop — the guard for
    /// `cache_ttl_secs == 0`, where the TTL test above is always
    /// false. A seeded (previous-session) entry older than
    /// [`MIN_BADGE_REFETCH_SECS`] does not count, so a stale disk
    /// entry still refetches exactly once.
    pub(crate) fn fetched_recently_this_session(&self, key: &str) -> bool {
        if !self.specs.contains_key(key) {
            return false;
        }
        let Some(entry) = self.cache_entries.get(key) else {
            return false;
        };
        let now = self.now_secs();
        entry.fetched_at <= now && now.saturating_sub(entry.fetched_at) < MIN_BADGE_REFETCH_SECS
    }

    /// Enforces the in-memory bounds on `specs`, `cache_entries`,
    /// and `failures` (the disk caps in the serializer alone let
    /// session memory grow without bound). Oldest cache entries
    /// (by `fetched_at`) evict first, together with their specs;
    /// failure-only specs and failure memos evict next.
    pub(crate) fn enforce_bounds(&mut self) {
        while self.cache_entries.len() > MAX_BADGE_CACHE_ENTRIES {
            let Some(victim) = self
                .cache_entries
                .iter()
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.cache_entries.remove(&victim);
            self.specs.remove(&victim);
        }
        while self.specs.len() > MAX_BADGE_CACHE_ENTRIES {
            // Prefer a spec with no surviving cache entry (failure
            // placeholders), else the oldest cached key.
            let victim = self
                .specs
                .keys()
                .find(|key| !self.cache_entries.contains_key(*key))
                .cloned()
                .or_else(|| {
                    self.cache_entries
                        .iter()
                        .min_by_key(|(_, entry)| entry.fetched_at)
                        .map(|(key, _)| key.clone())
                });
            let Some(victim) = victim else {
                break;
            };
            self.specs.remove(&victim);
            self.failures.remove(&victim);
        }
        while self.failures.len() > MAX_BADGE_CACHE_ENTRIES {
            let Some(victim) = self.failures.iter().next().cloned() else {
                break;
            };
            self.failures.remove(&victim);
        }
    }

    /// Records one successful fetch for persistence coalescing and
    /// persists when either coalescing bound trips. Returns whether
    /// a persist ran (the caller in `apply_badge_result` owns the
    /// &self persist helper; this needs only counters + clock).
    pub(crate) fn note_cache_dirty(&mut self) -> bool {
        self.cache_dirty_successes = self.cache_dirty_successes.saturating_add(1);
        let now = self.now_secs();
        self.cache_dirty_successes >= BADGE_PERSIST_EVERY_N_SUCCESSES
            || now.saturating_sub(self.cache_last_persisted_at) >= BADGE_PERSIST_INTERVAL_SECS
    }

    /// Marks the cache clean after a persist attempt.
    pub(crate) fn note_cache_persisted(&mut self) {
        self.cache_dirty_successes = 0;
        self.cache_last_persisted_at = self.now_secs();
    }

    /// Applies a `[badges]` config snapshot: endpoint host,
    /// allow-list, TTL, and (absent a workspace override) the mode.
    /// Bumps the epoch when the effective answers change.
    pub(crate) fn apply_config(&mut self, badges: &BadgesConfig) {
        let endpoint = badges
            .endpoint_host()
            .unwrap_or_else(|| tide_badge::DEFAULT_ENDPOINT_HOST.to_string());
        let config_mode = BadgesMode::parse(&badges.mode).unwrap_or(BadgesMode::Strict);
        let allow_hosts: Vec<String> = badges
            .allow_hosts
            .iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| tide_config_model::badges_hostname_is_valid(h))
            .collect();
        let mode = self.workspace_override.unwrap_or(config_mode);
        if endpoint != self.endpoint_host
            || allow_hosts != self.allow_hosts
            || mode != self.mode
            || badges.cache_ttl_secs != self.cache_ttl_secs
        {
            self.epoch = self.epoch.saturating_add(1);
        }
        self.endpoint_host = endpoint;
        self.allow_hosts = allow_hosts;
        self.cache_ttl_secs = badges.cache_ttl_secs;
        self.config_mode = config_mode;
        self.mode = mode;
    }
}

/// System-clock unix seconds (TTL bookkeeping).
fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Blocked/off placeholder for a dynamic badge: the placeholder's
/// label with the lock marker (U+F023 under `file_icons`, else `x`).
fn blocked_spec(placeholder: &BadgeSpec, file_icons: bool) -> BadgeSpec {
    let mut spec = placeholder.clone();
    spec.message = if file_icons {
        BADGE_LOCK_GLYPH.to_string()
    } else {
        "x".to_string()
    };
    spec.state = SpecState::Failed;
    spec.alt = match &spec.label {
        Some(label) => format!("{label}: {}", spec.message),
        None => spec.message.clone(),
    };
    spec
}

/// Failed-fetch placeholder: the placeholder's label with `?`.
fn failed_spec(placeholder: &BadgeSpec) -> BadgeSpec {
    let mut spec = placeholder.clone();
    spec.message = "?".to_string();
    spec.state = SpecState::Failed;
    spec.alt = match &spec.label {
        Some(label) => format!("{label}: ?"),
        None => "?".to_string(),
    };
    spec
}

/// Canonical form of a badge URL key for cache/inflight/spec
/// bookkeeping: fragment stripped, scheme and host lowercased,
/// trailing path slash dropped, `.png`/`.svg` image suffix dropped
/// for non-GitHub hosts (all fetch the same `.json`), and query
/// parameters stably sorted by name (stable, so duplicate-name
/// last-wins override semantics are preserved). Semantically
/// identical badges written differently then share one fetch and
/// one cache entry instead of each fetching separately. Anything
/// not shaped like `https://host/path?query` is returned unchanged
/// (the parser downstream will reject or handle it as before).
#[must_use]
pub fn canonical_badge_key(key: &str) -> String {
    let no_fragment = key.split('#').next().unwrap_or(key);
    let Some(rest) = no_fragment
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &no_fragment[8..])
    else {
        return key.to_owned();
    };
    let (host_raw, path_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if host_raw.is_empty() {
        return key.to_owned();
    }
    let host = host_raw.to_ascii_lowercase();
    let (mut path, query) = match path_query.find('?') {
        Some(i) => (&path_query[..i], &path_query[i + 1..]),
        None => (path_query, ""),
    };
    while path.len() > 1 && path.ends_with('/') {
        path = &path[..path.len() - 1];
    }
    if host != tide_badge::GITHUB_HOST {
        let lower = path.to_ascii_lowercase();
        for suffix in [".png", ".svg"] {
            if lower.ends_with(suffix) {
                path = &path[..path.len() - suffix.len()];
                break;
            }
        }
    }
    let mut out = format!("https://{host}{path}");
    if !query.is_empty() {
        let mut params: Vec<&str> = query.split('&').filter(|p| !p.is_empty()).collect();
        // Stable sort by parameter name only: the relative order of
        // same-name parameters (last wins for overrides) survives.
        params.sort_by_key(|p| p.split('=').next().unwrap_or(p).to_owned());
        if !params.is_empty() {
            out.push('?');
            out.push_str(&params.join("&"));
        }
    }
    out
}

/// Builds the applied spec for a successful fetch: document-local
/// overrides (already baked into the placeholder's colours/style)
/// win over fetched values; empty fetched text falls back to the
/// placeholder. `None` when the fetched message is empty after
/// sanitising (the caller then records a failure).
fn spec_from_fetch(key: &str, endpoint_host: &str, data: &BadgeFetchData) -> Option<BadgeSpec> {
    let (placeholder, overrides) = match tide_badge::parse_badge_url(key, endpoint_host) {
        Some(BadgeRef::Dynamic {
            placeholder,
            overrides,
            ..
        }) => (placeholder, overrides),
        _ => return None,
    };
    let message = tide_badge::sanitize_badge_text(&data.message);
    let message = message.trim().to_string();
    if message.is_empty() {
        return None;
    }
    let label = overrides
        .label
        .clone()
        .or_else(|| {
            let fetched = tide_badge::sanitize_badge_text(&data.label);
            let fetched = fetched.trim().to_string();
            (!fetched.is_empty()).then_some(fetched)
        })
        .or_else(|| placeholder.label.clone());
    let color = overrides.color.or(data.color).unwrap_or(placeholder.color);
    let label_color = overrides
        .label_color
        .or(data.label_color)
        .unwrap_or(placeholder.label_color);
    let alt = match &label {
        Some(label) => format!("{label}: {message}"),
        None => message.clone(),
    };
    Some(BadgeSpec {
        label,
        message,
        label_color,
        color,
        style: placeholder.style,
        logo: placeholder.logo.clone(),
        logo_color: placeholder.logo_color,
        link: None,
        alt,
        state: SpecState::Static,
    })
}

/// Builds a seeded (disk-cache) spec for `key`, if it is a dynamic
/// badge under `endpoint_host`. Colours/labels come from the cache
/// entry over the offline placeholder.
pub(crate) fn seeded_spec_for(entry: &BadgeCacheEntry, endpoint_host: &str) -> Option<BadgeSpec> {
    let data = BadgeFetchData {
        label: entry.label.clone(),
        message: entry.message.clone(),
        color: entry.color,
        label_color: entry.label_color,
    };
    spec_from_fetch(&entry.key, endpoint_host, &data)
}

impl BadgeResolver for BadgeState {
    fn badge_spec(&self, key: &str) -> Option<BadgeSpec> {
        match tide_badge::parse_badge_url(key, &self.endpoint_host) {
            Some(BadgeRef::Static(spec)) => Some(spec),
            Some(BadgeRef::Dynamic {
                host, placeholder, ..
            }) => {
                if self.mode == BadgesMode::Off || !self.host_allowed(&host) {
                    return Some(blocked_spec(&placeholder, self.file_icons));
                }
                if let Some(spec) = self
                    .specs
                    .get(key)
                    .or_else(|| self.specs.get(&canonical_badge_key(key)))
                {
                    return Some(spec.clone());
                }
                Some(placeholder)
            }
            None => self
                .specs
                .get(key)
                .or_else(|| self.specs.get(&canonical_badge_key(key)))
                .cloned(),
        }
    }

    fn file_icons(&self) -> bool {
        self.file_icons
    }

    fn endpoint_host(&self) -> &str {
        &self.endpoint_host
    }
}

// ---------------------------------------------------------------------
// Disk cache (badges.toml): hand-rolled TOML subset writer/parser.
// Only parsed {key,label,message,color} + fetched_at are stored —
// never raw bodies. Format:
//
//   [[badges]]
//   key = "https://…"
//   label = "tag"
//   message = "v1.0.0"
//   color = "fe7d37"
//   fetched_at = 1730000000
//
// Strings are basic TOML strings with escapes; the parser is
// line-based and any malformation discards the whole file (corrupt
// cache → start empty, never fail startup).
// ---------------------------------------------------------------------

/// Resolves the cache base directory from injected values (pure;
/// mirrors `tide_types::paths::resolve_config_dir` for config):
/// a non-empty `XDG_CACHE_HOME` wins, else `$HOME/.cache`.
#[must_use]
pub fn resolve_cache_dir(
    xdg_cache_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_cache_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(xdg);
    }
    home.filter(|p| !p.as_os_str().is_empty())
        .map(|home| home.join(".cache"))
}

/// Cache path under an already-resolved cache directory: pure.
/// `Some(dir)` yields `<dir>/tide/badges.toml`; `None` yields the
/// `./.tide/badges.toml` fallback (mirroring the config path helper).
#[must_use]
pub fn badge_cache_path_with_cache_dir(cache_dir: Option<&Path>) -> PathBuf {
    match cache_dir.filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join("tide").join("badges.toml"),
        None => PathBuf::from(".tide").join("badges.toml"),
    }
}

/// The default disk-cache path: `$XDG_CACHE_HOME/tide/badges.toml` if
/// set and non-empty, else `$HOME/.cache/tide/badges.toml`, else
/// `./.tide/badges.toml`.
#[must_use]
pub fn default_badge_cache_path() -> PathBuf {
    let cache_dir = resolve_cache_dir(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    badge_cache_path_with_cache_dir(cache_dir.as_deref())
}

fn escape_toml_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04X}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

/// Parses one TOML basic string token (the whole trimmed value);
/// `None` on any malformation.
fn parse_toml_string(token: &str) -> Option<String> {
    let token = token.trim();
    let inner = token.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return None,
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() != 4 {
                        return None;
                    }
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

/// Serialises cache entries (newest first), enforcing the entry and
/// byte caps by dropping the oldest entries.
fn serialize_badge_cache(entries: &[BadgeCacheEntry]) -> String {
    let mut sorted: Vec<&BadgeCacheEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| std::cmp::Reverse(e.fetched_at));
    sorted.truncate(MAX_BADGE_CACHE_ENTRIES);
    let render = |kept: &[&BadgeCacheEntry]| -> String {
        let mut out = String::new();
        for entry in kept {
            out.push_str("[[badges]]\n");
            out.push_str(&format!("key = \"{}\"\n", escape_toml_string(&entry.key)));
            out.push_str(&format!(
                "label = \"{}\"\n",
                escape_toml_string(&entry.label)
            ));
            out.push_str(&format!(
                "message = \"{}\"\n",
                escape_toml_string(&entry.message)
            ));
            if let Some((r, g, b)) = entry.color {
                out.push_str(&format!("color = \"{r:02x}{g:02x}{b:02x}\"\n"));
            }
            if let Some((r, g, b)) = entry.label_color {
                out.push_str(&format!("label_color = \"{r:02x}{g:02x}{b:02x}\"\n"));
            }
            out.push_str(&format!("fetched_at = {}\n\n", entry.fetched_at));
        }
        out
    };
    let mut kept = sorted;
    loop {
        let text = render(&kept);
        if text.len() <= MAX_BADGE_CACHE_BYTES || kept.is_empty() {
            return text;
        }
        kept.pop();
    }
}

/// Parses cache file text; `None` (corrupt) on any malformation.
/// Entries are sanitised (terminal-injection guard) and capped.
fn parse_badge_cache(text: &str) -> Option<Vec<BadgeCacheEntry>> {
    if text.len() > MAX_BADGE_CACHE_BYTES {
        return None;
    }
    let mut entries: Vec<BadgeCacheEntry> = Vec::new();
    let mut current: Option<BadgeCacheEntry> = None;
    let flush = |current: &mut Option<BadgeCacheEntry>, entries: &mut Vec<BadgeCacheEntry>| {
        if let Some(entry) = current.take()
            && !entry.key.is_empty()
            && !entry.message.is_empty()
        {
            entries.push(entry);
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[badges]]" {
            flush(&mut current, &mut entries);
            current = Some(BadgeCacheEntry {
                key: String::new(),
                label: String::new(),
                message: String::new(),
                color: None,
                label_color: None,
                fetched_at: 0,
            });
            continue;
        }
        let entry = current.as_mut()?;
        let (name, value) = line.split_once('=')?;
        let value = value.trim();
        match name.trim() {
            "key" => entry.key = parse_toml_string(value)?,
            "label" => entry.label = parse_toml_string(value)?,
            "message" => entry.message = parse_toml_string(value)?,
            "color" => {
                let raw = parse_toml_string(value)?;
                entry.color = tide_badge::parse_color(&raw);
            }
            "label_color" => {
                let raw = parse_toml_string(value)?;
                entry.label_color = tide_badge::parse_color(&raw);
            }
            "fetched_at" => {
                entry.fetched_at = value.parse::<u64>().ok()?;
            }
            _ => return None,
        }
    }
    flush(&mut current, &mut entries);
    // Sanitise on load (remote-supplied text may contain escapes
    // written by an older/hostile writer) and keep the newest first.
    let future_limit = now_unix_secs().saturating_add(MAX_BADGE_CLOCK_SKEW_SECS);
    let mut entries: Vec<BadgeCacheEntry> = entries
        .into_iter()
        .filter_map(|mut entry| {
            entry.label = tide_badge::sanitize_badge_text(&entry.label);
            entry.message = tide_badge::sanitize_badge_text(&entry.message);
            let message = entry.message.trim().to_string();
            // Implausibly future-dated entries are dropped outright:
            // they could otherwise pin spoofed text as "fresh"
            // forever (see `badges_fresh`).
            if entry.key.is_empty() || message.is_empty() || entry.fetched_at > future_limit {
                return None;
            }
            entry.message = message;
            entry.key = canonical_badge_key(&entry.key);
            Some(entry)
        })
        .collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.fetched_at));
    entries.truncate(MAX_BADGE_CACHE_ENTRIES);
    Some(entries)
}

/// Loads the disk cache at `path`. A missing, unreadable, oversized,
/// or corrupt file yields an empty vec — never an error (startup
/// must not fail over badge cache state).
#[must_use]
pub fn load_badge_cache(path: &Path) -> Vec<BadgeCacheEntry> {
    use std::io::Read;
    // Cap *before* allocating: a huge planted cache file (e.g. in a
    // malicious repo's `./.tide/badges.toml` fallback) must not cause
    // an unbounded read at startup.
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BADGE_CACHE_BYTES as u64) {
        return Vec::new();
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut text = String::new();
    let mut limited = file.by_ref().take(MAX_BADGE_CACHE_BYTES as u64 + 1);
    if limited.read_to_string(&mut text).is_err() || text.len() > MAX_BADGE_CACHE_BYTES {
        return Vec::new();
    }
    parse_badge_cache(&text).unwrap_or_default()
}

/// Persists `entries` to `path` atomically-ish (temp sibling +
/// rename, creating parent directories; mirrors the session/
/// workspace stores). Caps are enforced by the serializer.
pub fn save_badge_cache(path: &Path, entries: &[BadgeCacheEntry]) -> std::io::Result<()> {
    let text = serialize_badge_cache(entries);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "badges.toml".to_string());
    let temp_path = path.with_file_name(format!(".{file_name}.tmp-{}-{nanos}", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&temp_path, &text)?;
        std::fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

impl<B: TextBuffer, P: MarkdownParser> App<B, P> {
    /// Drains queued badge fetch requests for the CLI pump. Requests
    /// stay in `inflight` until their result applies (or is dropped
    /// as stale), so a drained-but-unsent request (pump send failure)
    /// is simply re-forwarded by the pump with the same id.
    pub fn drain_badge_requests(&mut self) -> Vec<BadgeRequest> {
        std::mem::take(&mut self.badges.outbox)
    }

    /// Applies one completed badge fetch (worker → app).
    ///
    /// Stale-drop (`false`, no state change) when the result id does
    /// not match the in-flight entry for its key (unknown key, bogus
    /// id, already applied). On `Ok`: the resolved spec is stored,
    /// any failure memo cleared, the epoch bumped (so pills re-render
    /// at the new size), and the disk cache updated write-through.
    /// On `Err` (or an empty sanitised message): the failure memo
    /// records the key (no re-enqueue this session) and a `?`
    /// placeholder spec is stored. The CLI pump arms a redraw only
    /// when this returns `true`.
    pub fn apply_badge_result(&mut self, result: BadgeResult) -> bool {
        let Some(&inflight_id) = self.badges.inflight.get(&result.key) else {
            return false;
        };
        if inflight_id != result.request_id {
            return false;
        }
        self.badges.inflight.remove(&result.key);
        if self.badges.mode == BadgesMode::Off {
            // Toggled off while this fetch was forwarded: drop the
            // result (no spec stored, nothing written to the disk
            // cache). The resolver already masks dynamic badges
            // behind the lock placeholder while off.
            return false;
        }
        let placeholder = match tide_badge::parse_badge_url(&result.key, &self.badges.endpoint_host)
        {
            Some(BadgeRef::Dynamic { placeholder, .. }) => placeholder,
            _ => return false,
        };
        match &result.result {
            Ok(data) => match spec_from_fetch(&result.key, &self.badges.endpoint_host, data) {
                Some(spec) => {
                    let entry = BadgeCacheEntry {
                        key: result.key.clone(),
                        label: spec.label.clone().unwrap_or_default(),
                        message: spec.message.clone(),
                        color: Some(spec.color),
                        // Persist the fetched label colour (GitHub
                        // SVG first-rect) so it survives restarts;
                        // JSON fetches carry none.
                        label_color: data.label_color,
                        fetched_at: self.badges.now_secs(),
                    };
                    self.badges.specs.insert(result.key.clone(), spec);
                    self.badges.failures.remove(&result.key);
                    self.badges.cache_entries.insert(result.key.clone(), entry);
                    self.badges.enforce_bounds();
                    // Coalesced write-through: persisting the whole
                    // cache synchronously on every fetch made each
                    // result O(cache size) on the UI/pump thread.
                    if self.badges.note_cache_dirty() {
                        self.persist_badge_cache();
                    }
                }
                None => {
                    self.badges
                        .specs
                        .insert(result.key.clone(), failed_spec(&placeholder));
                    self.badges.failures.insert(result.key.clone());
                    self.badges.enforce_bounds();
                }
            },
            Err(_) => {
                self.badges
                    .specs
                    .insert(result.key.clone(), failed_spec(&placeholder));
                self.badges.failures.insert(result.key.clone());
                self.badges.enforce_bounds();
            }
        }
        self.badges.epoch = self.badges.epoch.saturating_add(1);
        true
    }

    /// Write-through disk-cache persistence (best-effort: a failed
    /// write never surfaces beyond losing the cached value).
    pub(crate) fn persist_badge_cache(&self) {
        let Some(path) = &self.badges.cache_path else {
            return;
        };
        let entries: Vec<BadgeCacheEntry> = self.badges.cache_entries.values().cloned().collect();
        let _ = save_badge_cache(path, &entries);
    }

    /// Flushes any coalesced cache writes now (e.g. on toggle, so a
    /// quit right after toggling does not lose the last successes).
    pub fn flush_badge_cache(&mut self) {
        if self.badges.cache_dirty_successes > 0 {
            self.persist_badge_cache();
            self.badges.note_cache_persisted();
        }
    }

    /// Requeues badge requests whose worker died before answering
    /// (the CLI pump lost them): requests still marked in-flight
    /// with a matching id go back on the outbox front, in order, so
    /// the next pump respawns a worker and resends them. Requests
    /// for badges meanwhile toggled off or already answered are
    /// ignored. Returns how many were requeued.
    pub fn requeue_badge_requests(&mut self, requests: &[BadgeRequest]) -> usize {
        let mut requeue: Vec<BadgeRequest> = Vec::new();
        for request in requests {
            if self.badges.mode != BadgesMode::Strict {
                continue;
            }
            if self.badges.inflight.get(&request.key) == Some(&request.request_id)
                && !self
                    .badges
                    .outbox
                    .iter()
                    .any(|queued| queued.request_id == request.request_id)
            {
                requeue.push(request.clone());
            }
        }
        let count = requeue.len();
        requeue.extend(std::mem::take(&mut self.badges.outbox));
        self.badges.outbox = requeue;
        count
    }

    /// Effective badges mode (workspace override > config default).
    #[must_use]
    pub fn badges_mode(&self) -> BadgesMode {
        self.badges.mode
    }

    /// Whether the once-per-open badges status hint renders on the
    /// next status line (see `hint_pending`).
    #[must_use]
    pub fn badge_hint_pending(&self) -> bool {
        self.badges.hint_pending
            && self.badges.mode == BadgesMode::Strict
            && self.badges.doc_has_dynamic
    }

    /// Status-line suffix for the once-per-open hint (plan §4 exact
    /// text), while [`App::badge_hint_pending`] holds.
    #[must_use]
    pub(crate) fn badge_hint_suffix(&self) -> String {
        if self.badge_hint_pending() {
            format!(
                "  Badges: online ({}) · b to change",
                self.badges.endpoint_host
            )
        } else {
            String::new()
        }
    }

    /// Toggles the effective badges mode (help-overlay `b`, plan §4):
    /// strict ↔ off for this workspace root, persisted via the
    /// workspace snapshot when a root and a workspace path are wired
    /// (unnamed launches stay session-volatile in memory — the
    /// `workspace.toml` write is skipped). Bumps the badge epoch so
    /// pills re-render (off → lock placeholders; on → cached/pending
    /// specs), and drops unsent queued requests (in-flight results
    /// still apply but render blocked while off).
    pub(crate) fn toggle_badges_mode(&mut self) {
        let new_mode = match self.badges.mode {
            BadgesMode::Strict => BadgesMode::Off,
            BadgesMode::Off => BadgesMode::Strict,
        };
        self.badges.mode = new_mode;
        self.badges.workspace_override = Some(new_mode);
        self.badges.outbox.clear();
        if new_mode == BadgesMode::Off {
            // Retract forwarded work too: clearing `inflight` makes
            // every outstanding result stale-drop on arrival (no
            // spec stored, no disk-cache write), and the CLI pump
            // clears its unsent pending queue while off. Toggling
            // back on re-enqueues from scratch on the next refresh.
            self.badges.inflight.clear();
            self.flush_badge_cache();
        }
        self.badges.epoch = self.badges.epoch.saturating_add(1);
        // Re-layout now so pills flip between lock placeholders and
        // pending/cached specs in the same frame the status updates
        // (the status is set after the refresh, which recomputes the
        // default status). Refresh errors are dropped — the next
        // ordinary refresh surfaces any real failure, as elsewhere.
        let _ = self.refresh();
        if self.workspace.primary_root().is_some() {
            self.workspace.set_badges_mode(Some(new_mode.as_str()));
            if let Some(path) = self.workspace_path.clone() {
                let snapshot = self.workspace.snapshot();
                let _ = tide_workspace::save_workspace_snapshot(&path, &snapshot);
            }
        }
        self.status = match new_mode {
            BadgesMode::Strict => {
                format!("Badges: online ({})", self.badges.endpoint_host)
            }
            BadgesMode::Off => "Badges: off (press b in help to change)".to_string(),
        };
    }

    /// Scans the current document for badge inlines and (except on
    /// the first scan after an open) enqueues fetches for dynamic
    /// badges intersecting `[visible ± 2 screens]`, subject to mode,
    /// allow-list, in-flight dedupe, the failure memo, and cache
    /// freshness. Also refreshes `doc_has_dynamic` and maintains the
    /// status-hint lifecycle. Called at the end of every successful
    /// synchronous `refresh` and on the offload submit path (using
    /// the still-applied previous document there).
    ///
    /// Scan bound (perf audit): the enqueue scan visits only the
    /// blocks intersecting the `[visible ± 2 screens]` source range
    /// — found by binary search over the document-ordered block
    /// source ranges — instead of every block/inline in the
    /// document on every keystroke. The enqueue set is unchanged
    /// (out-of-range inlines were already skipped below). The one
    /// whole-document scan that remains is the *first* scan after
    /// an open, which enqueues nothing and exists to set
    /// `doc_has_dynamic` for the once-per-open hint; on later
    /// scans `doc_has_dynamic` is range-bounded instead, which is
    /// unobservable because its only consumer
    /// (`badge_hint_pending`) also requires `hint_pending`, cleared
    /// before any non-first scan and re-armed only where
    /// `seen_refresh` is reset (i.e. the next scan is a first
    /// scan again).
    pub(crate) fn queue_visible_badges(&mut self) {
        // Visible source range ±2 screens, from the applied model.
        let rows = self.body_rows();
        let lo_line = self.scroll_line.saturating_sub(2 * rows);
        let hi_line = self.scroll_line.saturating_add(3 * rows);
        let mut range: Option<(usize, usize)> = None;
        for abs_line in lo_line..hi_line {
            let Some(idx) = abs_line.checked_sub(self.model.line_offset) else {
                continue;
            };
            let Some(node) = self.model.lines.get(idx) else {
                continue;
            };
            for span in &node.spans {
                for source in [span.grapheme_sources.first(), span.grapheme_sources.last()]
                    .into_iter()
                    .flatten()
                {
                    let entry = range.get_or_insert((source.start.get(), source.end.get()));
                    entry.0 = entry.0.min(source.start.get());
                    entry.1 = entry.1.max(source.end.get());
                }
            }
        }

        let first_scan = !self.badges.seen_refresh;
        if !first_scan {
            // The hint had its one showing (or there was nothing
            // dynamic to show); never keep it pending forever.
            self.badges.hint_pending = false;
        }

        let endpoint_host = self.badges.endpoint_host.clone();
        let mut has_dynamic = false;
        let mut to_enqueue: Vec<BadgeRequest> = Vec::new();
        // Canonical keys of dynamic badges visibly in range this
        // scan: unsent outbox requests for badges scrolled out of
        // view are pruned below instead of fetching unseen badges.
        let mut visible_keys: HashSet<String> = HashSet::new();
        // Blocks to visit (see the scan-bound note above): the
        // whole document on the first scan (hint flag only, no
        // enqueues), otherwise the blocks whose source ranges can
        // intersect `range`. Blocks are in document order with
        // ascending source ranges (the same ordering the layout
        // units partition), so both bounds are binary searches: a
        // block can contain an inline overlapping `range` only
        // when its source ends after `range.start` and starts
        // before `range.end`. No range (no model lines in the
        // window) means nothing could enqueue, exactly as the
        // per-inline `range` check below already enforced.
        let scan_blocks = if first_scan {
            0..self.document.blocks.len()
        } else {
            match range {
                Some((start, end)) => {
                    let lo = self
                        .document
                        .blocks
                        .partition_point(|block| block.source.end.get() <= start);
                    let hi = self
                        .document
                        .blocks
                        .partition_point(|block| block.source.start.get() < end);
                    lo..hi.max(lo)
                }
                None => 0..0,
            }
        };
        for block in &self.document.blocks[scan_blocks] {
            for inline in &block.inlines {
                if inline.kind != InlineKind::Badge {
                    continue;
                }
                let Some(raw_key) = inline.label.clone() else {
                    continue;
                };
                let Some(BadgeRef::Dynamic {
                    host, json_path, ..
                }) = tide_badge::parse_badge_url(&raw_key, &endpoint_host)
                else {
                    continue;
                };
                has_dynamic = true;
                // Bookkeeping uses the canonical key so fragment /
                // host-case / query-order variants share one fetch.
                let key = canonical_badge_key(&raw_key);
                if first_scan || self.badges.mode != BadgesMode::Strict {
                    continue;
                }
                let Some((start, end)) = range else {
                    continue;
                };
                if inline.source.start.get() >= end || inline.source.end.get() <= start {
                    continue;
                }
                visible_keys.insert(key.clone());
                if !self.badges.host_allowed(&host) {
                    continue;
                }
                // Flow-control caps: bound work created per refresh
                // and total outstanding fetches; badges past the cap
                // are picked up by a later refresh once slots free.
                if to_enqueue.len() >= MAX_BADGE_REQUESTS_PER_REFRESH
                    || self.badges.inflight.len() >= MAX_BADGE_OUTSTANDING
                {
                    continue;
                }
                if self.badges.inflight.contains_key(&key)
                    || to_enqueue.iter().any(|r: &BadgeRequest| r.key == key)
                {
                    continue;
                }
                if self.badges.failures.contains(&key) {
                    continue;
                }
                if (self.badges.badges_fresh(&key)
                    || self.badges.fetched_recently_this_session(&key))
                    && self.badges.specs.contains_key(&key)
                {
                    continue;
                }
                let kind = if json_path.ends_with(".svg") {
                    BadgeFetchKind::Svg
                } else {
                    BadgeFetchKind::Json
                };
                to_enqueue.push(BadgeRequest {
                    request_id: self.badges.next_id,
                    key: key.clone(),
                    host,
                    path: json_path,
                    kind,
                });
                self.badges.next_id = if self.badges.next_id == u64::MAX {
                    1
                } else {
                    self.badges.next_id.saturating_add(1)
                };
                self.badges
                    .inflight
                    .insert(key, to_enqueue.last().expect("pushed").request_id);
            }
        }
        self.badges.doc_has_dynamic = has_dynamic;
        self.badges.seen_refresh = true;
        if !first_scan {
            // Cancel unsent requests for badges no longer visible:
            // they stay in-flight bookkeeping-wise only until their
            // (now impossible) result — remove those ids too so the
            // same badge can enqueue when scrolled back into view.
            let mut cancelled: Vec<String> = Vec::new();
            self.badges.outbox.retain(|request| {
                if visible_keys.contains(&request.key) {
                    true
                } else {
                    cancelled.push(request.key.clone());
                    false
                }
            });
            for key in cancelled {
                self.badges.inflight.remove(&key);
            }
        }
        self.badges.outbox.extend(to_enqueue);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(key: &str, message: &str, fetched_at: u64) -> BadgeCacheEntry {
        BadgeCacheEntry {
            key: key.to_string(),
            label: "tag".to_string(),
            message: message.to_string(),
            color: Some((0xfe, 0x7d, 0x37)),
            label_color: None,
            fetched_at,
        }
    }

    fn temp_cache_path(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "tide-badges-cache-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn cache_roundtrip_and_caps() {
        let path = temp_cache_path("roundtrip").join("badges.toml");
        let entries = vec![
            entry("https://img.shields.io/github/v/tag/o/r", "v1.0.0", 100),
            entry("https://img.shields.io/npm/v/react", "18.2.0", 200),
        ];
        save_badge_cache(&path, &entries).expect("save");
        let loaded = load_badge_cache(&path);
        assert_eq!(loaded.len(), 2);
        // Newest first.
        assert_eq!(loaded[0].message, "18.2.0");
        assert_eq!(loaded[1].color, Some((0xfe, 0x7d, 0x37)));
        assert_eq!(loaded[1].fetched_at, 100);
        // Atomic write leaves no temp sibling.
        let names: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["badges.toml"], "no temp files left: {names:?}");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn cache_corrupt_and_missing_load_empty() {
        let path = temp_cache_path("corrupt").join("badges.toml");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, "this is [ not toml at all\n").expect("write");
        assert!(
            load_badge_cache(&path).is_empty(),
            "garbage header is corrupt"
        );
        std::fs::write(&path, "[[badges]]\nkey = \"unterminated\nmessage = \"x\"\n")
            .expect("write");
        assert!(load_badge_cache(&path).is_empty(), "unterminated string");
        assert!(
            load_badge_cache(&temp_cache_path("missing").join("nope.toml")).is_empty(),
            "missing file"
        );
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn cache_load_sanitises_and_drops_empty() {
        let path = temp_cache_path("sanitise").join("badges.toml");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        // ANSI escape inside the cached message must be stripped on load.
        std::fs::write(
            &path,
            "[[badges]]\nkey = \"https://img.shields.io/x\"\nlabel = \"a\\u001B[31mred\"\nmessage = \"ok\\u001B[0m\"\ncolor = \"not-a-color\"\nfetched_at = 5\n\n[[badges]]\nkey = \"https://img.shields.io/y\"\nmessage = \"\"\nfetched_at = 6\n",
        )
        .expect("write");
        let loaded = load_badge_cache(&path);
        assert_eq!(loaded.len(), 1, "empty-message entry dropped: {loaded:?}");
        assert_eq!(loaded[0].label, "ared");
        assert_eq!(loaded[0].message, "ok");
        assert_eq!(loaded[0].color, None, "unknown colour drops to None");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn cache_caps_entries_and_bytes() {
        // Entry cap: the newest 512 survive.
        let entries: Vec<BadgeCacheEntry> = (0..600)
            .map(|i| entry(&format!("https://img.shields.io/x{i}"), "m", i))
            .collect();
        let text = serialize_badge_cache(&entries);
        let loaded = parse_badge_cache(&text).expect("parses");
        assert_eq!(loaded.len(), MAX_BADGE_CACHE_ENTRIES);
        assert_eq!(loaded[0].fetched_at, 599);
        assert_eq!(loaded[511].fetched_at, 88);

        // Byte cap: long messages are dropped oldest-first until fit.
        let entries: Vec<BadgeCacheEntry> = (0..50)
            .map(|i| BadgeCacheEntry {
                message: "m".repeat(6000),
                ..entry(&format!("https://img.shields.io/x{i}"), "m", i)
            })
            .collect();
        let text = serialize_badge_cache(&entries);
        assert!(
            text.len() <= MAX_BADGE_CACHE_BYTES,
            "serialised {} <= cap",
            text.len()
        );
        assert!(
            text.len() < 50 * 6100,
            "oldest entries were trimmed, len {}",
            text.len()
        );
    }

    #[test]
    fn cache_ttl_freshness_uses_injected_clock() {
        let mut state = BadgeState {
            cache_ttl_secs: 100,
            clock_override: Some(1000),
            ..BadgeState::default()
        };
        state
            .cache_entries
            .insert("k".to_string(), entry("k", "v", 950));
        let fresh = state.badges_fresh("k");
        assert!(fresh, "50s old within 100s TTL is fresh");
        state.clock_override = Some(2000);
        assert!(!state.badges_fresh("k"), "1050s old is stale");
        state.clock_override = Some(1050);
        assert!(!state.badges_fresh("k"), "exactly TTL seconds old is stale");
    }

    #[test]
    fn cache_path_resolution_prefers_xdg_then_home() {
        assert_eq!(
            resolve_cache_dir(Some(PathBuf::from("/xdg")), Some(PathBuf::from("/home/u"))),
            Some(PathBuf::from("/xdg"))
        );
        assert_eq!(
            resolve_cache_dir(None, Some(PathBuf::from("/home/u"))),
            Some(PathBuf::from("/home/u/.cache"))
        );
        assert_eq!(resolve_cache_dir(None, None), None);
        assert_eq!(
            badge_cache_path_with_cache_dir(Some(Path::new("/cache"))),
            PathBuf::from("/cache/tide/badges.toml")
        );
        assert_eq!(
            badge_cache_path_with_cache_dir(None),
            PathBuf::from(".tide/badges.toml")
        );
    }

    #[test]
    fn canonical_key_normalises_host_fragment_query_and_suffix() {
        let a = canonical_badge_key("https://IMG.Shields.IO/github/v/tag/o/r.png?b=2&a=1#frag");
        let b = canonical_badge_key("https://img.shields.io/github/v/tag/o/r.svg?a=1&b=2");
        assert_eq!(a, b, "{a} == {b}");
        assert_eq!(
            canonical_badge_key("https://github.com/o/r/actions/workflows/ci/badge.svg?x=1"),
            "https://github.com/o/r/actions/workflows/ci/badge.svg?x=1",
            "GitHub badge.svg suffix is significant"
        );
        assert_eq!(canonical_badge_key("not a url"), "not a url");
    }

    #[test]
    fn future_fetched_at_is_never_fresh_and_dropped_on_load() {
        let mut state = BadgeState {
            cache_ttl_secs: 100,
            clock_override: Some(1000),
            ..BadgeState::default()
        };
        state
            .cache_entries
            .insert("k".to_string(), entry("k", "v", 9999));
        assert!(!state.badges_fresh("k"), "far-future entry is stale");
        // Within skew is still fresh.
        state
            .cache_entries
            .insert("k2".to_string(), entry("k2", "v", 1100));
        assert!(state.badges_fresh("k2"), "small clock skew tolerated");
        let path = temp_cache_path("future").join("badges.toml");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &path,
            "[[badges]]\nkey = \"https://img.shields.io/x\"\nmessage = \"v\"\nfetched_at = 9999999999\n",
        )
        .expect("write");
        assert!(load_badge_cache(&path).is_empty(), "future entry dropped");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    #[test]
    fn ttl_zero_session_guard_prevents_refetch_loop() {
        let mut state = BadgeState {
            cache_ttl_secs: 0,
            clock_override: Some(1000),
            ..BadgeState::default()
        };
        state
            .cache_entries
            .insert("k".to_string(), entry("k", "v", 1000));
        state.specs.insert("k".to_string(), BadgeSpec::new("v"));
        assert!(!state.badges_fresh("k"), "TTL 0: always stale on TTL test");
        assert!(
            state.fetched_recently_this_session("k"),
            "but a just-fetched session spec must not refetch-loop"
        );
        state.clock_override = Some(2000);
        assert!(
            !state.fetched_recently_this_session("k"),
            "past the session guard interval it may refetch"
        );
    }

    #[test]
    fn in_memory_bounds_evict_oldest() {
        let mut state = BadgeState::default();
        for i in 0..(MAX_BADGE_CACHE_ENTRIES + 20) {
            let key = format!("https://img.shields.io/x{i}");
            state
                .cache_entries
                .insert(key.clone(), entry(&key, "m", i as u64));
            state.specs.insert(key, BadgeSpec::new("m"));
        }
        state.enforce_bounds();
        assert_eq!(state.cache_entries.len(), MAX_BADGE_CACHE_ENTRIES);
        assert_eq!(state.specs.len(), MAX_BADGE_CACHE_ENTRIES);
        assert!(
            !state
                .cache_entries
                .contains_key("https://img.shields.io/x0")
        );
        assert!(
            !state
                .cache_entries
                .contains_key("https://img.shields.io/x19")
        );
        assert!(
            state
                .cache_entries
                .contains_key("https://img.shields.io/x20")
        );
        assert!(
            state
                .cache_entries
                .contains_key("https://img.shields.io/x531")
        );
    }

    #[test]
    fn label_color_roundtrips_through_disk_cache() {
        let mut e = entry(
            "https://github.com/o/r/actions/workflows/ci/badge.svg",
            "pass",
            100,
        );
        e.label_color = Some((0x55, 0x55, 0x55));
        let text = serialize_badge_cache(&[e]);
        assert!(text.contains("label_color = \"555555\""), "{text}");
        let loaded = parse_badge_cache(&text).expect("parses");
        assert_eq!(loaded[0].label_color, Some((0x55, 0x55, 0x55)));
        // Seeded spec carries the persisted label colour.
        let spec = seeded_spec_for(&loaded[0], "img.shields.io").expect("spec");
        assert_eq!(spec.label_color, (0x55, 0x55, 0x55));
    }

    #[test]
    fn blocked_and_failed_placeholders() {
        let parsed = tide_badge::parse_badge_url(
            "https://img.shields.io/github/v/tag/o/r",
            "img.shields.io",
        )
        .expect("dynamic");
        let BadgeRef::Dynamic { placeholder, .. } = parsed else {
            panic!("dynamic expected");
        };
        let blocked = blocked_spec(&placeholder, true);
        assert_eq!(blocked.message, BADGE_LOCK_GLYPH.to_string());
        assert_eq!(blocked.state, SpecState::Failed);
        assert_eq!(blocked.label.as_deref(), Some("tag"));
        let blocked_plain = blocked_spec(&placeholder, false);
        assert_eq!(blocked_plain.message, "x");
        let failed = failed_spec(&placeholder);
        assert_eq!(failed.message, "?");
        assert_eq!(failed.state, SpecState::Failed);
    }
}
