//! Typed configuration model for Tide.
//!
//! This crate is provider-independent: it defines the configuration shape
//! and its defaults/validation, but knows nothing about TOML (or any other
//! on-disk format). Persistence lives in `tide-config-toml`.
//!
//! # Validation policy
//!
//! Invalid values are **errors, never silently clamped or reset**.
//! [`Config::validate`] / [`EditorConfig::validate`] reject:
//!
//! - `tab_width == 0` or `tab_width > MAX_TAB_WIDTH`
//! - `max_markdown_bytes == 0` (there is no "no limit" sentinel; use a
//!   large value instead — see [`DEFAULT_MAX_MARKDOWN_BYTES`])
//! - an empty (or whitespace-only) theme name
//! - an empty (or whitespace-only) log level
//! - an invalid `svg_background` (see below)
//!
//! `file_icons` needs no validation: any `bool` is meaningful. It defaults
//! to `true` ([`DEFAULT_FILE_ICONS`]), so configuration documents without
//! the key show Nerd Font file/folder icons; set `editor.file_icons = false`
//! on terminals without a Nerd Font configured as the terminal font (e.g.
//! an OpenMonoNerd bundle) to avoid tofu placeholders.
//!
//! `copy_on_select` likewise needs no validation: any `bool` is meaningful.
//! It defaults to `true` ([`DEFAULT_COPY_ON_SELECT`]), so finishing a
//! mouse selection (drag or Shift+click release) copies it to the yank
//! buffer and clipboard automatically ("highlight = copy"); set
//! `editor.copy_on_select = false` to require an explicit `Ctrl+C`/`y`.
//!
//! `image_mode` likewise needs no validation: recognised values are
//! `auto` (the default), `halfblock`, and `card`; unknown values are
//! treated as `auto` by consumers. The `[terminal]` capability overrides
//! are `Option<bool>` (`None` = no override / auto-detect), so any set
//! value is meaningful.
//!
//! `svg_background` follows the `image_mode` precedent as a free
//! `String` (default `"theme"`) interpreted by consumers, but — unlike
//! `image_mode` — its values are validated in `problems()`: only
//! `"theme"`, `"white"`, and `"black"` (case-insensitive, surrounding
//! whitespace ignored, matching how consumers fold `image_mode`) or a
//! `#rrggbb` hex colour (exactly six hex digits) are accepted. A typed
//! serde enum was considered and rejected: the hex form is an open
//! value class, and the existing string fields (`image_mode`, `theme`,
//! `log_level`) already establish the "store the raw string, interpret
//! (and here validate) it" pattern in this crate. `"theme"` preserves
//! SVG alpha (the terminal background shows through); non-theme values
//! are baked in opaque by the rasterizer at load time (see
//! `tide-image`).
//!
//! Callers that load configuration (e.g. the TOML adapter) must surface
//! these errors rather than guessing at the user's intent. Fields are
//! public so configuration can be assembled incrementally; validate before
//! relying on a [`Config`] value.

#![forbid(unsafe_code)]

/// Default editor tab width, in terminal cells.
pub const DEFAULT_TAB_WIDTH: usize = 4;
/// Default number of lines kept visible around the cursor (`scrolloff`).
pub const DEFAULT_SCROLL_OFF: usize = 3;
/// Default for `file_icons`: show Nerd Font file/folder icons. Requires a
/// Nerd Font as the terminal font (e.g. an OpenMonoNerd bundle); disable on
/// terminals without one to avoid tofu placeholders.
pub const DEFAULT_FILE_ICONS: bool = true;
/// Default for `copy_on_select`: finishing a mouse selection copies it to
/// the yank buffer and the clipboard provider automatically.
pub const DEFAULT_COPY_ON_SELECT: bool = true;
/// Default theme name.
pub const DEFAULT_THEME: &str = "default";
/// Default log level string, forwarded to the logging setup as-is.
pub const DEFAULT_LOG_LEVEL: &str = "info";
/// Default editor image mode: `"auto"` (consumers also treat unknown
/// values as `"auto"`). Recognised values: `"auto"`, `"halfblock"`,
/// `"card"`.
pub const DEFAULT_IMAGE_MODE: &str = "auto";
/// Default editor SVG background: `"theme"` (preserve alpha; the
/// terminal background shows through transparent SVG areas). Other
/// accepted values: `"white"`, `"black"`, or `"#rrggbb"` — these are
/// baked in opaque by the rasterizer. See the crate docs.
pub const DEFAULT_SVG_BACKGROUND: &str = "theme";
/// Largest accepted `tab_width`. Values above this are rejected by validation.
pub const MAX_TAB_WIDTH: usize = 64;
/// Default `editor.max_markdown_bytes`: Markdown files larger than this
/// (16 MiB) open in plain, read-only mode instead of getting Markdown
/// semantics. `0` is rejected by validation (no "no limit" sentinel).
pub const DEFAULT_MAX_MARKDOWN_BYTES: usize = 16 * 1024 * 1024;

fn default_tab_width() -> usize {
    DEFAULT_TAB_WIDTH
}

fn default_scroll_off() -> usize {
    DEFAULT_SCROLL_OFF
}

fn default_file_icons() -> bool {
    DEFAULT_FILE_ICONS
}

fn default_copy_on_select() -> bool {
    DEFAULT_COPY_ON_SELECT
}

fn default_theme() -> String {
    DEFAULT_THEME.to_owned()
}

fn default_log_level() -> String {
    DEFAULT_LOG_LEVEL.to_owned()
}

fn default_image_mode() -> String {
    DEFAULT_IMAGE_MODE.to_owned()
}

fn default_svg_background() -> String {
    DEFAULT_SVG_BACKGROUND.to_owned()
}

