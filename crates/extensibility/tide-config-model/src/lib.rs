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
//! Callers that load configuration (e.g. the TOML adapter) must surface
//! these errors rather than guessing at the user's intent. Fields are
//! public so configuration can be assembled incrementally; validate before
//! relying on a [`Config`] value.

#![forbid(unsafe_code)]

/// Default editor tab width, in terminal cells.
pub const DEFAULT_TAB_WIDTH: usize = 4;
/// Default number of lines kept visible around the cursor (`scrolloff`).
pub const DEFAULT_SCROLL_OFF: usize = 3;
/// Default theme name.
pub const DEFAULT_THEME: &str = "default";
/// Default log level string, forwarded to the logging setup as-is.
pub const DEFAULT_LOG_LEVEL: &str = "info";
/// Largest accepted `tab_width`. Values above this are rejected by validation.
pub const MAX_TAB_WIDTH: usize = 64;

fn default_tab_width() -> usize {
    DEFAULT_TAB_WIDTH
}

fn default_scroll_off() -> usize {
    DEFAULT_SCROLL_OFF
}

fn default_theme() -> String {
    DEFAULT_THEME.to_owned()
}

fn default_log_level() -> String {
    DEFAULT_LOG_LEVEL.to_owned()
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

/// Editor-specific settings.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditorConfig {
    /// Tab width in terminal cells. Default [`DEFAULT_TAB_WIDTH`].
    #[serde(default = "default_tab_width")]
    pub tab_width: usize,
    /// Lines kept visible above/below the cursor. Default [`DEFAULT_SCROLL_OFF`].
    #[serde(default = "default_scroll_off")]
    pub scroll_off: usize,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: DEFAULT_TAB_WIDTH,
            scroll_off: DEFAULT_SCROLL_OFF,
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
        if self.tab_width == 0 || self.tab_width > MAX_TAB_WIDTH {
            return Err(ConfigError::InvalidTabWidth {
                value: self.tab_width,
            });
        }
        Ok(())
    }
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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            editor: EditorConfig::default(),
            theme: DEFAULT_THEME.to_owned(),
            log_level: DEFAULT_LOG_LEVEL.to_owned(),
        }
    }
}

impl Config {
    /// Validates the whole configuration.
    ///
    /// # Errors
    ///
    /// Returns the first [`ConfigError`] encountered: editor validation
    /// first, then theme, then log level.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.editor.validate()?;
        if self.theme.trim().is_empty() {
            return Err(ConfigError::EmptyTheme);
        }
        if self.log_level.trim().is_empty() {
            return Err(ConfigError::EmptyLogLevel);
        }
        Ok(())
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
        assert_eq!(config.theme, "default");
        assert_eq!(config.log_level, "info");
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn editor_defaults_match_documented_values() {
        let editor = EditorConfig::default();
        assert_eq!(editor.tab_width, DEFAULT_TAB_WIDTH);
        assert_eq!(editor.scroll_off, DEFAULT_SCROLL_OFF);
        assert_eq!(editor.validate(), Ok(()));
    }

    #[test]
    fn valid_custom_values_pass_validation() {
        let config = Config {
            editor: EditorConfig {
                tab_width: MAX_TAB_WIDTH,
                scroll_off: 10_000,
            },
            theme: "solarized-dark".to_owned(),
            log_level: "debug".to_owned(),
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
    fn error_messages_are_descriptive() {
        let err = ConfigError::InvalidTabWidth { value: 0 };
        assert!(err.to_string().contains("tab_width"));
        assert!(err.to_string().contains('0'));
    }
}
