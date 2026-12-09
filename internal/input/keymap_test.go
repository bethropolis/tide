package input

import (
	"testing"

	"github.com/bethropolis/tide/internal/config"
	"github.com/gdamore/tcell/v2"
)

// User bindings must apply only in their configured mode; other modes keep
// the global defaults.
func TestLoadUserBindingsArePerMode(t *testing.T) {
	p := NewInputProcessor()
	cfg := &config.KeybindConfig{
		Normal: map[string]string{"ctrl+s": "quit"},
		Insert: map[string]string{"escape": "enter_normal"},
	}
	if err := p.LoadUserBindings(cfg); err != nil {
		t.Fatalf("LoadUserBindings: %v", err)
	}

	ctrlS := tcell.NewEventKey(tcell.KeyCtrlS, 0, tcell.ModCtrl)
	if got := p.ProcessEvent(ctrlS, "normal").Action; got != ActionQuit {
		t.Errorf("ctrl+s in normal = %v, want %v (user override)", got, ActionQuit)
	}
	if got := p.ProcessEvent(ctrlS, "insert").Action; got != ActionSave {
		t.Errorf("ctrl+s in insert = %v, want %v (global default)", got, ActionSave)
	}

	escape := tcell.NewEventKey(tcell.KeyEscape, 0, 0)
	if got := p.ProcessEvent(escape, "insert").Action; got != ActionEnterNormalMode {
		t.Errorf("escape in insert = %v, want %v (user override)", got, ActionEnterNormalMode)
	}
	if got := p.ProcessEvent(escape, "normal").Action; got != ActionQuit {
		t.Errorf("escape in normal = %v, want %v (global default)", got, ActionQuit)
	}
}