/// Whether `value` is an accepted `editor.svg_background`: `"theme"`,
/// `"white"`, or `"black"` (case-insensitive, surrounding whitespace
/// ignored — the same folding consumers apply to `image_mode`), or a
/// `#rrggbb` colour (a `#` followed by exactly six hex digits).
fn svg_background_is_valid(value: &str) -> bool {
    let value = value.trim();
    if value.eq_ignore_ascii_case("theme")
        || value.eq_ignore_ascii_case("white")
        || value.eq_ignore_ascii_case("black")
    {
        return true;
    }
    let Some(hex) = value.strip_prefix('#') else {
        return false;
    };
    hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn default_max_markdown_bytes() -> usize {
    DEFAULT_MAX_MARKDOWN_BYTES
}

/// Default `[badges] mode`: `"strict"` (fetch dynamic badges only
/// from allow-listed https hosts; plan §4/§7 decision 2).
pub const DEFAULT_BADGES_MODE: &str = "strict";
/// Default `[badges] endpoint`: the shields.io badge service.
pub const DEFAULT_BADGES_ENDPOINT: &str = "https://img.shields.io";
/// Default `[badges] cache_ttl_secs`: one hour.
pub const DEFAULT_BADGES_CACHE_TTL_SECS: u64 = 3600;

fn default_badges_mode() -> String {
    DEFAULT_BADGES_MODE.to_owned()
}

fn default_badges_endpoint() -> String {
    DEFAULT_BADGES_ENDPOINT.to_owned()
}

fn default_badges_cache_ttl_secs() -> u64 {
    DEFAULT_BADGES_CACHE_TTL_SECS
}

/// Whether `value` is a valid hostname for badges allow-listing /
/// endpoint purposes: dot-separated labels of ASCII alphanumerics
/// and `-`, each 1..=63 chars, none starting/ending with `-`, total
/// ≤253 chars. No scheme, port, userinfo, path, or wildcard.
#[must_use]
pub fn badges_hostname_is_valid(value: &str) -> bool {
    let host = value.trim();
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

/// Extracts the host from a badges endpoint URL, enforcing the
/// policy shape: `https://<hostname>` optionally followed by a path
/// (the path is ignored for fetch routing — known deferred
/// limitation, see `BadgesConfig::endpoint_host`). Plain `http://`
/// endpoints are always rejected (plan §4: no "allow http" level).
#[must_use]
pub fn badges_endpoint_host(endpoint: &str) -> Option<String> {
    let endpoint = endpoint.trim();
    let rest = endpoint
        .get(.."https://".len())
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &endpoint["https://".len()..])?;
    if rest.is_empty()
        || rest.contains(['@', ':', '%', '_', '?', '#', '\\'])
        || rest.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let host = rest.split('/').next().unwrap_or(rest);
    badges_hostname_is_valid(host).then(|| host.to_ascii_lowercase())
}

fn badges_mode_is_valid(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("strict") || value.eq_ignore_ascii_case("off")
}

/// Errors returned by configuration validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// `tab_width` was zero or above [`MAX_TAB_WIDTH`].
    #[error("invalid tab_width {value}: must be between 1 and {MAX_TAB_WIDTH}")]
    InvalidTabWidth {
        /// The offending value.
        value: usize,
    },
    /// `max_markdown_bytes` was zero.
    #[error("invalid max_markdown_bytes {value}: must be at least 1")]
    InvalidMaxMarkdownBytes {
        /// The offending value.
        value: usize,
    },
    /// The theme name was empty or whitespace-only.
    #[error("theme name must not be empty")]
    EmptyTheme,
    /// The log level was empty or whitespace-only.
    #[error("log level must not be empty")]
    EmptyLogLevel,
    /// `svg_background` was not `"theme"`, `"white"`, `"black"`, or a
    /// `#rrggbb` hex colour.
    #[error(
        "invalid editor.svg_background {value:?}: must be \"theme\", \"white\", \"black\", or \"#rrggbb\""
    )]
    InvalidSvgBackground {
        /// The offending value, as written.
        value: String,
    },
    /// `[badges] mode` was not `"strict"` or `"off"`.
    #[error("invalid badges.mode {value:?}: must be \"strict\" or \"off\"")]
    InvalidBadgesMode {
        /// The offending value, as written.
        value: String,
    },
    /// `[badges] endpoint` was not an `https://<host>` URL (plain
    /// `http://` is never allowed).
    #[error("invalid badges.endpoint {value:?}: must be an https URL with a host")]
    InvalidBadgesEndpoint {
        /// The offending value, as written.
        value: String,
    },
    /// A `[badges] allow_hosts` entry was not a bare hostname.
    #[error("invalid badges.allow_hosts entry {value:?}: must be a bare hostname")]
    InvalidBadgesAllowHost {
        /// The offending entry, as written.
        value: String,
    },
}

impl ConfigError {
    /// Dotted TOML/model field this error is about — the stable handle
    /// callers should key diagnostics on, instead of matching variants.
    #[must_use]
    pub fn field(&self) -> &'static str {
        match self {
            ConfigError::InvalidTabWidth { .. } => "editor.tab_width",
            ConfigError::InvalidMaxMarkdownBytes { .. } => "editor.max_markdown_bytes",
            ConfigError::EmptyTheme => "theme",
            ConfigError::EmptyLogLevel => "log_level",
            ConfigError::InvalidSvgBackground { .. } => "editor.svg_background",
            ConfigError::InvalidBadgesMode { .. } => "badges.mode",
            ConfigError::InvalidBadgesEndpoint { .. } => "badges.endpoint",
            ConfigError::InvalidBadgesAllowHost { .. } => "badges.allow_hosts",
        }
    }
}

/// Editor-specific settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditorConfig {
    /// Tab width in terminal cells. Default [`DEFAULT_TAB_WIDTH`].
    #[serde(default = "default_tab_width")]
    pub tab_width: usize,
    /// Lines kept visible above/below the cursor. Default [`DEFAULT_SCROLL_OFF`].
    #[serde(default = "default_scroll_off")]
    pub scroll_off: usize,
    /// Whether to show Nerd Font file/folder icons in the explorer sidebar
    /// and the palette. Default [`DEFAULT_FILE_ICONS`] (`true`).
    ///
    /// Requires a Nerd Font as the terminal font (e.g. an OpenMonoNerd
    /// bundle); set to `false` on terminals without one to avoid tofu
    /// placeholders. Existing documents without the key parse as `true`.
    #[serde(default = "default_file_icons")]
    pub file_icons: bool,
    /// Whether finishing a mouse selection (a body drag or Shift+click
    /// release with a non-empty selection) automatically copies it to
    /// the yank buffer and the clipboard provider. Default
    /// [`DEFAULT_COPY_ON_SELECT`] (`true`). Keyboard selections never
    /// auto-copy; they keep the explicit `Ctrl+C`/`y` path.
    #[serde(default = "default_copy_on_select")]
    pub copy_on_select: bool,
    /// Image rendering mode: `"auto"`, `"halfblock"`, or `"card"`.
    /// Default [`DEFAULT_IMAGE_MODE`] (`"auto"`). Unknown values are
    /// treated as `"auto"` by consumers; existing documents without the
    /// key parse as `"auto"`.
    #[serde(default = "default_image_mode")]
    pub image_mode: String,
    /// Background baked behind rasterized SVGs: `"theme"` (the
    /// default, [`DEFAULT_SVG_BACKGROUND`]), `"white"`, `"black"`, or
    /// `"#rrggbb"`. `"theme"` preserves SVG alpha so the terminal
    /// background shows through; the other values are composited as an
    /// opaque background by the rasterizer. Stored as a raw string
    /// following the `image_mode` precedent and validated by
    /// [`EditorConfig::problems`]; existing documents without the key
    /// parse as `"theme"`.
    #[serde(default = "default_svg_background")]
    pub svg_background: String,
    /// Largest Markdown file (in bytes) given Markdown semantics.
    /// Default [`DEFAULT_MAX_MARKDOWN_BYTES`] (16 MiB). A larger Markdown
    /// file opens as plain, read-only source. Must be at least 1.
    #[serde(default = "default_max_markdown_bytes")]
    pub max_markdown_bytes: usize,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: DEFAULT_TAB_WIDTH,
            scroll_off: DEFAULT_SCROLL_OFF,
            file_icons: DEFAULT_FILE_ICONS,
            copy_on_select: DEFAULT_COPY_ON_SELECT,
            image_mode: DEFAULT_IMAGE_MODE.to_owned(),
            svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
            max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
        }
    }
}

