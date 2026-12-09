// internal/config/config.go
package config

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"

	"github.com/BurntSushi/toml"
	"github.com/bethropolis/tide/internal/logger"
)

// Config holds the application's combined configuration.
type Config struct {
	Logger   logger.Config                     `toml:"logger"`      // Embed logger config under [logger] table
	Editor   EditorConfig                      `toml:"editor"`      // Editor-specific settings
	Keybinds KeybindConfig                     `toml:"keybindings"` // User-defined keybindings under [keybindings]
	Plugins  map[string]map[string]interface{} `toml:"plugins"`     // Holds plugin configurations
}

// EditorConfig holds editor-specific settings.
type EditorConfig struct {
	TabWidth        int  `toml:"tab_width"`
	ScrollOff       int  `toml:"scroll_off"`
	SystemClipboard bool `toml:"system_clipboard"`
	StatusBarHeight int  `toml:"status_bar_height"`
}

// KeybindConfig holds user-defined keybindings per editor mode.
// Each mode contains a map of key-combination string → action name.
type KeybindConfig struct {
	Normal     map[string]string `toml:"normal"`
	Insert     map[string]string `toml:"insert"`
	Command    map[string]string `toml:"command"`
	Find       map[string]string `toml:"find"`
	Visual     map[string]string `toml:"visual"`
	VisualLine map[string]string `toml:"visual_line"`
}

var (
	loadedConfig *Config
	loadOnce     sync.Once
	loadErr      error
)

// NewDefaultConfig creates a Config struct with default values.
func NewDefaultConfig() *Config {
	return &Config{
		Logger: logger.Config{
			LogLevel:    "info",
			LogFilePath: "", // Empty means default path logic in logger.Init applies
			// Filter lists default to empty/nil
		},
		Editor: EditorConfig{
			TabWidth:        DefaultTabWidth,
			ScrollOff:       DefaultScrollOff,
			SystemClipboard: SystemClipboard,
			StatusBarHeight: StatusBarHeight, // Initialize with the constant value
		},
		Keybinds: KeybindConfig{},                         // No default overrides — normal defaults come from input package
		Plugins:  make(map[string]map[string]interface{}), // Initialize Plugins map
	}
}

// loadFromFile attempts to load configuration from a TOML file.
// It returns the loaded config, the set of dotted key paths present in the
// file (e.g. "editor.scroll_off"), and an error (nil if the file is missing
// or loaded successfully). Presence matters for fields whose zero value is a
// legitimate setting, such as scroll_off = 0.
func loadFromFile(filePath string, verbose bool) (*Config, map[string]bool, error) {
	cfg := &Config{} // Start empty, we'll merge later
	present := make(map[string]bool)
	_, err := os.Stat(filePath)
	if os.IsNotExist(err) {
		if verbose {
			logger.Debugf("Config file not found: %s", filePath)
		}
		return cfg, present, nil // File not found is not an error here
	}
	if err != nil {
		// Other error stating the file
		return cfg, present, fmt.Errorf("error checking config file '%s': %w", filePath, err)
	}

	if verbose {
		logger.Debugf("Attempting to load configuration from: %s", filePath)
	}
	metadata, err := toml.DecodeFile(filePath, cfg)
	if err != nil {
		return cfg, present, fmt.Errorf("failed to parse config file '%s': %w", filePath, err)
	}
	for _, keyPath := range metadata.Keys() {
		present[strings.Join(keyPath, ".")] = true
	}
	if len(metadata.Undecoded()) > 0 && verbose {
		logger.Warnf("Config file '%s': Unrecognized keys: %v", filePath, metadata.Undecoded())
	}
	if verbose {
		logger.Infof("Successfully loaded configuration from: %s", filePath)
	}

	// Convert plugin names in the loaded config to lowercase
	if cfg.Plugins != nil {
		lowerPlugins := make(map[string]map[string]interface{}, len(cfg.Plugins))
		for name, pluginCfg := range cfg.Plugins {
			lowerPlugins[strings.ToLower(name)] = pluginCfg
		}
		cfg.Plugins = lowerPlugins // Replace with lowercase keys
	}

	return cfg, present, nil
}

