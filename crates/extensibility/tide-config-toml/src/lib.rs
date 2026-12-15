//! TOML persistence for [`tide_config_model::Config`].
//!
//! - [`load`] reads a partial document: missing keys fall back to
//!   [`tide_config_model::Config::default`] values (serde defaults), and a
//!   missing file yields defaults rather than an error.
//! - Loaded configurations are validated; invalid values (see
//!   `tide-config-model`) are an error, never silently reset.
//! - `[editor] file_icons` defaults to `true`
//!   ([`tide_config_model::DEFAULT_FILE_ICONS`]), so existing documents
//!   without the key keep Nerd Font file/folder icons on. It requires a
//!   Nerd Font as the terminal font (e.g. an OpenMonoNerd bundle); set
//!   `file_icons = false` on terminals without one to avoid tofu.
//! - `[editor] copy_on_select` defaults to `true`
//!   ([`tide_config_model::DEFAULT_COPY_ON_SELECT`]), so finishing a
//!   mouse selection copies it automatically; set `copy_on_select =
//!   false` to require an explicit `Ctrl+C`/`y`. Like `file_icons`, any
//!   `bool` is meaningful and needs no validation.
//! - `[editor] max_markdown_bytes` defaults to 16 MiB
//!   ([`tide_config_model::DEFAULT_MAX_MARKDOWN_BYTES`]); larger Markdown
//!   files open as plain, read-only source. `0` is a validation error.
//! - `[editor] image_mode` defaults to `"auto"`
//!   ([`tide_config_model::DEFAULT_IMAGE_MODE`]); recognised values are
//!   `auto`/`halfblock`/`card`, and unknown values are treated as
//!   `auto` by consumers.
//! - `[editor] svg_background` defaults to `"theme"`
//!   ([`tide_config_model::DEFAULT_SVG_BACKGROUND`]); accepted values
//!   are `theme`/`white`/`black` (case-insensitive) or `#rrggbb` —
//!   anything else is a validation error. `[terminal]` keys (`kitty_graphics`, `sixel`,
//!   `osc8`, `kitty_keyboard`) are optional `bool` overrides: absent
//!   (the default) means no override/auto-detect. Old documents without
//!   either key still load with these defaults. The merged-over loaders
//!   go through `ConfigOverlay`, which merges `[terminal]` keys
//!   field-wise: a key set in the overlay document replaces the base's
//!   value, an absent key keeps it (see `load_merged_over`).
//! - [`save`] / [`render`] preserve unknown keys and comments already in
//!   the file by editing the document in place with `toml_edit`, updating
//!   only the known keys. An existing file that does not parse is an error
//!   and is left untouched.
//!
//! Writes are atomic-ish: the rendered document goes to a temporary
//! sibling file in the same directory and is then renamed over the
//! target (same-filesystem rename), so a crash mid-write cannot leave
//! a truncated config behind — the pattern `tide-session` and
//! `tide-workspace` already use for their stores. There is no lock,
//! so concurrent saves are last-writer-wins; see the crate README.

#![forbid(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use tide_config_model::{
    BadgesConfig, BadgesConfigOverlay, Config, ConfigError, ConfigOverlay,
    DEFAULT_BADGES_CACHE_TTL_SECS, DEFAULT_BADGES_ENDPOINT, DEFAULT_BADGES_MODE,
    DEFAULT_COPY_ON_SELECT, DEFAULT_FILE_ICONS, DEFAULT_IMAGE_MODE, DEFAULT_LOG_LEVEL,
    DEFAULT_MAX_MARKDOWN_BYTES, DEFAULT_SCROLL_OFF, DEFAULT_SVG_BACKGROUND, DEFAULT_TAB_WIDTH,
    DEFAULT_THEME, EditorConfig, EditorConfigOverlay, MAX_TAB_WIDTH, TerminalConfig,
};

/// Errors returned by TOML load/save operations.
///
/// One taxonomy, mirroring `tide-config-model`'s field-carrying style:
/// `Io`/`Parse` carry the path they failed at (`Parse` uses
/// `path: None` for in-memory strings), `Invalid` wraps the model
/// error, and `ExistingDocumentParse` is the `render`-only refusal to
/// clobber an unparseable existing file. The old separate
/// `Parse{path}` / `ParseStr(#[from])` pair (and the string-rewriting
/// in every loader to convert one into the other) is gone.
#[derive(Debug, thiserror::Error)]
pub enum ConfigTomlError {
    /// Reading or writing the file failed.
    #[error("config io error at {path}: {source}")]
    Io {
        /// Path that was being read or written.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// The document is not valid TOML (or not valid config shape).
    /// `path` is `None` when parsing an in-memory string.
    #[error("failed to parse config{}: {source}", path.as_ref().map_or_else(String::new, |p| format!(" at {}", p.display())))]
    Parse {
        /// Path that was parsed, if it came from a file.
        path: Option<PathBuf>,
        /// Underlying parse error.
        #[source]
        source: toml::de::Error,
    },
    /// The existing document passed to [`render`] is not valid TOML; saving
    /// refuses to clobber it.
    #[error("failed to parse existing config document: {source}")]
    ExistingDocumentParse {
        /// Underlying `toml_edit` error.
        #[source]
        source: toml_edit::TomlError,
    },
    /// The configuration failed validation (see `tide-config-model`).
    #[error("invalid config: {0}")]
    Invalid(#[from] ConfigError),
    /// A validated value cannot be represented in TOML (defensive; validated
    /// ranges make this unreachable in practice).
    #[error("config value out of range for {field}: {value}")]
    ValueOutOfRange {
        /// Field that could not be represented.
        field: &'static str,
        /// Offending value.
        value: usize,
    },
}

impl ConfigTomlError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }

    fn parse(path: Option<&Path>, source: toml::de::Error) -> Self {
        Self::Parse {
            path: path.map(Path::to_path_buf),
            source,
        }
    }