impl EditorConfig {
    /// Validates the editor settings.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidTabWidth`] when `tab_width` is `0` or
    /// greater than [`MAX_TAB_WIDTH`],
    /// [`ConfigError::InvalidMaxMarkdownBytes`] when `max_markdown_bytes`
    /// is `0`, and [`ConfigError::InvalidSvgBackground`] when
    /// `svg_background` is not an accepted value. `scroll_off` has no
    /// upper bound: any value is meaningful (a large value simply keeps
    /// more context visible).
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }

    /// Every validation problem here, in `tab_width`,
    /// `max_markdown_bytes`, `svg_background` order.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = Vec::new();
        if self.tab_width == 0 || self.tab_width > MAX_TAB_WIDTH {
            problems.push(ConfigError::InvalidTabWidth {
                value: self.tab_width,
            });
        }
        if self.max_markdown_bytes == 0 {
            problems.push(ConfigError::InvalidMaxMarkdownBytes {
                value: self.max_markdown_bytes,
            });
        }
        if !svg_background_is_valid(&self.svg_background) {
            problems.push(ConfigError::InvalidSvgBackground {
                value: self.svg_background.clone(),
            });
        }
        problems
    }
}

/// Dynamic-badge network policy (`[badges]`, plan §4). Stored as raw
/// strings/lists like `svg_background` and validated in
/// [`BadgesConfig::problems`]: invalid values are config errors,
/// never silently reset.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BadgesConfig {
    /// Fetch policy: `"strict"` (default) fetches dynamic badges
    /// only from allow-listed https hosts; `"off"` never touches the
    /// network. Case-insensitive. A per-workspace `badges_mode`
    /// overrides this default (see `tide-workspace`).
    #[serde(default = "default_badges_mode")]
    pub mode: String,
    /// Badge service endpoint URL. Default
    /// [`DEFAULT_BADGES_ENDPOINT`] (`https://img.shields.io`). Must
    /// be an https URL with a bare hostname; `http://` is always a
    /// config error. Only the host is used for fetch routing today:
    /// custom-endpoint badge *recognition* at parse time still uses
    /// the default hosts (deferred; touchpoints are the pulldown
    /// badge-recognition options), so badges served from a custom
    /// endpoint host are fetched once recognised via `allow_hosts`,
    /// but are not recognised as badges at parse time yet.
    #[serde(default = "default_badges_endpoint")]
    pub endpoint: String,
    /// Extra allow-listed badge hosts (bare hostnames), on top of
    /// the built-in list (endpoint host, `badgen.net`,
    /// `github.com`). Default empty.
    #[serde(default)]
    pub allow_hosts: Vec<String>,
    /// Disk-cache TTL in seconds for fetched badge data (stale entries
    /// still render instantly and revalidate lazily). Default
    /// [`DEFAULT_BADGES_CACHE_TTL_SECS`] (3600). `0` is meaningful:
    /// every cached entry is immediately stale.
    #[serde(default = "default_badges_cache_ttl_secs")]
    pub cache_ttl_secs: u64,
}

impl Default for BadgesConfig {
    fn default() -> Self {
        Self {
            mode: DEFAULT_BADGES_MODE.to_owned(),
            endpoint: DEFAULT_BADGES_ENDPOINT.to_owned(),
            allow_hosts: Vec::new(),
            cache_ttl_secs: DEFAULT_BADGES_CACHE_TTL_SECS,
        }
    }
}

impl BadgesConfig {
    /// Whether badges are online (`mode = "strict"`, case-insensitive).
    /// Any other value (including an unvalidated invalid mode) reads
    /// as off here; validation is the gatekeeper for loaded configs.
    #[must_use]
    pub fn is_strict(&self) -> bool {
        self.mode.trim().eq_ignore_ascii_case("strict")
    }

    /// Hostname of the configured endpoint (see
    /// [`badges_endpoint_host`]); `None` for an invalid endpoint.
    #[must_use]
    pub fn endpoint_host(&self) -> Option<String> {
        badges_endpoint_host(&self.endpoint)
    }

    /// Every validation problem here, in mode, endpoint, allow_hosts
    /// order.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = Vec::new();
        if !badges_mode_is_valid(&self.mode) {
            problems.push(ConfigError::InvalidBadgesMode {
                value: self.mode.clone(),
            });
        }
        if badges_endpoint_host(&self.endpoint).is_none() {
            problems.push(ConfigError::InvalidBadgesEndpoint {
                value: self.endpoint.clone(),
            });
        }
        for host in &self.allow_hosts {
            if !badges_hostname_is_valid(host) {
                problems.push(ConfigError::InvalidBadgesAllowHost {
                    value: host.clone(),
                });
            }
        }
        problems
    }

    /// Validates the badges settings (first problem only).
    ///
    /// # Errors
    ///
    /// Returns the first problem from [`BadgesConfig::problems`].
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }
}

/// Partial badges settings: a layer merged over a base
/// [`BadgesConfig`] (see [`EditorConfigOverlay`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BadgesConfigOverlay {
    /// Replacement mode, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Replacement endpoint, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Replacement allow-list, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_hosts: Option<Vec<String>>,
    /// Replacement cache TTL, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ttl_secs: Option<u64>,
}

impl BadgesConfigOverlay {
    /// Whether no field is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mode.is_none()
            && self.endpoint.is_none()
            && self.allow_hosts.is_none()
            && self.cache_ttl_secs.is_none()
    }

    /// Problems among the fields that are set.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = Vec::new();
        if let Some(mode) = &self.mode
            && !badges_mode_is_valid(mode)
        {
            problems.push(ConfigError::InvalidBadgesMode {
                value: mode.clone(),
            });
        }
        if let Some(endpoint) = &self.endpoint
            && badges_endpoint_host(endpoint).is_none()
        {
            problems.push(ConfigError::InvalidBadgesEndpoint {
                value: endpoint.clone(),
            });
        }
        if let Some(hosts) = &self.allow_hosts {
            for host in hosts {
                if !badges_hostname_is_valid(host) {
                    problems.push(ConfigError::InvalidBadgesAllowHost {
                        value: host.clone(),
                    });
                }
            }
        }
        problems
    }

    /// Returns `base` with every set field replaced.
    ///
    /// # Errors
    ///
    /// Returns the overlay's (or the merged result's) first
    /// [`ConfigError`].
    pub fn apply_to(&self, base: &BadgesConfig) -> Result<BadgesConfig, ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)?;
        let merged = BadgesConfig {
            mode: self.mode.clone().unwrap_or_else(|| base.mode.clone()),
            endpoint: self
                .endpoint
                .clone()
                .unwrap_or_else(|| base.endpoint.clone()),
            allow_hosts: self
                .allow_hosts
                .clone()
                .unwrap_or_else(|| base.allow_hosts.clone()),
            cache_ttl_secs: self.cache_ttl_secs.unwrap_or(base.cache_ttl_secs),
        };
        merged.validate()?;
        Ok(merged)
    }
}

/// Terminal capability overrides (`[terminal]`).
///
/// Every field is optional: `None` (the default for all of them) means
/// "no override" — consumers auto-detect the capability; `Some(true)` /
/// `Some(false)` force it on/off. Documents without a `[terminal]`
/// section, or without an individual key, parse as `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalConfig {
    /// Kitty graphics protocol override, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kitty_graphics: Option<bool>,
    /// Sixel inline-image override, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sixel: Option<bool>,
    /// OSC 8 hyperlink override, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc8: Option<bool>,
    /// Kitty keyboard protocol override, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kitty_keyboard: Option<bool>,
}

