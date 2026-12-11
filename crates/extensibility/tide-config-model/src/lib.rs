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
//! - an empty (or whitespace-only) theme name
//! - an empty (or whitespace-only) log level
//!
//! `file_icons` needs no validation: any `bool` is meaningful. It defaults
//! to `true` ([`DEFAULT_FILE_ICONS`]), so configuration documents without
//! the key show Nerd Font file/folder icons; set `editor.file_icons = false`
//! on terminals without a Nerd Font configured as the terminal font (e.g.
//! an OpenMonoNerd bundle) to avoid tofu placeholders.
//!
//! `image_mode` likewise needs no validation: recognised values are
//! `auto` (the default), `halfblock`, and `card`; unknown values are
//! treated as `auto` by consumers. The `[terminal]` capability overrides
//! are `Option<bool>` (`None` = no override / auto-detect), so any set
//! value is meaningful.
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
/// Default theme name.
pub const DEFAULT_THEME: &str = "default";
/// Default log level string, forwarded to the logging setup as-is.
pub const DEFAULT_LOG_LEVEL: &str = "info";
/// Default editor image mode: `"auto"` (consumers also treat unknown
/// values as `"auto"`). Recognised values: `"auto"`, `"halfblock"`,
/// `"card"`.
pub const DEFAULT_IMAGE_MODE: &str = "auto";
/// Largest accepted `tab_width`. Values above this are rejected by validation.
pub const MAX_TAB_WIDTH: usize = 64;

fn default_tab_width() -> usize {
    DEFAULT_TAB_WIDTH
}

fn default_scroll_off() -> usize {
    DEFAULT_SCROLL_OFF
}

fn default_file_icons() -> bool {
    DEFAULT_FILE_ICONS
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

/// Errors returned by configuration validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// `tab_width` was zero or above [`MAX_TAB_WIDTH`].
    #[error("invalid tab_width {value}: must be between 1 and {MAX_TAB_WIDTH}")]
    InvalidTabWidth {
        /// The offending value.
        value: usize,
    },
    /// The theme name was empty or whitespace-only.
    #[error("theme name must not be empty")]
    EmptyTheme,
    /// The log level was empty or whitespace-only.
    #[error("log level must not be empty")]
    EmptyLogLevel,
}

impl ConfigError {
    /// Dotted TOML/model field this error is about — the stable handle
    /// callers should key diagnostics on, instead of matching variants.
    #[must_use]
    pub fn field(&self) -> &'static str {
        match self {
            ConfigError::InvalidTabWidth { .. } => "editor.tab_width",
            ConfigError::EmptyTheme => "theme",
            ConfigError::EmptyLogLevel => "log_level",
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
    /// Image rendering mode: `"auto"`, `"halfblock"`, or `"card"`.
    /// Default [`DEFAULT_IMAGE_MODE`] (`"auto"`). Unknown values are
    /// treated as `"auto"` by consumers; existing documents without the
    /// key parse as `"auto"`.
    #[serde(default = "default_image_mode")]
    pub image_mode: String,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: DEFAULT_TAB_WIDTH,
            scroll_off: DEFAULT_SCROLL_OFF,
            file_icons: DEFAULT_FILE_ICONS,
            image_mode: DEFAULT_IMAGE_MODE.to_owned(),
        }
    }
}

impl EditorConfig {
    /// Validates the editor settings.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidTabWidth`] when `tab_width` is `0` or
    /// greater than [`MAX_TAB_WIDTH`]. `scroll_off` has no upper bound: any
    /// value is meaningful (a large value simply keeps more context visible).
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }

    /// Every validation problem here (at most one today: `tab_width`).
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        if self.tab_width == 0 || self.tab_width > MAX_TAB_WIDTH {
            vec![ConfigError::InvalidTabWidth {
                value: self.tab_width,
            }]
        } else {
            Vec::new()
        }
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

/// Top-level Tide configuration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Config {
    /// Editor settings. A missing/`[editor]`-less document uses defaults.
    #[serde(default)]
    pub editor: EditorConfig,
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
    /// Replacement `image_mode` setting, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_mode: Option<String>,
}

impl EditorConfigOverlay {
    /// Whether no field is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tab_width.is_none()
            && self.scroll_off.is_none()
            && self.file_icons.is_none()
            && self.image_mode.is_none()
    }

    /// Validates only the fields that are set.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::InvalidTabWidth`] for a set `tab_width` of
    /// `0` or above [`MAX_TAB_WIDTH`].
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.problems().into_iter().next().map_or(Ok(()), Err)
    }

    /// Problems among the fields that are set.
    #[must_use]
    pub fn problems(&self) -> Vec<ConfigError> {
        match self.tab_width {
            Some(tab_width) if tab_width == 0 || tab_width > MAX_TAB_WIDTH => {
                vec![ConfigError::InvalidTabWidth { value: tab_width }]
            }
            _ => Vec::new(),
        }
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
            image_mode: self
                .image_mode
                .clone()
                .unwrap_or_else(|| base.image_mode.clone()),
        };
        merged.validate()?;
        Ok(merged)
    }
}