    /// Path this error is tied to, if any (`Io` always; `Parse` when
    /// the document came from a file).
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            ConfigTomlError::Io { path, .. } => Some(path),
            ConfigTomlError::Parse { path, .. } => path.as_deref(),
            _ => None,
        }
    }

    /// Whether this is a validation failure (see `tide-config-model`).
    #[must_use]
    pub fn is_invalid(&self) -> bool {
        matches!(self, ConfigTomlError::Invalid(_))
    }

    /// Whether this is a TOML parse failure.
    #[must_use]
    pub fn is_parse(&self) -> bool {
        matches!(
            self,
            ConfigTomlError::Parse { .. } | ConfigTomlError::ExistingDocumentParse { .. }
        )
    }
}

fn read_optional(path: &Path) -> Result<Option<String>, ConfigTomlError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(ConfigTomlError::io(path, source)),
    }
}

fn parse_config(text: &str, path: Option<&Path>) -> Result<Config, ConfigTomlError> {
    let config: Config =
        toml::from_str(text).map_err(|source| ConfigTomlError::parse(path, source))?;
    config.validate()?;
    Ok(config)
}

fn parse_merged(text: &str, base: &Config, path: Option<&Path>) -> Result<Config, ConfigTomlError> {
    let overlay: ConfigOverlay =
        toml::from_str(text).map_err(|source| ConfigTomlError::parse(path, source))?;
    // `apply_to` validates the overlay and the merged result.
    Ok(overlay.apply_to(base)?)
}

/// Loads configuration from `path`.
///
/// A missing file is **not** an error and yields [`Config::default()`].
/// A present but partial file merges over the defaults. Invalid TOML,
/// other I/O failures, and validation failures are errors.
///
/// # Errors
///
/// See [`ConfigTomlError`].
pub fn load(path: &Path) -> Result<Config, ConfigTomlError> {
    match read_optional(path)? {
        Some(text) => parse_config(&text, Some(path)),
        None => Ok(Config::default()),
    }
}

/// Loads configuration from a TOML string, merging missing keys over the
/// defaults and validating the result.
///
/// # Errors
///
/// Returns [`ConfigTomlError::Parse`] (`path: None`) for malformed TOML
/// and [`ConfigTomlError::Invalid`] for values failing validation.
pub fn load_str(text: &str) -> Result<Config, ConfigTomlError> {
    parse_config(text, None)
}

/// Loads configuration from `path` merged over `base` (rather than over
/// [`Config::default`]): keys present in the file replace the base's;
/// absent keys keep the base's values. `[terminal]` keys merge
/// field-wise: a capability set in the file replaces the base's
/// override for it, an absent one keeps the base's. A missing file
/// yields `base` unchanged. Unknown keys are ignored, as in [`load`].
///
/// # Errors
///
/// See [`ConfigTomlError`]; validation failures in the merged result are
/// [`ConfigTomlError::Invalid`].
pub fn load_merged_over(path: &Path, base: &Config) -> Result<Config, ConfigTomlError> {
    match read_optional(path)? {
        Some(text) => parse_merged(&text, base, Some(path)),
        None => Ok(base.clone()),
    }
}

/// Loads a TOML string as a [`ConfigOverlay`] over `base` and validates
/// the merged result.
///
/// # Errors
///
/// Returns [`ConfigTomlError::Parse`] for malformed TOML and
/// [`ConfigTomlError::Invalid`] for values failing validation.
pub fn load_str_merged_over(text: &str, base: &Config) -> Result<Config, ConfigTomlError> {
    parse_merged(text, base, None)
}

/// Saves `config` to `path`, preserving unknown keys (and comments) already
/// present in the file.
///
/// The parent directory must exist (unlike the session/workspace stores,
/// `save` does not create it). If the file exists but does not parse,
/// saving fails and the file is left untouched. The write itself is
/// atomic-ish: the rendered document is written to a temporary sibling
/// file in the same directory and renamed over `path`, so on failure
/// the previous file (if any) is left untouched and no temporary file
/// is left behind. A symlinked `path` is written through to its target
/// (the link itself is preserved), and an existing file's Unix
/// permissions are carried over to the replacement.
///
/// # Errors
///
/// Returns [`ConfigTomlError::Invalid`] if `config` fails validation, and
/// [`ConfigTomlError::Io`] / [`ConfigTomlError::ExistingDocumentParse`] otherwise.
pub fn save(path: &Path, config: &Config) -> Result<(), ConfigTomlError> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(source) if source.kind() == io::ErrorKind::NotFound => None,
        Err(source) => return Err(ConfigTomlError::io(path, source)),
    };
    let rendered = render(config, existing.as_deref())?;
    atomic_write(path, &rendered).map_err(|source| ConfigTomlError::io(path, source))
}

/// Process-local counter making temporary names unique even for
/// concurrent saves that land on the same nanosecond timestamp.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `contents` to a temporary sibling of `path` in the same
/// directory, then renames it over `path` (mirrors the `atomic_write`
/// helpers in `tide-session`/`tide-workspace`, except that — per this
/// crate's existing contract — a missing parent directory is an error
/// rather than being created). The temporary name carries the process
/// id, a nanosecond timestamp, and a process-local counter so
/// concurrent saves do not collide on the temp path (the rename
/// itself is still last-writer-wins). On failure the temporary file
/// is removed best-effort.
///
/// `path` is first resolved through any symlink chain: the rename
/// must land on the link *target*, not replace the link itself, so a
/// symlinked config (a common dotfiles setup) keeps working as a
/// link. An existing target's Unix permissions are copied onto the
/// temporary file before the rename, preserving the mode the previous
/// plain truncating write used to keep by rewriting in place.
fn atomic_write(path: &Path, contents: &str) -> io::Result<()> {
    let target = resolve_symlink(path);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(".{file_name}.tmp-{}-{nanos}-{counter}", std::process::id());
    let temp_path = match parent {
        Some(parent) => parent.join(&temp_name),
        None => PathBuf::from(&temp_name),
    };
    let result = (|| -> io::Result<()> {
        std::fs::write(&temp_path, contents)?;
        copy_permissions(&target, &temp_path)?;
        std::fs::rename(&temp_path, &target)
    })();
    if result.is_err() {
        // Best-effort cleanup: the original error is the useful one.
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Follows the symlink chain at `path` hop by hop, returning the final
/// (possibly non-existent) target. Relative link targets resolve
/// against the directory containing the link. The hop count is
/// bounded so a symlink loop terminates (returning the last hop)
/// instead of spinning.
fn resolve_symlink(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            break;
        };
        if !metadata.file_type().is_symlink() {
            break;
        }
        let Ok(link) = std::fs::read_link(&target) else {
            break;
        };
        target = if link.is_absolute() {
            link
        } else {
            match target.parent().filter(|p| !p.as_os_str().is_empty()) {
                Some(parent) => parent.join(link),
                None => link,
            }
        };
    }
    target
}