impl TerminalConfig {
    /// Whether no capability override is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kitty_graphics.is_none()
            && self.sixel.is_none()
            && self.osc8.is_none()
            && self.kitty_keyboard.is_none()
    }

    /// Returns `base` with every override set here replaced.
    ///
    /// Field-wise, matching configuration layering: a key set in this
    /// layer wins, an unset (`None`) key keeps the base's value.
    #[must_use]
    pub fn merged_over(self, base: Self) -> Self {
        Self {
            kitty_graphics: self.kitty_graphics.or(base.kitty_graphics),
            sixel: self.sixel.or(base.sixel),
            osc8: self.osc8.or(base.osc8),
            kitty_keyboard: self.kitty_keyboard.or(base.kitty_keyboard),
        }
    }
}

/// Top-level Tide configuration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Config {
    /// Editor settings. A missing/`[editor]`-less document uses defaults.
    #[serde(default)]
    pub editor: EditorConfig,
    /// Badge network policy (`[badges]`). A missing section uses
    /// [`BadgesConfig::default`] (strict, shields.io endpoint).
    #[serde(default)]
    pub badges: BadgesConfig,
    /// Theme name. Default [`DEFAULT_THEME`].
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Log level string (free-form, forwarded to logging setup).
    /// Default [`DEFAULT_LOG_LEVEL`].
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// Terminal capability overrides. A missing `[terminal]` section
    /// uses [`TerminalConfig::default`] (all `None`).
    #[serde(default)]
    pub terminal: TerminalConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            editor: EditorConfig::default(),
            badges: BadgesConfig::default(),
            theme: DEFAULT_THEME.to_owned(),
            log_level: DEFAULT_LOG_LEVEL.to_owned(),
            terminal: TerminalConfig::default(),
        }
    }
}

/// Partial editor settings: a layer merged over a base [`EditorConfig`].
///
/// `None` fields leave the base value untouched, so unlike a deserialized
/// [`EditorConfig`] an overlay can distinguish "unset" from "set to the
/// default". Validate with [`EditorConfigOverlay::validate`] or rely on
/// [`Config::validate`] after [`ConfigOverlay::apply_to`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditorConfigOverlay {
    /// Replacement tab width, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_width: Option<usize>,
    /// Replacement scroll offset, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_off: Option<usize>,
    /// Replacement `file_icons` setting, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_icons: Option<bool>,
    /// Replacement `copy_on_select` setting, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_on_select: Option<bool>,
    /// Replacement `image_mode` setting, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_mode: Option<String>,
    /// Replacement `svg_background` setting, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg_background: Option<String>,
    /// Replacement `max_markdown_bytes` limit, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_markdown_bytes: Option<usize>,
}

impl EditorConfigOverlay {
    /// Whether no field is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tab_width.is_none()
            && self.scroll_off.is_none()
            && self.file_icons.is_none()
            && self.copy_on_select.is_none()
            && self.image_mode.is_none()
            && self.svg_background.is_none()
            && self.max_markdown_bytes.is_none()
    }

    /// Validates only the fields that are set.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidTabWidth`] for a set `tab_width` of
    /// `0` or above [`MAX_TAB_WIDTH`],
    /// [`ConfigError::InvalidMaxMarkdownBytes`] for a set
    /// `max_markdown_bytes` of `0`, and
    /// [`ConfigError::InvalidSvgBackground`] for a set `svg_background`
    /// that is not an accepted value.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }

    /// Problems among the fields that are set, in `tab_width`,
    /// `max_markdown_bytes`, `svg_background` order.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = Vec::new();
        if let Some(tab_width) = self.tab_width
            && (tab_width == 0 || tab_width > MAX_TAB_WIDTH)
        {
            problems.push(ConfigError::InvalidTabWidth { value: tab_width });
        }
        if self.max_markdown_bytes == Some(0) {
            problems.push(ConfigError::InvalidMaxMarkdownBytes { value: 0 });
        }
        if let Some(svg_background) = &self.svg_background
            && !svg_background_is_valid(svg_background)
        {
            problems.push(ConfigError::InvalidSvgBackground {
                value: svg_background.clone(),
            });
        }
        problems
    }

    /// Returns `base` with every set field replaced.
    ///
    /// # Errors
    ///
    /// Returns the overlay's (or the merged result's) first
    /// [`ConfigError`]. Previously infallible, which let callers
    /// silently manufacture an invalid config; validation policy is
    /// "errors, never silently reset" (crate docs), so this now checks.
    pub fn apply_to(&self, base: &EditorConfig) -> Result<EditorConfig, ConfigError> {
        self.validate()?;
        let merged = EditorConfig {
            tab_width: self.tab_width.unwrap_or(base.tab_width),
            scroll_off: self.scroll_off.unwrap_or(base.scroll_off),
            file_icons: self.file_icons.unwrap_or(base.file_icons),
            copy_on_select: self.copy_on_select.unwrap_or(base.copy_on_select),
            image_mode: self
                .image_mode
                .clone()
                .unwrap_or_else(|| base.image_mode.clone()),
            svg_background: self
                .svg_background
                .clone()
                .unwrap_or_else(|| base.svg_background.clone()),
            max_markdown_bytes: self.max_markdown_bytes.unwrap_or(base.max_markdown_bytes),
        };
        merged.validate()?;
        Ok(merged)
    }
}

/// Partial top-level configuration: a layer merged over a base [`Config`]
/// (typically defaults, or an earlier layer). See [`EditorConfigOverlay`].
///
/// Terminal overrides merge field-wise: a `[terminal]` key set in the
/// layer replaces the base's value for that capability, while unset keys
/// keep the base's overrides (see [`TerminalConfig::merged_over`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOverlay {
    /// Editor layer, if any editor key is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<EditorConfigOverlay>,
    /// Badges layer, if any badges key is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badges: Option<BadgesConfigOverlay>,
    /// Replacement theme, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Replacement log level, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,
    /// Terminal capability overrides, merged field-wise over the base.
    #[serde(default, skip_serializing_if = "TerminalConfig::is_empty")]
    pub terminal: TerminalConfig,
}

impl ConfigOverlay {
    /// Whether no field is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.editor
            .as_ref()
            .is_none_or(EditorConfigOverlay::is_empty)
            && self
                .badges
                .as_ref()
                .is_none_or(BadgesConfigOverlay::is_empty)
            && self.theme.is_none()
            && self.log_level.is_none()
            && self.terminal.is_empty()
    }

    /// Validates only the fields that are set.
    ///
    /// # Errors
    ///
    /// Returns the first problem: editor, then theme, then log level.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }

    /// Every problem among the fields that are set, in editor, theme,
    /// log-level order.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = Vec::new();
        if let Some(editor) = &self.editor {
            problems.extend(editor.problems());
        }
        if let Some(badges) = &self.badges {
            problems.extend(badges.problems());
        }
        if self.theme.as_deref().is_some_and(|t| t.trim().is_empty()) {
            problems.push(ConfigError::EmptyTheme);
        }
        if self
            .log_level
            .as_deref()
            .is_some_and(|level| level.trim().is_empty())
        {
            problems.push(ConfigError::EmptyLogLevel);
        }
        problems
    }

    /// Returns `base` with every set field replaced, validated.
    ///
    /// # Errors
    ///
    /// Returns the first [`ConfigError`] from overlay validation or
    /// from validating the merged result (the base itself may be the
    /// invalid part). Previously infallible with an unvalidated result.
    pub fn apply_to(&self, base: &Config) -> Result<Config, ConfigError> {
        self.validate()?;
        let merged = Config {
            editor: match &self.editor {
                Some(editor) => editor.apply_to(&base.editor)?,
                None => base.editor.clone(),
            },
            badges: match &self.badges {
                Some(badges) => badges.apply_to(&base.badges)?,
                None => base.badges.clone(),
            },
            theme: self.theme.clone().unwrap_or_else(|| base.theme.clone()),
            log_level: self
                .log_level
                .clone()
                .unwrap_or_else(|| base.log_level.clone()),
            terminal: self.terminal.merged_over(base.terminal),
        };
        merged.validate()?;
        Ok(merged)
    }
}

