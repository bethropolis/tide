package config

import (
	"os"
	"path/filepath"
	"testing"
)

// LoadConfig is a process-wide singleton (sync.Once), so this package gets
// exactly one test that exercises the full load-and-merge path.
func TestLoadConfigMergesFileSettings(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "config.toml")
	content := `
[editor]
tab_width = 2

[keybindings.normal]
"ctrl+s" = "save"

[keybindings.insert]
"escape" = "enter_normal"

[plugins.autosave]
interval_seconds = 42
`
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}

	cfg, err := LoadConfig(path, nil)
	if err != nil {
		t.Fatalf("LoadConfig: %v", err)
	}

	if cfg.Keybinds.Normal["ctrl+s"] != "save" {
		t.Errorf("keybindings.normal ctrl+s = %q, want %q", cfg.Keybinds.Normal["ctrl+s"], "save")
	}
	if cfg.Keybinds.Insert["escape"] != "enter_normal" {
		t.Errorf("keybindings.insert escape = %q, want %q", cfg.Keybinds.Insert["escape"], "enter_normal")
	}
	autosave, ok := cfg.Plugins["autosave"]
	if !ok {
		t.Fatalf("plugins.autosave missing, got %v", cfg.Plugins)
	}
	if autosave["interval_seconds"] != int64(42) {
		t.Errorf("plugins.autosave.interval_seconds = %v, want 42", autosave["interval_seconds"])
	}
	if cfg.Editor.TabWidth != 2 {
		t.Errorf("editor.tab_width = %d, want 2", cfg.Editor.TabWidth)
	}
	// scroll_off is absent from the file; the default must survive the merge
	// rather than being clobbered with the zero value.
	if cfg.Editor.ScrollOff != DefaultScrollOff {
		t.Errorf("editor.scroll_off = %d, want default %d", cfg.Editor.ScrollOff, DefaultScrollOff)
	}
}