/// Partial top-level configuration: a layer merged over a base [`Config`]
/// (typically defaults, or an earlier layer). See [`EditorConfigOverlay`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOverlay {
    /// Editor layer, if any editor key is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<EditorConfigOverlay>,
    /// Replacement theme, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Replacement log level, if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,
}

impl ConfigOverlay {
    /// Whether no field is set (merging it is a no-op).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.editor
            .as_ref()
            .is_none_or(EditorConfigOverlay::is_empty)
            && self.theme.is_none()
            && self.log_level.is_none()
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
            theme: self.theme.clone().unwrap_or_else(|| base.theme.clone()),
            log_level: self
                .log_level
                .clone()
                .unwrap_or_else(|| base.log_level.clone()),
            // No terminal overlay layer: the base value is preserved.
            terminal: base.terminal,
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
        assert_eq!(config.editor.image_mode, "auto");
        assert_eq!(config.editor.image_mode, DEFAULT_IMAGE_MODE);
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
        assert_eq!(editor.image_mode, DEFAULT_IMAGE_MODE);
        assert_eq!(editor.validate(), Ok(()));
    }

    #[test]
    fn valid_custom_values_pass_validation() {
        let config = Config {
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH,
                scroll_off: 10_000,
                file_icons: false,
                image_mode: "halfblock".to_owned(),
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
                log_level: log_level.to_owned(),
                ..Config::default()
            };
            assert_eq!(config.validate(), Err(ConfigError::EmptyLogLevel));
        }
    }

    #[test]
    fn overlay_only_replaces_set_fields() {
        let base = Config {
            editor: EditorConfig {
                tab_width: 8,
                scroll_off: 9,
                file_icons: false,
                image_mode: "halfblock".to_owned(),
            },
            theme: "base".to_owned(),
            log_level: "warn".to_owned(),
            terminal: TerminalConfig {
                kitty_graphics: Some(true),
                ..TerminalConfig::default()
            },
        };
        let overlay = ConfigOverlay {
            editor: Some(EditorConfigOverlay {
                tab_width: Some(2),
                scroll_off: None,
                file_icons: None,
                image_mode: Some("card".to_owned()),
            }),
            theme: Some("over".to_owned()),
            log_level: None,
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
    fn overlay_validation_checks_only_set_fields() {
        let bad = ConfigOverlay {
            editor: Some(EditorConfigOverlay {
                tab_width: Some(0),
                ..EditorConfigOverlay::default()
            }),
            theme: Some(" ".to_owned()),
            log_level: None,
        };
        assert_eq!(
            bad.validate(),
            Err(ConfigError::InvalidTabWidth { value: 0 })
        );
        let bad_theme = ConfigOverlay {
            theme: Some(String::new()),
            ..ConfigOverlay::default()
        };
        assert_eq!(bad_theme.validate(), Err(ConfigError::EmptyTheme));
        assert_eq!(ConfigOverlay::default().validate(), Ok(()));
    }

    #[test]
    fn problems_reports_every_invalid_field() {
        let config = Config {
            editor: EditorConfig {
                tab_width: 0,
                scroll_off: 0,
                file_icons: true,
                image_mode: "auto".to_owned(),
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
            image_mode: "auto".to_owned(),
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
                image_mode: "auto".to_owned()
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
                image_mode: "auto".to_owned()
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
                image_mode: "auto".to_owned()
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
                image_mode: "auto".to_owned()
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
                image_mode: "auto".to_owned()
            }
        );
    }

    #[test]
    fn overlay_edge_cases_empty_editor_and_log_level_only_problems() {
        // An editor overlay with nothing set counts as empty at the
        // top level and merges as the identity.
        let overlay = ConfigOverlay {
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
            log_level: Some("  ".to_owned()),
            ..ConfigOverlay::default()
        };
        assert_eq!(bad_log.validate(), Err(ConfigError::EmptyLogLevel));
        assert!(!bad_log.is_empty());
        let good = ConfigOverlay {
            editor: Some(EditorConfigOverlay {
                tab_width: Some(MAX_TAB_WIDTH),
                scroll_off: Some(0),
                file_icons: Some(false),
                image_mode: Some("card".to_owned()),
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
            theme: " ".to_owned(),
            ..Config::default()
        };
        assert_eq!(only_theme.problems(), vec![ConfigError::EmptyTheme]);
        let only_tab = Config {
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH + 5,
                scroll_off: 3,
                file_icons: true,
                image_mode: "auto".to_owned(),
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
    fn terminal_config_defaults_all_none() {
        let terminal = TerminalConfig::default();
        assert!(terminal.kitty_graphics.is_none());
        assert!(terminal.sixel.is_none());
        assert!(terminal.osc8.is_none());
        assert!(terminal.kitty_keyboard.is_none());
    }
}