/// Copies `target`'s Unix permission bits onto the temporary file so
/// the rename does not widen (or narrow) the replaced file's mode.
/// A missing target (first save) keeps the default mode.
#[cfg(unix)]
fn copy_permissions(target: &Path, temp_path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = std::fs::metadata(target) else {
        return Ok(());
    };
    let mode = metadata.permissions().mode() & 0o7777;
    std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(mode))
}

/// Permission preservation is a Unix-only concern here; other
/// platforms keep the temporary file's default permissions.
#[cfg(not(unix))]
fn copy_permissions(_target: &Path, _temp_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Renders `config` as TOML text, starting from `existing` (if any) so
/// unknown keys and comments survive a save round-trip.
///
/// Only the known keys (`theme`, `log_level`, `editor.tab_width`,
/// `editor.scroll_off`, `editor.file_icons`, `editor.copy_on_select`,
/// `editor.image_mode`, `editor.svg_background`,
/// `editor.max_markdown_bytes`) are
/// always written, plus each `[terminal]` key that is `Some` in
/// `config` (`None` terminal keys are not written, so rendering a
/// default config adds only the `image_mode` line compared with
/// earlier output). Everything else in `existing` is kept verbatim by
/// `toml_edit` — including any `[terminal]` keys already in `existing`
/// when the rendered config leaves them `None`.
///
/// # Errors
///
/// Returns [`ConfigTomlError::Invalid`] if `config` fails validation and
/// [`ConfigTomlError::ExistingDocumentParse`] if `existing` is not valid TOML.
pub fn render(config: &Config, existing: Option<&str>) -> Result<String, ConfigTomlError> {
    config.validate()?;

    let mut document = match existing {
        Some(text) if !text.trim().is_empty() => text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|source| ConfigTomlError::ExistingDocumentParse { source })?,
        _ => toml_edit::DocumentMut::new(),
    };

    let tab_width =
        i64::try_from(config.editor.tab_width).map_err(|_| ConfigTomlError::ValueOutOfRange {
            field: "editor.tab_width",
            value: config.editor.tab_width,
        })?;
    let scroll_off =
        i64::try_from(config.editor.scroll_off).map_err(|_| ConfigTomlError::ValueOutOfRange {
            field: "editor.scroll_off",
            value: config.editor.scroll_off,
        })?;
    let max_markdown_bytes = i64::try_from(config.editor.max_markdown_bytes).map_err(|_| {
        ConfigTomlError::ValueOutOfRange {
            field: "editor.max_markdown_bytes",
            value: config.editor.max_markdown_bytes,
        }
    })?;

    document["theme"] = toml_edit::value(config.theme.clone());
    document["log_level"] = toml_edit::value(config.log_level.clone());
    document["editor"]["tab_width"] = toml_edit::value(tab_width);
    document["editor"]["scroll_off"] = toml_edit::value(scroll_off);
    document["editor"]["file_icons"] = toml_edit::value(config.editor.file_icons);
    document["editor"]["copy_on_select"] = toml_edit::value(config.editor.copy_on_select);
    document["editor"]["image_mode"] = toml_edit::value(config.editor.image_mode.clone());
    document["editor"]["svg_background"] = toml_edit::value(config.editor.svg_background.clone());
    document["editor"]["max_markdown_bytes"] = toml_edit::value(max_markdown_bytes);
    let cache_ttl_secs = i64::try_from(config.badges.cache_ttl_secs).map_err(|_| {
        ConfigTomlError::ValueOutOfRange {
            field: "badges.cache_ttl_secs",
            value: usize::try_from(config.badges.cache_ttl_secs).unwrap_or(usize::MAX),
        }
    })?;
    document["badges"]["mode"] = toml_edit::value(config.badges.mode.clone());
    document["badges"]["endpoint"] = toml_edit::value(config.badges.endpoint.clone());
    let mut allow_hosts = toml_edit::Array::new();
    for host in &config.badges.allow_hosts {
        allow_hosts.push(host.as_str());
    }
    document["badges"]["allow_hosts"] = toml_edit::value(toml_edit::Value::Array(allow_hosts));
    document["badges"]["cache_ttl_secs"] = toml_edit::value(cache_ttl_secs);

    if let Some(kitty_graphics) = config.terminal.kitty_graphics {
        document["terminal"]["kitty_graphics"] = toml_edit::value(kitty_graphics);
    }
    if let Some(sixel) = config.terminal.sixel {
        document["terminal"]["sixel"] = toml_edit::value(sixel);
    }
    if let Some(osc8) = config.terminal.osc8 {
        document["terminal"]["osc8"] = toml_edit::value(osc8);
    }
    if let Some(kitty_keyboard) = config.terminal.kitty_keyboard {
        document["terminal"]["kitty_keyboard"] = toml_edit::value(kitty_keyboard);
    }

    Ok(document.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "tide-config-toml-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[cfg(unix)]
    fn sorted_dir_entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        entries
    }

    fn custom_config() -> Config {
        Config {
            badges: BadgesConfig {
                mode: "off".to_owned(),
                endpoint: "https://badges.example.com".to_owned(),
                allow_hosts: vec!["badges.example.com".to_owned()],
                cache_ttl_secs: 7,
            },
            editor: EditorConfig {
                tab_width: 2,
                scroll_off: 5,
                file_icons: false,
                copy_on_select: false,
                image_mode: "card".to_owned(),
                svg_background: "#102030".to_owned(),
                max_markdown_bytes: 1_048_576,
            },
            theme: "solarized-dark".to_owned(),
            log_level: "debug".to_owned(),
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                sixel: Some(false),
                osc8: None,
                kitty_keyboard: Some(true),
            },
        }
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = unique_temp_dir("missing");
        let loaded = load(&dir.join("nope.toml"));
        assert!(matches!(loaded, Ok(ref c) if *c == Config::default()));
    }

    #[test]
    fn partial_file_merges_over_defaults() {
        let config = load_str("theme = \"gruvbox\"\n").expect("partial parses");
        assert_eq!(config.theme, "gruvbox");
        assert_eq!(config.editor.tab_width, 4);
        assert_eq!(config.editor.scroll_off, 3);
        assert!(config.editor.file_icons);
        assert_eq!(config.editor.image_mode, "auto");
        assert_eq!(config.terminal, TerminalConfig::default());
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn partial_editor_table_merges_over_defaults() {
        let config = load_str("[editor]\ntab_width = 8\n").expect("partial editor parses");
        assert_eq!(config.editor.tab_width, 8);
        assert_eq!(config.editor.scroll_off, 3);
        assert!(config.editor.file_icons);
        assert_eq!(config.editor.image_mode, "auto");
        assert_eq!(config.terminal, TerminalConfig::default());
    }

    #[test]
    fn file_icons_defaults_true_without_key_and_false_when_set() {
        // Documents without the key (including an `[editor]` table that
        // names other keys) parse as `true` — icons on by default.
        assert!(load_str("").expect("empty parses").editor.file_icons);
        assert!(
            load_str("[editor]\n")
                .expect("bare editor parses")
                .editor
                .file_icons
        );
        assert!(
            load_str("[editor]\nfile_icons = true\n")
                .expect("true parses")
                .editor
                .file_icons
        );
        assert_eq!(DEFAULT_FILE_ICONS, tide_config_model::DEFAULT_FILE_ICONS);
        // An explicit `false` opts out.
        assert!(
            !load_str("[editor]\nfile_icons = false\n")
                .expect("false parses")
                .editor
                .file_icons
        );
        // Through the overlay: unset preserves the base, set overrides.
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                file_icons: false,
                copy_on_select: false,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        assert!(
            !load_str_merged_over("[editor]\ntab_width = 2\n", &base)
                .expect("merged parses")
                .editor
                .file_icons,
            "absent file_icons keeps the base value"
        );
        assert!(
            load_str_merged_over("[editor]\nfile_icons = true\n", &base)
                .expect("merged parses")
                .editor
                .file_icons,
            "set file_icons replaces the base value"
        );
        // Rendering writes the key, so `false` survives a round-trip
        // instead of reverting to the default (custom_config uses false).
        let text = render(&custom_config(), None).expect("renders");
        assert!(text.contains("file_icons = false"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());
    }

    #[test]
    fn copy_on_select_defaults_true_without_key_and_false_when_set() {
        // Documents without the key (including an `[editor]` table that
        // names other keys) parse as `true` — auto-copy on by default.
        assert!(load_str("").expect("empty parses").editor.copy_on_select);
        assert!(
            load_str("[editor]\n")
                .expect("bare editor parses")
                .editor
                .copy_on_select
        );
        assert!(
            load_str("[editor]\ncopy_on_select = true\n")
                .expect("true parses")
                .editor
                .copy_on_select
        );
        assert_eq!(
            DEFAULT_COPY_ON_SELECT,
            tide_config_model::DEFAULT_COPY_ON_SELECT
        );
        // An explicit `false` opts out.
        assert!(
            !load_str("[editor]\ncopy_on_select = false\n")
                .expect("false parses")
                .editor
                .copy_on_select
        );
        // Through the overlay: unset preserves the base, set overrides.
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                copy_on_select: false,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        assert!(
            !load_str_merged_over("[editor]\ntab_width = 2\n", &base)
                .expect("merged parses")
                .editor
                .copy_on_select,
            "absent copy_on_select keeps the base value"
        );
        assert!(
            load_str_merged_over("[editor]\ncopy_on_select = true\n", &base)
                .expect("merged parses")
                .editor
                .copy_on_select,
            "set copy_on_select replaces the base value"
        );
        // Rendering writes the key, so `false` survives a round-trip
        // instead of reverting to the default (custom_config uses false).
        let text = render(&custom_config(), None).expect("renders");
        assert!(text.contains("copy_on_select = false"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());
    }

    #[test]
    fn empty_document_loads_defaults() {
        assert_eq!(load_str("").expect("empty parses"), Config::default());
        assert_eq!(
            load_str("\n# only a comment\n").expect("comment parses"),
            Config::default()
        );
    }

    #[test]
    fn invalid_toml_is_an_error() {
        let err = load_str("theme = [unclosed\n").expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Parse { path: None, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn invalid_toml_at_path_reports_path() {
        let dir = unique_temp_dir("invalid");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "tab_width == 2\n= oops [\n").expect("write fixture");
        let err = load(&path).expect_err("must fail");
        assert!(
            matches!(&err, ConfigTomlError::Parse { path: Some(p), .. } if *p == path),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_failure_is_an_error_not_a_reset() {
        let err = load_str("[editor]\ntab_width = 0\n").expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidTabWidth { value: 0 })
            ),
            "{err:?}"
        );
        let err = load_str("theme = \"\"\n").expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Invalid(ConfigError::EmptyTheme)),
            "{err:?}"
        );
    }

    #[test]
    fn render_writes_known_keys_for_new_document() {
        let text = render(&custom_config(), None).expect("renders");
        let loaded = load_str(&text).expect("rendered parses");
        assert_eq!(loaded, custom_config());
    }

    #[test]
    fn render_preserves_unknown_keys_and_comments() {
        let existing = "# my config\ntheme = \"old\"\n\n[custom]\nanswer = 42\n";
        let text = render(&custom_config(), Some(existing)).expect("renders");
        assert!(text.contains("# my config"), "comment lost:\n{text}");
        assert!(text.contains("[custom]"), "unknown table lost:\n{text}");
        assert!(text.contains("answer = 42"), "unknown key lost:\n{text}");
        let loaded = load_str(&text).expect("rendered parses");
        assert_eq!(loaded, custom_config());
    }

    #[test]
    fn render_rejects_unparseable_existing_document() {
        let err =
            render(&custom_config(), Some("[editor\ntab_width = [\n")).expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::ExistingDocumentParse { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn render_refuses_invalid_config() {
        let bad = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: 0,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        let err = render(&bad, None).expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidTabWidth { value: 0 })
            ),
            "{err:?}"
        );
    }

    #[test]
    fn save_and_load_round_trip_through_disk() {
        let dir = unique_temp_dir("roundtrip");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        let config = custom_config();

        save(&path, &config).expect("save new");
        assert_eq!(load(&path).expect("load saved"), config);

        // Second save over an edited file keeps the unknown key.
        let edited = std::fs::read_to_string(&path).expect("read saved");
        std::fs::write(&path, format!("{edited}\n[extra]\nflag = true\n"))
            .expect("add unknown key");
        let updated = Config {
            badges: BadgesConfig::default(),
            theme: "nord".to_owned(),
            ..config.clone()
        };
        save(&path, &updated).expect("save over existing");
        let text = std::fs::read_to_string(&path).expect("read updated");
        assert!(text.contains("flag = true"), "unknown key lost:\n{text}");
        assert_eq!(load(&path).expect("load updated"), updated);

        // The atomic write renames its temporary sibling over the
        // target, so no temp files are left behind on success.
        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        assert_eq!(entries, ["config.toml"], "no temp files left: {entries:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_refuses_to_clobber_unparseable_file() {
        let dir = unique_temp_dir("clobber");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        let garbage = "this is [ not toml";
        std::fs::write(&path, garbage).expect("write fixture");
        assert!(save(&path, &custom_config()).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).expect("read fixture back"),
            garbage
        );
        // The refusal happens before any write, so no temporary
        // sibling is left behind either.
        let entries: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, ["config.toml"], "no temp files left: {entries:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merged_over_keeps_base_for_absent_keys() {
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: 8,
                scroll_off: 7,
                file_icons: false,
                copy_on_select: false,
                image_mode: "halfblock".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            theme: "base-theme".to_owned(),
            log_level: "warn".to_owned(),
            terminal: TerminalConfig {
                kitty_graphics: Some(false),
                ..TerminalConfig::default()
            },
        };
        let merged = load_str_merged_over("[editor]\ntab_width = 2\ntheme = \"x\"\n", &base)
            .expect("merged parses");
        // tab_width overridden; everything else from base.
        assert_eq!(merged.editor.tab_width, 2);
        assert_eq!(merged.editor.scroll_off, 7);
        assert!(!merged.editor.file_icons);
        assert_eq!(merged.editor.image_mode, "halfblock");
        assert_eq!(merged.terminal, base.terminal);
        // `theme` is a top-level key, not an editor key: the stray editor
        // entry is ignored by the overlay shape, base theme survives.
        assert_eq!(merged.theme, "base-theme");
        assert_eq!(merged.log_level, "warn");

        let merged = load_str_merged_over("theme = \"top\"\n", &base).expect("merged");
        assert_eq!(merged.theme, "top");
        assert_eq!(merged.editor.tab_width, 8);
    }

    #[test]
    fn merged_over_rejects_invalid_overlay_values() {
        let err = load_str_merged_over("[editor]\ntab_width = 0\n", &Config::default())
            .expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidTabWidth { value: 0 })
            ),
            "{err:?}"
        );
    }

    #[test]
    fn load_merged_over_missing_file_yields_base_unchanged() {
        let dir = unique_temp_dir("merged-missing");
        let base = custom_config();
        let loaded = load_merged_over(&dir.join("nope.toml"), &base).expect("missing ok");
        assert_eq!(loaded, base);
    }

    #[test]
    fn badges_defaults_merges_round_trips_and_validates() {
        // Absent [badges] is strict/shields.io/3600.
        let loaded = load_str("").expect("empty parses");
        assert_eq!(loaded.badges.mode, "strict");
        assert_eq!(loaded.badges.endpoint, "https://img.shields.io");
        assert!(loaded.badges.allow_hosts.is_empty());
        assert_eq!(loaded.badges.cache_ttl_secs, 3600);

        // Set values parse; custom_config round-trips them.
        let text = render(&custom_config(), None).expect("renders");
        assert!(text.contains("mode = \"off\""), "{text}");
        assert!(
            text.contains("endpoint = \"https://badges.example.com\""),
            "{text}"
        );
        assert!(text.contains("cache_ttl_secs = 7"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());

        // Overlay merging: unset keeps base, set replaces.
        let base = custom_config();
        let merged =
            load_str_merged_over("[badges]\ncache_ttl_secs = 42\n", &base).expect("merged parses");
        assert_eq!(merged.badges.cache_ttl_secs, 42);
        assert_eq!(merged.badges.mode, "off", "absent mode keeps base");

        // Invalid mode and http endpoint are validation errors.
        let err = load_str("[badges]\nmode = \"permissive\"\n").expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidBadgesMode { .. })
            ),
            "{err:?}"
        );
        let err =
            load_str("[badges]\nendpoint = \"http://img.shields.io\"\n").expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidBadgesEndpoint { .. })
            ),
            "{err:?}"
        );
        let err = load_str("[badges]\nallow_hosts = [\"https://evil.example\"]\n")
            .expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidBadgesAllowHost { .. })
            ),
            "{err:?}"
        );
    }

    #[test]
    fn defaults_round_trip() {
        let text = render(&Config::default(), None).expect("renders defaults");
        assert_eq!(load_str(&text).expect("parses"), Config::default());
        // The one deliberate render-output change for default configs:
        // `image_mode` is always written. No `[terminal]` section (or
        // keys) appears while every override is `None`.
        assert!(text.contains("image_mode = \"auto\""), "{text}");
        assert!(text.contains("svg_background = \"theme\""), "{text}");
        assert!(text.contains("copy_on_select = true"), "{text}");
        assert!(text.contains("max_markdown_bytes = 16777216"), "{text}");
        assert!(!text.contains("[terminal]"), "{text}");
        assert!(!text.contains("kitty_graphics"), "{text}");
        assert!(!text.contains("sixel"), "{text}");
        assert!(!text.contains("osc8"), "{text}");
        assert!(!text.contains("kitty_keyboard"), "{text}");
    }

    #[test]
    fn load_merged_over_present_file_merges_over_base_and_reports_parse_path() {
        let dir = unique_temp_dir("merged-present");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                tab_width: 8,
                scroll_off: 7,
                file_icons: false,
                copy_on_select: false,
                image_mode: "halfblock".to_owned(),
                svg_background: DEFAULT_SVG_BACKGROUND.to_owned(),
                max_markdown_bytes: DEFAULT_MAX_MARKDOWN_BYTES,
            },
            theme: "base-theme".to_owned(),
            log_level: "warn".to_owned(),
            terminal: TerminalConfig {
                sixel: Some(true),
                ..TerminalConfig::default()
            },
        };

        // Present file: only the named top-level key is replaced.
        let path = dir.join("config.toml");
        std::fs::write(&path, "log_level = \"trace\"\nunknown_key = 1\n").expect("write fixture");
        let merged = load_merged_over(&path, &base).expect("merged over base");
        assert_eq!(merged.log_level, "trace");
        assert_eq!(merged.theme, "base-theme");
        assert_eq!(merged.editor.tab_width, 8);
        assert_eq!(merged.editor.scroll_off, 7);
        assert!(!merged.editor.file_icons);
        assert_eq!(merged.editor.image_mode, "halfblock");
        assert_eq!(merged.terminal, base.terminal);

        // Malformed file via the path loader reports Parse with the path.
        std::fs::write(&path, "log_level = [\n").expect("write bad fixture");
        let err = load_merged_over(&path, &base).expect_err("must fail");
        assert!(
            matches!(&err, ConfigTomlError::Parse { path: Some(p), .. } if *p == path),
            "{err:?}"
        );

        // Invalid value via the path loader is Invalid, not a Parse.
        std::fs::write(&path, "theme = \"\"\n").expect("write invalid fixture");
        let err = load_merged_over(&path, &base).expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Invalid(ConfigError::EmptyTheme)),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_preserves_unknown_keys_nested_in_editor_table() {
        let existing = "[editor]\ntab_width = 2\ncustom_editor_key = true\n\n[other]\nx = 1\n";
        let text = render(&custom_config(), Some(existing)).expect("renders");
        assert!(
            text.contains("custom_editor_key = true"),
            "nested unknown editor key lost:\n{text}"
        );
        assert!(text.contains("x = 1"), "unknown table lost:\n{text}");
        // Known editor keys were updated to the rendered config's values.
        let loaded = load_str(&text).expect("rendered parses");
        assert_eq!(loaded, custom_config());
        assert!(text.contains("tab_width = 2"), "{text}");
        assert!(text.contains("scroll_off = 5"), "{text}");
        assert!(text.contains("file_icons = false"), "{text}");
    }

    #[test]
    fn render_with_whitespace_only_existing_is_a_fresh_document() {
        for existing in ["", "   ", "\n# just a comment\n"] {
            let text = render(&custom_config(), Some(existing)).expect("renders");
            assert_eq!(load_str(&text).expect("parses"), custom_config());
        }
    }

    #[test]
    fn save_into_missing_parent_directory_is_an_io_error_with_path() {
        let dir = unique_temp_dir("save-missing-parent");
        let path = dir.join("no-such-dir").join("config.toml");
        let err = save(&path, &custom_config()).expect_err("must fail");
        assert!(
            matches!(&err, ConfigTomlError::Io { path: p, .. } if *p == path),
            "{err:?}"
        );
        assert!(!path.exists());
    }

    #[test]
    #[cfg(unix)]
    fn save_through_symlink_preserves_link_and_updates_target() {
        let dir = unique_temp_dir("save-symlink");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("real-config.toml");
        let link = dir.join("config.toml");
        std::fs::write(&target, "theme = \"old\"\n").expect("write target");

        // Absolute symlink: the rename must land on the target, not
        // replace the link with a regular file (the dotfiles case).
        std::os::unix::fs::symlink(&target, &link).expect("create absolute symlink");
        save(&link, &custom_config()).expect("save through absolute symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the symlink with a regular file"
        );
        assert_eq!(std::fs::read_link(&link).expect("read link"), target);
        assert_eq!(load(&target).expect("load target"), custom_config());
        assert_eq!(load(&link).expect("load via link"), custom_config());

        // Relative symlink: resolves against the link's directory.
        std::fs::remove_file(&link).expect("remove absolute link");
        std::os::unix::fs::symlink("real-config.toml", &link).expect("create relative symlink");
        let updated = Config {
            badges: BadgesConfig::default(),
            theme: "nord".to_owned(),
            ..custom_config()
        };
        save(&link, &updated).expect("save through relative symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the relative symlink with a regular file"
        );
        assert_eq!(load(&target).expect("load target"), updated);

        // The temporary sibling is created next to the *target*, so
        // neither directory view may retain one.
        assert_eq!(
            sorted_dir_entries(&dir),
            ["config.toml", "real-config.toml"],
            "no temp files left"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn save_preserves_existing_file_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_temp_dir("save-permissions");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "theme = \"old\"\n").expect("write fixture");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod fixture");

        save(&path, &custom_config()).expect("save over 0600 file");

        let mode = std::fs::metadata(&path)
            .expect("metadata after save")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "save must not change the file's mode");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn failed_save_in_readonly_dir_leaves_original_and_no_temp() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_temp_dir("save-readonly");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("config.toml");
        let original = "theme = \"old\"\n";
        std::fs::write(&path, original).expect("write fixture");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))
            .expect("chmod dir read-only");

        // Root ignores directory write permission; probe so the test
        // does not assert an impossible failure there.
        if std::fs::File::create(dir.join(".probe")).is_ok() {
            let _ = std::fs::remove_file(dir.join(".probe"));
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }

        let result = save(&path, &custom_config());
        // Restore writability before asserting/cleaning up.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755))
            .expect("restore dir permissions");

        let err = result.expect_err("save into read-only dir must fail");
        assert!(
            matches!(&err, ConfigTomlError::Io { path: p, .. } if *p == path),
            "{err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read original back"),
            original,
            "failed save must leave the previous file untouched"
        );
        assert_eq!(
            sorted_dir_entries(&dir),
            ["config.toml"],
            "failed save must not leave its temporary sibling behind"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_format_without_new_keys_loads_new_defaults() {
        // Fixture in the pre-image_mode/[terminal] format: no
        // `image_mode` key and no `[terminal]` section at all.
        let old_format = "theme = \"gruvbox\"\nlog_level = \"debug\"\n\n[editor]\ntab_width = 8\nscroll_off = 2\nfile_icons = false\n";
        let loaded = load_str(old_format).expect("old format parses");
        assert_eq!(loaded.editor.tab_width, 8);
        assert_eq!(loaded.editor.image_mode, "auto");
        assert_eq!(loaded.editor.image_mode, DEFAULT_IMAGE_MODE);
        assert_eq!(loaded.terminal, TerminalConfig::default());

        // A bare/partial `[terminal]` table defaults the missing keys.
        let loaded = load_str("[terminal]\nkitty_graphics = true\n").expect("partial terminal");
        assert_eq!(loaded.terminal.kitty_graphics, Some(true));
        assert!(loaded.terminal.sixel.is_none());
        assert!(loaded.terminal.osc8.is_none());
        assert!(loaded.terminal.kitty_keyboard.is_none());
        assert_eq!(loaded.editor.image_mode, "auto");
    }

    #[test]
    fn image_mode_and_terminal_round_trip() {
        let mut config = custom_config();
        config.editor.image_mode = "card".to_owned();
        config.terminal = TerminalConfig {
            kitty_graphics: Some(true),
            sixel: Some(false),
            osc8: Some(true),
            kitty_keyboard: Some(false),
        };
        let text = render(&config, None).expect("renders");
        assert!(text.contains("image_mode = \"card\""), "{text}");
        // Rendered as an inline table (same style as `editor`), not a
        // `[terminal]` section header.
        assert!(
            text.contains("terminal = { kitty_graphics = true"),
            "{text}"
        );
        assert!(text.contains("kitty_graphics = true"), "{text}");
        assert!(text.contains("sixel = false"), "{text}");
        assert!(text.contains("osc8 = true"), "{text}");
        assert!(text.contains("kitty_keyboard = false"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), config);

        // A `None` terminal key is omitted (and loads back as `None`),
        // while `Some(false)` in custom_config must survive the trip.
        let text = render(&custom_config(), None).expect("renders custom");
        assert!(!text.contains("osc8"), "{text}");
        assert!(text.contains("sixel = false"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());
    }

    #[test]
    fn merged_over_merges_image_mode() {
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                image_mode: "halfblock".to_owned(),
                ..EditorConfig::default()
            },
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                ..TerminalConfig::default()
            },
            ..Config::default()
        };
        let merged = load_str_merged_over("[editor]\nimage_mode = \"card\"\n", &base)
            .expect("merged parses");
        assert_eq!(merged.editor.image_mode, "card");
        assert_eq!(merged.terminal, base.terminal);

        // Absent key keeps the base value, like the other editor keys.
        let merged =
            load_str_merged_over("[editor]\ntab_width = 2\n", &base).expect("merged parses");
        assert_eq!(merged.editor.image_mode, "halfblock");
        assert_eq!(merged.terminal, base.terminal);
    }

    #[test]
    fn load_merged_over_terminal_section_merges_field_wise() {
        // REVIEW #2: `[terminal]` in a `--config` overlay used to be
        // silently dropped (no overlay layer); it must merge like
        // every other section, field by field.
        let base = Config {
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                osc8: Some(false),
                ..TerminalConfig::default()
            },
            ..Config::default()
        };
        let merged = load_str_merged_over("[terminal]\nosc8 = true\nsixel = true\n", &base)
            .expect("merged parses");
        assert_eq!(
            merged.terminal,
            TerminalConfig {
                kitty_graphics: Some(true), // base kept
                sixel: Some(true),          // overlay added
                osc8: Some(true),           // overlay replaced
                kitty_keyboard: None,
            }
        );
        // A malformed terminal value is a parse error through the
        // merged loader too (not silently swallowed).
        assert!(load_str_merged_over("[terminal]\nosc8 = \"yes\"\n", &base).is_err());
    }

    #[test]
    fn max_markdown_bytes_defaults_merges_and_round_trips() {
        // Absent key (document-wide and inside `[editor]`) is the 16 MiB default.
        assert_eq!(
            load_str("")
                .expect("empty parses")
                .editor
                .max_markdown_bytes,
            DEFAULT_MAX_MARKDOWN_BYTES
        );
        assert_eq!(DEFAULT_MAX_MARKDOWN_BYTES, 16 * 1024 * 1024);
        assert_eq!(
            load_str("[editor]\ntab_width = 8\n")
                .expect("partial editor parses")
                .editor
                .max_markdown_bytes,
            DEFAULT_MAX_MARKDOWN_BYTES
        );
        // A set value parses, and rendering writes it back (the
        // custom_config round-trip tests cover the full equality).
        assert_eq!(
            load_str("[editor]\nmax_markdown_bytes = 42\n")
                .expect("set parses")
                .editor
                .max_markdown_bytes,
            42
        );
        let text = render(&custom_config(), None).expect("renders");
        assert!(text.contains("max_markdown_bytes = 1048576"), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());

        // Overlay merging: unset keeps the base, set replaces it.
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                max_markdown_bytes: 2048,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        assert_eq!(
            load_str_merged_over("[editor]\ntab_width = 2\n", &base)
                .expect("merged parses")
                .editor
                .max_markdown_bytes,
            2048,
            "absent max_markdown_bytes keeps the base value"
        );
        assert_eq!(
            load_str_merged_over("[editor]\nmax_markdown_bytes = 4096\n", &base)
                .expect("merged parses")
                .editor
                .max_markdown_bytes,
            4096,
            "set max_markdown_bytes replaces the base value"
        );

        // Zero is a validation error everywhere, never silently reset
        // and never a "no limit" sentinel.
        let err = load_str("[editor]\nmax_markdown_bytes = 0\n").expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
            ),
            "{err:?}"
        );
        let err = load_str_merged_over("[editor]\nmax_markdown_bytes = 0\n", &base)
            .expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
            ),
            "{err:?}"
        );
        let bad = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                max_markdown_bytes: 0,
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        let err = render(&bad, None).expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidMaxMarkdownBytes { value: 0 })
            ),
            "{err:?}"
        );
    }

    #[test]
    fn svg_background_defaults_merges_and_round_trips() {
        // Absent key (document-wide and inside `[editor]`) is the
        // `"theme"` default, including via the re-exported constant.
        assert_eq!(
            load_str("").expect("empty parses").editor.svg_background,
            "theme"
        );
        assert_eq!(
            DEFAULT_SVG_BACKGROUND,
            tide_config_model::DEFAULT_SVG_BACKGROUND
        );
        assert_eq!(
            load_str("[editor]\ntab_width = 8\n")
                .expect("partial editor parses")
                .editor
                .svg_background,
            "theme"
        );
        // Named and hex values parse as written (validation folds
        // case/whitespace at consumption time, like `image_mode`).
        for (text, expected) in [
            ("[editor]\nsvg_background = \"white\"\n", "white"),
            ("[editor]\nsvg_background = \"BLACK\"\n", "BLACK"),
            ("[editor]\nsvg_background = \"#112233\"\n", "#112233"),
        ] {
            assert_eq!(
                load_str(text).expect("value parses").editor.svg_background,
                expected,
                "{text:?}"
            );
        }
        // Rendering writes the key, so the hex value in
        // `custom_config` survives a round-trip.
        let text = render(&custom_config(), None).expect("renders");
        assert!(text.contains("svg_background = \"#102030\""), "{text}");
        assert_eq!(load_str(&text).expect("round-trips"), custom_config());

        // Overlay merging: unset keeps the base, set replaces it.
        let base = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                svg_background: "black".to_owned(),
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        assert_eq!(
            load_str_merged_over("[editor]\ntab_width = 2\n", &base)
                .expect("merged parses")
                .editor
                .svg_background,
            "black",
            "absent svg_background keeps the base value"
        );
        assert_eq!(
            load_str_merged_over("[editor]\nsvg_background = \"#010203\"\n", &base)
                .expect("merged parses")
                .editor
                .svg_background,
            "#010203",
            "set svg_background replaces the base value"
        );

        // Invalid values (unknown name, malformed hex) are validation
        // errors — through load, merged load, and render — never a
        // silent reset to the default.
        for bad in ["bogus", "#fff", "#1122334", "#gggggg", ""] {
            let doc = format!("[editor]\nsvg_background = \"{bad}\"\n");
            let expected = ConfigTomlError::Invalid(ConfigError::InvalidSvgBackground {
                value: bad.to_owned(),
            });
            let err = load_str(&doc).expect_err("must fail");
            assert!(
                matches!(
                    err,
                    ConfigTomlError::Invalid(ConfigError::InvalidSvgBackground { .. })
                ),
                "{bad:?}: {err:?}"
            );
            assert_eq!(err.to_string(), expected.to_string(), "{bad:?} error text");
            let err = load_str_merged_over(&doc, &base).expect_err("must fail");
            assert!(
                matches!(
                    err,
                    ConfigTomlError::Invalid(ConfigError::InvalidSvgBackground { .. })
                ),
                "{bad:?} merged: {err:?}"
            );
        }
        let bad = Config {
            badges: BadgesConfig::default(),
            editor: EditorConfig {
                svg_background: "bogus".to_owned(),
                ..EditorConfig::default()
            },
            ..Config::default()
        };
        let err = render(&bad, None).expect_err("must fail");
        assert!(
            matches!(
                err,
                ConfigTomlError::Invalid(ConfigError::InvalidSvgBackground { .. })
            ),
            "{err:?}"
        );
        assert_eq!(
            ConfigError::InvalidSvgBackground {
                value: "bogus".to_owned()
            }
            .field(),
            "editor.svg_background"
        );
    }

    #[test]
    fn invalid_new_key_types_are_parse_errors() {
        let err = load_str("[terminal]\nkitty_graphics = \"yes\"\n").expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Parse { path: None, .. }),
            "{err:?}"
        );
        let err = load_str("[editor]\nimage_mode = 42\n").expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Parse { path: None, .. }),
            "{err:?}"
        );
        let err = load_str_merged_over("[editor]\nimage_mode = 42\n", &Config::default())
            .expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Parse { path: None, .. }),
            "{err:?}"
        );
        let err = load_str("[editor]\nsvg_background = 42\n").expect_err("must fail");
        assert!(
            matches!(err, ConfigTomlError::Parse { path: None, .. }),
            "{err:?}"
        );
    }
}