impl Config {
    /// Every validation problem in this configuration, in the order
    /// [`Config::validate`] checks them (editor, theme, log level). Empty
    /// when valid. Unlike `validate`, this does not stop at the first error.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        let mut problems = self.editor.problems();
        problems.extend(self.badges.problems());
        if self.theme.trim().is_empty() {
            problems.push(ConfigError::EmptyTheme);
        }
        if self.log_level.trim().is_empty() {
            problems.push(ConfigError::EmptyLogLevel);
        }
        problems
    }

    /// Validates the whole configuration.
    ///
    /// # Errors
    ///
    /// Returns the first [`ConfigError`] encountered: editor validation
    /// first, then theme, then log level.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_documented_values() {
        let config = Config::default();
        assert_eq!(config.editor.tab_width, 4);
        assert_eq!(config.editor.scroll_off, 3);
        assert!(config.editor.file_icons);
        assert!(config.editor.copy_on_select);
        assert_eq!(config.editor.copy_on_select, DEFAULT_COPY_ON_SELECT);
        assert_eq!(config.editor.image_mode, "auto");
        assert_eq!(config.editor.image_mode, DEFAULT_IMAGE_MODE);
        assert_eq!(config.editor.svg_background, "theme");
        assert_eq!(config.editor.svg_background, DEFAULT_SVG_BACKGROUND);
        assert_eq!(config.editor.max_markdown_bytes, 16 * 1024 * 1024);
        assert_eq!(config.editor.max_markdown_bytes, DEFAULT_MAX_MARKDOWN_BYTES);
        assert_eq!(config.theme, "default");
        assert_eq!(config.log_level, "info");
        assert_eq!(config.terminal, TerminalConfig::default());
        assert!(config.terminal.kitty_graphics.is_none());
        assert!(config.terminal.sixel.is_none());
        assert!(config.terminal.osc8.is_none());
        assert!(config.terminal.kitty_keyboard.is_none());
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn editor_defaults_match_documented_values() {
        let editor = EditorConfig::default();
        assert_eq!(editor.tab_width, DEFAULT_TAB_WIDTH);
        assert_eq!(editor.scroll_off, DEFAULT_SCROLL_OFF);
        assert_eq!(editor.file_icons, DEFAULT_FILE_ICONS);
        assert!(editor.file_icons);
        assert_eq!(editor.copy_on_select, DEFAULT_COPY_ON_SELECT);
        assert!(editor.copy_on_select);
        assert_eq!(editor.image_mode, DEFAULT_IMAGE_MODE);
        assert_eq!(editor.svg_background, DEFAULT_SVG_BACKGROUND);
        assert_eq!(editor.max_markdown_bytes, DEFAULT_MAX_MARKDOWN_BYTES);
        assert_eq!(editor.validate(), Ok(()));
    }

    #[test]
    fn valid_custom_values_pass_validation() {
        let config = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH,
                scroll_off: 10_000,
                file_icons: false,
                copy_on_select: true,
                image_mode: "halfblock".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            theme: "solarized-dark".to_owned(),
            log_level: "debug".to_owned(),
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                sixel: Some(false),
                osc8: Some(true),
                kitty_keyboard: Some(false),
            },
        };
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn zero_tab_width_is_rejected_not_clamped() {
        let editor = EditorConfig {
            tab_width: 0,
            ..EditorConfig::default()
        };
        assert_eq!(
            editor.validate(),
            Err(ConfigError::InvalidTabWidth { value: 0 })
        );
    }

    #[test]
    fn oversized_tab_width_is_rejected() {
        let config = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH + 1,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        assert_eq!(
            config.validate(),
            Err(ConfigError::InvalidTabWidth {
                value: MAX_TAB_WIDTH + 1
            })
        );
    }

    #[test]
    fn empty_theme_is_rejected() {
        for theme in ["", "   "] {
            let config = Config {
                badges: BadgesConfig::default(),
                theme: theme.to_owned(),
                ..Config::default()
            };
            assert_eq!(config.validate(), Err(ConfigError::EmptyTheme));
        }
    }

    #[test]
    fn empty_log_level_is_rejected() {
        for log_level in ["", "  "] {
            let config = Config {
                badges: BadgesConfig::default(),
                log_level: log_level.to_owned(),
                ..Config::default()
            };
            assert_eq!(config.validate(), Err(ConfigError::EmptyLogLevel));
        }
    }

    #[test]
    fn overlay_only_replaces_set_fields() {
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: 8,
                scroll_off: 9,
                file_icons: false,
                copy_on_select: true,
                image_mode: "halfblock".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            theme: "base".to_owned(),
            log_level: "warn".to_owned(),
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                ..TerminalConfig::default()
            },
        };
        let overlay = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                tab_width: Some(2),
                scroll_off: None,
                file_icons: None,
                copy_on_select: None,
                image_mode: Some("card".to_owned()),
                svg_background: None,
                max_markdown_bytes: None,
            }),
            theme: Some("over".to_owned()),
            log_level: None,
            terminal: TerminalConfig::default(),
        };
        let merged = overlay.apply_to(&base).expect("valid overlay");
        assert_eq!(merged.editor.tab_width, 2);
        assert_eq!(merged.editor.scroll_off, 9);
        assert!(!merged.editor.file_icons);
        assert_eq!(merged.editor.image_mode, "card");
        assert_eq!(merged.terminal, base.terminal);
        assert_eq!(merged.theme, "over");
        assert_eq!(merged.log_level, "warn");
        assert_eq!(merged.validate(), Ok(()));
        assert!(ConfigOverlay::default().is_empty());
        assert!(!overlay.is_empty());
    }

    #[test]
    fn terminal_overlay_merges_field_wise_over_base() {
        let base = Config {
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                osc8: Some(false),
                ..TerminalConfig::default()
            },
            ..Config::default()
        };
        let overlay = ConfigOverlay {
            terminal: TerminalConfig {
                sixel: Some(true),
                osc8: Some(true),
                ..TerminalConfig::default()
            },
            ..ConfigOverlay::default()
        };
        assert!(!overlay.is_empty());
        let merged = overlay.apply_to(&base).expect("valid overlay");
        assert_eq!(
            merged.terminal,
            TerminalConfig {
                kitty_graphics: Some(true), // kept from base
                sixel: Some(true),          // added by overlay
                osc8: Some(true),           // replaced by overlay
                kitty_keyboard: None,       // unset in both
            }
        );
        // An empty terminal layer leaves the base's overrides untouched.
        assert_eq!(
            ConfigOverlay::default()
                .apply_to(&base)
                .expect("empty overlay")
                .terminal,
            base.terminal
        );
    }

    #[test]
    fn overlay_validation_checks_only_set_fields() {
        let bad = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                tab_width: Some(0),
                ..EditorConfigOverlay::default()
            }),
            theme: Some(" ".to_owned()),
            log_level: None,
            terminal: TerminalConfig::default(),
        };
        assert_eq!(
            bad.validate(),
            Err(ConfigError::InvalidTabWidth { value: 0 })
        );
        let bad_theme = ConfigOverlay {
            badges: None,
            theme: Some(String::new()),
            ..ConfigOverlay::default()
        };
        assert_eq!(bad_theme.validate(), Err(ConfigError::EmptyTheme));
        assert_eq!(ConfigOverlay::default().validate(), Ok(()));
    }

    #[test]
    fn problems_reports_every_invalid_field() {
        let config = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: 0,
                scroll_off: 0,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            theme: String::new(),
            log_level: " ".to_owned(),
            ..Config::default()
        };
        assert_eq!(
            config.problems(),
            vec![
                ConfigError::InvalidTabWidth { value: 0 },
                ConfigError::EmptyTheme,
                ConfigError::EmptyLogLevel,
            ]
        );
        assert!(Config::default().problems().is_empty());
    }

    #[test]
    fn apply_to_rejects_invalid_overlay_and_invalid_base() {
        let bad = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                tab_width: Some(0),
                ..EditorConfigOverlay::default()
            }),
            ..ConfigOverlay::default()
        };
        assert_eq!(
            bad.apply_to(&Config::default()),
            Err(ConfigError::InvalidTabWidth { value: 0 })
        );
        // An empty overlay over an invalid base surfaces the base error
        // instead of silently propagating it.
        let invalid_base = Config {
            badges: BadgesConfig::default(),
            theme: String::new(),
            ..Config::default()
        };
        assert_eq!(
            ConfigOverlay::default().apply_to(&invalid_base),
            Err(ConfigError::EmptyTheme)
        );
        assert_eq!(
            ConfigError::InvalidTabWidth { value: 0 }.field(),
            "editor.tab_width"
        );
        assert_eq!(ConfigError::EmptyTheme.field(), "theme");
        assert_eq!(ConfigError::EmptyLogLevel.field(), "log_level");
    }

    #[test]
    fn error_messages_are_descriptive() {
        let err = ConfigError::InvalidTabWidth { value: 0 };
        assert!(err.to_string().contains("tab_width"));
        assert!(err.to_string().contains('0'));
    }

    #[test]
    fn editor_overlay_apply_to_only_replaces_set_fields() {
        let base = EditorConfig {
            tab_width: 8,
            scroll_off: 9,
            file_icons: true,
            copy_on_select: true,
            image_mode: "auto".to_owned(),
            svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
            max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
        };
        assert_eq!(
            EditorConfigOverlay::default()
                .apply_to(&base)
                .expect("empty overlay"),
            base,
            "empty overlay is the identity"
        );
        assert!(EditorConfigOverlay::default().is_empty());
        assert_eq!(
            EditorConfigOverlay {
                scroll_off: Some(1),
                ..EditorConfigOverlay::default()
            }
            .apply_to(&base)
            .expect("valid overlay"),
            EditorConfig {
                tab_width: 8,
                scroll_off: 1,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES
            }
        );
        assert_eq!(
            EditorConfigOverlay {
                tab_width: Some(3),
                ..EditorConfigOverlay::default()
            }
            .apply_to(&base)
            .expect("valid overlay"),
            EditorConfig {
                tab_width: 3,
                scroll_off: 9,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES
            }
        );
        assert_eq!(
            EditorConfigOverlay {
                tab_width: Some(2),
                scroll_off: Some(0),
                ..EditorConfigOverlay::default()
            }
            .apply_to(&base)
            .expect("valid overlay"),
            EditorConfig {
                tab_width: 2,
                scroll_off: 0,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES
            },
            "scroll_off = 0 is a meaningful set value, not unset"
        );
        // A set `file_icons` overrides the base; unset preserves it (above).
        let icons_off = EditorConfigOverlay {
            file_icons: Some(false),
            ..EditorConfigOverlay::default()
        };
        assert!(!icons_off.is_empty());
        assert_eq!(
            icons_off.apply_to(&base).expect("valid overlay"),
            EditorConfig {
                tab_width: 8,
                scroll_off: 9,
                file_icons: false,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES
            },
            "file_icons = false is a meaningful set value, not unset"
        );
        assert!(
            EditorConfigOverlay {
                file_icons: Some(true),
                ..EditorConfigOverlay::default()
            }
            .apply_to(&EditorConfig {
                file_icons: false,
                copy_on_select: true,
                ..base.clone()
            })
            .expect("valid overlay")
            .file_icons
        );
        // apply_to never mutates the base.
        assert_eq!(
            base,
            EditorConfig {
                tab_width: 8,
                scroll_off: 9,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES
            }
        );
    }

    #[test]
    fn overlay_edge_cases_empty_editor_and_log_level_only_problems() {
        // An editor overlay with nothing set counts as empty at the
        // top level and merges as the identity.
        let overlay = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay::default()),
            ..ConfigOverlay::default()
        };
        assert!(overlay.is_empty());
        assert_eq!(
            overlay.apply_to(&Config::default()).expect("valid"),
            Config::default()
        );

        // A set-but-empty log_level is the one overlay branch not
        // covered elsewhere; editor-set values pass when valid.
        let bad_log = ConfigOverlay {
            badges: None,
            log_level: Some("  ".to_owned()),
            ..ConfigOverlay::default()
        };
        assert_eq!(bad_log.validate(), Err(ConfigError::EmptyLogLevel));
        assert!(!bad_log.is_empty());
        let good = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                tab_width: Some(MAX_TAB_WIDTH),
                scroll_off: Some(0),
                file_icons: Some(false),
                copy_on_select: Some(false),
                image_mode: Some("card".to_owned()),
                svg_background: Some("white".to_owned()),
                max_markdown_bytes: None,
            }),
            log_level: Some("trace".to_owned()),
            ..ConfigOverlay::default()
        };
        assert_eq!(good.validate(), Ok(()));
        assert!(!good.is_empty());
        // A `file_icons`-only overlay is not empty and validates cleanly:
        // every `bool` is meaningful, so there is nothing to reject.
        let icons_only = EditorConfigOverlay {
            file_icons: Some(false),
            ..EditorConfigOverlay::default()
        };
        assert!(!icons_only.is_empty());
        assert_eq!(icons_only.validate(), Ok(()));
        assert!(icons_only.problems().is_empty());

        // problems() reports each single-field failure on its own, in
        // editor/theme/log-level order, without inventing extras.
        let only_theme = Config {
            badges: BadgesConfig::default(),
            theme: " ".to_owned(),
            ..Config::default()
        };
        assert_eq!(only_theme.problems(), vec![ConfigError::EmptyTheme]);
        let only_tab = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH + 5,
                scroll_off: 3,
                file_icons: true,
                copy_on_select: true,
                image_mode: "auto".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            ..Config::default()
        };
        assert_eq!(
            only_tab.problems(),
            vec![ConfigError::InvalidTabWidth {
                value: MAX_TAB_WIDTH + 5
            }]
        );
        let theme_and_log = Config {
            badges: BadgesConfig::default(),
            theme: String::new(),
            log_level: String::new(),
            ..Config::default()
        };
        assert_eq!(
            theme_and_log.problems(),
            vec![ConfigError::EmptyTheme, ConfigError::EmptyLogLevel]
        );
    }

    #[test]
    fn image_mode_overlay_merges_and_unknown_values_are_allowed() {
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                image_mode: "halfblock".to_owned(),
                ..EditorConfig::default()
            },
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                osc8: Some(false),
                ..TerminalConfig::default()
            },
            ..Config::default()
        };
        // A set `image_mode` replaces the base; the terminal section
        // (which has no overlay layer) is preserved untouched.
        let overlay = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                image_mode: Some("card".to_owned()),
                ..EditorConfigOverlay::default()
            }),
            ..ConfigOverlay::default()
        };
        assert!(!overlay.is_empty());
        let merged = overlay.apply_to(&base).expect("valid overlay");
        assert_eq!(merged.editor.image_mode, "card");
        assert_eq!(merged.terminal, base.terminal);

        // Unset preserves the base value.
        let merged = ConfigOverlay::default()
            .apply_to(&base)
            .expect("empty overlay");
        assert_eq!(merged.editor.image_mode, "halfblock");

        // Unknown values are not rejected here: consumers treat them
        // as "auto", so validation has nothing to say about them.
        let unknown = EditorConfigOverlay {
            image_mode: Some("bogus".to_owned()),
            ..EditorConfigOverlay::default()
        };
        assert!(!unknown.is_empty());
        assert_eq!(unknown.validate(), Ok(()));
        assert_eq!(
            unknown
                .apply_to(&base.editor)
                .expect("unknown image_mode applies")
                .image_mode,
            "bogus"
        );
    }

    #[test]
    fn zero_max_markdown_bytes_is_rejected_not_no_limit() {
        let editor = EditorConfig {
            max_markdown_bytes: 0,
            ..EditorConfig::default()
        };
        assert_eq!(
            editor.validate(),
            Err(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
        );
        assert_eq!(
            ConfigError::InvalidMaxMarkdownBytes { value: 0 }.field(),
            "editor.max_markdown_bytes"
        );
        assert!(
            ConfigError::InvalidMaxMarkdownBytes { value: 0 }
                .to_string()
                .contains("max_markdown_bytes")
        );
        // problems() orders editor fields tab_width, then max_markdown_bytes.
        let both_bad = EditorConfig {
            tab_width: 0,
            max_markdown_bytes: 0,
            ..EditorConfig::default()
        };
        assert_eq!(
            both_bad.problems(),
            vec![
                ConfigError::InvalidTabWidth { value: 0 },
                ConfigError::InvalidMaxMarkdownBytes { value: 0 },
            ]
        );
        // Overlay: set-to-zero is rejected, unset is fine.
        let bad = EditorConfigOverlay {
            max_markdown_bytes: Some(0),
            ..EditorConfigOverlay::default()
        };
        assert!(!bad.is_empty());
        assert_eq!(
            bad.validate(),
            Err(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
        );
        assert_eq!(
            bad.apply_to(&EditorConfig::default()),
            Err(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
        );
    }

    #[test]
    fn max_markdown_bytes_overlay_merges_set_only() {
        let base = EditorConfig {
            max_markdown_bytes: 2048,
            ..EditorConfig::default()
        };
        // Unset preserves the base; the overlay is empty.
        assert!(EditorConfigOverlay::default().is_empty());
        assert_eq!(
            EditorConfigOverlay::default()
                .apply_to(&base)
                .expect("empty overlay")
                .max_markdown_bytes,
            2048
        );
        // Set replaces the base (including through ConfigOverlay).
        let overlay = EditorConfigOverlay {
            max_markdown_bytes: Some(4096),
            ..EditorConfigOverlay::default()
        };
        assert!(!overlay.is_empty());
        assert_eq!(
            overlay
                .apply_to(&base)
                .expect("valid overlay")
                .max_markdown_bytes,
            4096
        );
        let merged = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                max_markdown_bytes: Some(8192),
                ..EditorConfigOverlay::default()
            }),
            ..ConfigOverlay::default()
        }
        .apply_to(&Config {
            badges: BadgesConfig::default(),
            editor: base.clone(),
            ..Config::default()
        })
        .expect("valid overlay");
        assert_eq!(merged.editor.max_markdown_bytes, 8192);
        assert_eq!(base.max_markdown_bytes, 2048, "base is not mutated");
    }

    #[test]
    fn copy_on_select_defaults_true_and_overlay_merges_set_only() {
        // Default is on, in both the full config and a bare editor config.
        assert!(EditorConfig::default().copy_on_select);

        // Like `file_icons`, any `bool` is meaningful: a set `false`
        // overrides the base, unset preserves it, and a set-only overlay
        // is neither empty nor invalid.
        let base = EditorConfig {
            copy_on_select: true,
            ..EditorConfig::default()
        };
        assert!(EditorConfigOverlay::default().is_empty());
        assert!(
            EditorConfigOverlay::default()
                .apply_to(&base)
                .expect("empty overlay")
                .copy_on_select
        );
        let off = EditorConfigOverlay {
            copy_on_select: Some(false),
            ..EditorConfigOverlay::default()
        };
        assert!(!off.is_empty());
        assert_eq!(off.validate(), Ok(()));
        assert!(off.problems().is_empty());
        assert!(
            !off.apply_to(&base).expect("valid overlay").copy_on_select,
            "copy_on_select = false is a meaningful set value, not unset"
        );
        let on_over_off = EditorConfigOverlay {
            copy_on_select: Some(true),
            ..EditorConfigOverlay::default()
        };
        assert!(
            on_over_off
                .apply_to(&EditorConfig {
                    copy_on_select: false,
                    ..base.clone()
                })
                .expect("valid overlay")
                .copy_on_select
        );
        // Through ConfigOverlay as well, and the base is not mutated.
        let merged = ConfigOverlay {
            badges: None,
            editor: Some(off.clone()),
            ..ConfigOverlay::default()
        }
        .apply_to(&Config::default())
        .expect("valid overlay");
        assert!(!merged.editor.copy_on_select);
        assert!(base.copy_on_select, "base is not mutated");
    }

    #[test]
    fn svg_background_defaults_theme_and_valid_forms_pass() {
        assert_eq!(EditorConfig::default().svg_background, "theme");
        assert_eq!(
            EditorConfig::default().svg_background,
            DEFAULT_SVG_BACKGROUND
        );
        // Named values fold case and ignore surrounding whitespace,
        // like `image_mode` consumers; hex accepts either digit case.
        for value in [
            "theme",
            "Theme",
            "THEME",
            " theme ",
            "white",
            "White",
            "WHITE",
            " white ",
            "black",
            "BLACK",
            " black ",
            "#112233",
            "#AABBCC",
            "#a1b2c3",
            " #00ff00 ",
        ] {
            let editor = EditorConfig {
                svg_background: value.to_owned(),
                ..EditorConfig::default()
            };
            assert_eq!(editor.validate(), Ok(()), "{value:?} must be valid");
            assert!(editor.problems().is_empty(), "{value:?}");
        }
    }

    #[test]
    fn svg_background_invalid_values_are_rejected() {
        for value in [
            "",
            "   ",
            "auto",
            "dark",
            "transparent",
            "#fff",
            "#11223",
            "#1122334",
            "#gggggg",
            "#11223g",
            "112233",
            "##112233",
            "#11 2233",
        ] {
            let editor = EditorConfig {
                svg_background: value.to_owned(),
                ..EditorConfig::default()
            };
            let expected = ConfigError::InvalidSvgBackground {
                value: value.to_owned(),
            };
            assert_eq!(editor.validate(), Err(expected.clone()), "{value:?}");
            assert_eq!(expected.field(), "editor.svg_background");
            assert!(
                expected.to_string().contains("svg_background"),
                "{expected}"
            );
            assert_eq!(editor.problems(), vec![expected], "{value:?}");
        }
        // problems() orders editor fields tab_width, max_markdown_bytes,
        // then svg_background.
        let all_bad = EditorConfig {
            tab_width: 0,
            max_markdown_bytes: 0,
            svg_background: "bogus".to_owned(),
            ..EditorConfig::default()
        };
        assert_eq!(
            all_bad.problems(),
            vec![
                ConfigError::InvalidTabWidth { value: 0 },
                ConfigError::InvalidMaxMarkdownBytes { value: 0 },
                ConfigError::InvalidSvgBackground {
                    value: "bogus".to_owned()
                },
            ]
        );
    }

    #[test]
    fn svg_background_overlay_merges_set_only_and_validates_set_fields() {
        let base = EditorConfig {
            svg_background: "black".to_owned(),
            ..EditorConfig::default()
        };
        // Unset preserves the base; the overlay is empty.
        assert!(EditorConfigOverlay::default().is_empty());
        assert_eq!(
            EditorConfigOverlay::default()
                .apply_to(&base)
                .expect("empty overlay")
                .svg_background,
            "black"
        );
        // Set replaces the base (including through ConfigOverlay).
        let overlay = EditorConfigOverlay {
            svg_background: Some("#010203".to_owned()),
            ..EditorConfigOverlay::default()
        };
        assert!(!overlay.is_empty());
        assert_eq!(overlay.validate(), Ok(()));
        assert_eq!(
            overlay
                .apply_to(&base)
                .expect("valid overlay")
                .svg_background,
            "#010203"
        );
        let merged = ConfigOverlay {
            badges: None,
            editor: Some(EditorConfigOverlay {
                svg_background: Some("white".to_owned()),
                ..EditorConfigOverlay::default()
            }),
            ..ConfigOverlay::default()
        }
        .apply_to(&Config {
            badges: BadgesConfig::default(),
            editor: base.clone(),
            ..Config::default()
        })
        .expect("valid overlay");
        assert_eq!(merged.editor.svg_background, "white");
        assert_eq!(base.svg_background, "black", "base is not mutated");

        // A set-but-invalid value is rejected by overlay validation
        // and by apply_to; unset fields are not checked.
        let bad = EditorConfigOverlay {
            svg_background: Some("bogus".to_owned()),
            ..EditorConfigOverlay::default()
        };
        let expected = ConfigError::InvalidSvgBackground {
            value: "bogus".to_owned(),
        };
        assert!(!bad.is_empty());
        assert_eq!(bad.validate(), Err(expected.clone()));
        assert_eq!(bad.problems(), vec![expected.clone()]);
        assert_eq!(bad.apply_to(&base), Err(expected));
    }

    #[test]
    fn badges_defaults_strict_shields_and_validation() {
        let badges = BadgesConfig::default();
        assert_eq!(badges.mode, "strict");
        assert!(badges.is_strict());
        assert_eq!(badges.endpoint, "https://img.shields.io");
        assert_eq!(badges.endpoint_host().as_deref(), Some("img.shields.io"));
        assert!(badges.allow_hosts.is_empty());
        assert_eq!(badges.cache_ttl_secs, 3600);
        assert_eq!(badges.validate(), Ok(()));
        assert_eq!(Config::default().badges, badges);

        // Case/whitespace folding for mode; custom endpoint host.
        let custom = BadgesConfig {
            mode: " OFF ".to_owned(),
            endpoint: "https://badges.example.com".to_owned(),
            allow_hosts: vec!["badges.example.com".to_owned(), "localhost".to_owned()],
            cache_ttl_secs: 0,
        };
        assert!(!custom.is_strict());
        assert_eq!(
            custom.endpoint_host().as_deref(),
            Some("badges.example.com")
        );
        assert_eq!(custom.validate(), Ok(()));

        // Invalid mode / http endpoint / bad allow-list entries are
        // errors with stable field() names, in mode/endpoint/hosts order.
        let bad = BadgesConfig {
            mode: "permissive".to_owned(),
            endpoint: "http://img.shields.io".to_owned(),
            allow_hosts: vec!["https://evil.example".to_owned(), "a..b".to_owned()],
            ..BadgesConfig::default()
        };
        assert_eq!(
            bad.problems(),
            vec![
                ConfigError::InvalidBadgesMode {
                    value: "permissive".to_owned()
                },
                ConfigError::InvalidBadgesEndpoint {
                    value: "http://img.shields.io".to_owned()
                },
                ConfigError::InvalidBadgesAllowHost {
                    value: "https://evil.example".to_owned()
                },
                ConfigError::InvalidBadgesAllowHost {
                    value: "a..b".to_owned()
                },
            ]
        );
        assert_eq!(
            ConfigError::InvalidBadgesMode {
                value: String::new()
            }
            .field(),
            "badges.mode"
        );
        assert_eq!(
            ConfigError::InvalidBadgesEndpoint {
                value: String::new()
            }
            .field(),
            "badges.endpoint"
        );
        assert_eq!(
            ConfigError::InvalidBadgesAllowHost {
                value: String::new()
            }
            .field(),
            "badges.allow_hosts"
        );
        for endpoint in [
            "img.shields.io",
            "https://",
            "https://a_b.example",
            "ftp://x.example",
        ] {
            assert_eq!(badges_endpoint_host(endpoint), None, "{endpoint:?}");
        }
    }

    #[test]
    fn badges_overlay_merges_set_only_and_validates() {
        let base = BadgesConfig {
            cache_ttl_secs: 99,
            ..BadgesConfig::default()
        };
        assert!(BadgesConfigOverlay::default().is_empty());
        let overlay = BadgesConfigOverlay {
            mode: Some("off".to_owned()),
            ..BadgesConfigOverlay::default()
        };
        assert!(!overlay.is_empty());
        let merged = overlay.apply_to(&base).expect("valid overlay");
        assert_eq!(merged.mode, "off");
        assert_eq!(merged.cache_ttl_secs, 99, "unset fields keep the base");

        let bad = BadgesConfigOverlay {
            endpoint: Some("http://x.example".to_owned()),
            ..BadgesConfigOverlay::default()
        };
        assert_eq!(
            bad.apply_to(&base),
            Err(ConfigError::InvalidBadgesEndpoint {
                value: "http://x.example".to_owned()
            })
        );

        // Through ConfigOverlay.
        let merged = ConfigOverlay {
            badges: Some(BadgesConfigOverlay {
                cache_ttl_secs: Some(7),
                ..BadgesConfigOverlay::default()
            }),
            ..ConfigOverlay::default()
        }
        .apply_to(&Config {
            badges: base.clone(),
            ..Config::default()
        })
        .expect("valid overlay");
        assert_eq!(merged.badges.cache_ttl_secs, 7);
        assert_eq!(merged.badges.mode, "strict");
    }

    #[test]
    fn terminal_config_defaults_all_none() {
        let terminal = TerminalConfig::default();
        assert!(terminal.kitty_graphics.is_none());
        assert!(terminal.sixel.is_none());
        assert!(terminal.osc8.is_none());
        assert!(terminal.kitty_keyboard.is_none());
    }
}