// validate checks config values and resets invalid ones to defaults.
func (c *Config) validate() {
	defaults := NewDefaultConfig() // Get defaults for comparison/reset

	// Validate Editor config
	if c.Editor.TabWidth <= 0 {
		c.Editor.TabWidth = defaults.Editor.TabWidth
	}
	if c.Editor.ScrollOff < 0 { // Allow 0
		c.Editor.ScrollOff = defaults.Editor.ScrollOff
	}

	// Validate Logger config
	if c.Logger.LogLevel == "" {
		c.Logger.LogLevel = defaults.Logger.LogLevel
	}

	// Ensure StatusBarHeight has a valid value
	if c.Editor.StatusBarHeight <= 0 {
		c.Editor.StatusBarHeight = defaults.Editor.StatusBarHeight
	}
}

// LoadConfig orchestrates loading defaults, file, applying flags, and validation.
// It should be called only once, typically from main.
func LoadConfig(configFilePath string, flags *Flags) (*Config, error) {
	loadOnce.Do(func() {
		// During initial load, avoid logging as logger isn't initialized yet
		verbose := false

		cfg := NewDefaultConfig() // Start with defaults

		// Determine effective config file path
		effectivePath := configFilePath
		if effectivePath == "" { // If flag not set, try default location
			configDir, err := os.UserConfigDir()
			if err == nil {
				effectivePath = filepath.Join(configDir, AppName, DefaultConfigFileName)
			} else {
				// We can't log this yet as logger isn't initialized
				effectivePath = "" // Cannot load default path
			}
		}

		// Load from file if path is determined
		if effectivePath != "" {
			fileCfg, present, err := loadFromFile(effectivePath, verbose)
			if err != nil {
				// Store error to return later (can't log yet)
				loadErr = err
			} else if fileCfg != nil {
				// Merge file config settings that are set
				if fileCfg.Logger.LogLevel != "" {
					cfg.Logger = fileCfg.Logger
				}

				// Only apply Editor config if values are valid
				if fileCfg.Editor.TabWidth > 0 {
					cfg.Editor.TabWidth = fileCfg.Editor.TabWidth
				}
				// scroll_off = 0 is legitimate, so gate on presence, not value.
				if present["editor.scroll_off"] {
					cfg.Editor.ScrollOff = fileCfg.Editor.ScrollOff
				}
				if present["editor.system_clipboard"] {
					cfg.Editor.SystemClipboard = fileCfg.Editor.SystemClipboard
				}

				// User keybindings and plugin settings live outside
				// [logger]/[editor]; copy them over or they are silently lost.
				if len(fileCfg.Keybinds.Normal) > 0 || len(fileCfg.Keybinds.Insert) > 0 ||
					len(fileCfg.Keybinds.Command) > 0 || len(fileCfg.Keybinds.Find) > 0 ||
					len(fileCfg.Keybinds.Visual) > 0 || len(fileCfg.Keybinds.VisualLine) > 0 {
					cfg.Keybinds = fileCfg.Keybinds
				}
				if len(fileCfg.Plugins) > 0 {
					cfg.Plugins = fileCfg.Plugins
				}
			}
		}

		// Apply flag overrides (if flags were parsed)
		if flags != nil {
			flags.ApplyOverrides(cfg, verbose) // Pass verbose flag here
		}

		// Validate the final merged configuration (no logging during initial load)
		cfg.validate()

		loadedConfig = cfg // Store globally
	})

	return loadedConfig, loadErr
}

// Get returns the loaded application configuration. Panics if LoadConfig wasn't called.
func Get() *Config {
	if loadedConfig == nil {
		// This indicates a programming error - LoadConfig should be called in main.
		panic("config.Get() called before config.LoadConfig()")
	}
	return loadedConfig
}
