package core

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/bethropolis/tide/internal/buffer"
	"github.com/bethropolis/tide/internal/config"
	"github.com/bethropolis/tide/internal/types"
)

// Editor construction reads the process-wide config; load a minimal one
// before any test runs.
func TestMain(m *testing.M) {
	dir, err := os.MkdirTemp("", "tide-core-test-*")
	if err != nil {
		panic(err)
	}
	defer os.RemoveAll(dir)

	cfgPath := filepath.Join(dir, "config.toml")
	content := "[editor]\ntab_width = 4\nscroll_off = 3\n"
	if err := os.WriteFile(cfgPath, []byte(content), 0o644); err != nil {
		panic(err)
	}
	if _, err := config.LoadConfig(cfgPath, nil); err != nil {
		panic(err)
	}
	os.Exit(m.Run())
}

func newTestEditor(t *testing.T, content string) *Editor {
	t.Helper()
	buf := buffer.NewPieceTable()
	if _, err := buf.Insert(types.Position{Line: 0, Col: 0}, []byte(content)); err != nil {
		t.Fatalf("insert fixture content: %v", err)
	}
	return NewEditor(buf, nil, nil)
}

func bufferText(ed *Editor) string {
	return string(ed.GetBuffer().Bytes())
}

func TestDeleteWordForwardUndoRedo(t *testing.T) {
	ed := newTestEditor(t, "hello world")
	ed.SetCursor(types.Position{Line: 0, Col: 0})

	if err := ed.DeleteWordForward(); err != nil {
		t.Fatalf("DeleteWordForward: %v", err)
	}
	if got := bufferText(ed); got != "world" {
		t.Fatalf("after dw = %q, want %q", got, "world")
	}

	undone, err := ed.Undo()
	if err != nil || !undone {
		t.Fatalf("Undo = (%v, %v), want (true, nil)", undone, err)
	}
	if got := bufferText(ed); got != "hello world" {
		t.Fatalf("after undo = %q, want %q", got, "hello world")
	}

	redone, err := ed.Redo()
	if err != nil || !redone {
		t.Fatalf("Redo = (%v, %v), want (true, nil)", redone, err)
	}
	if got := bufferText(ed); got != "world" {
		t.Fatalf("after redo = %q, want %q", got, "world")
	}
}

func TestDeleteWordBackwardUndo(t *testing.T) {
	ed := newTestEditor(t, "hello world")
	ed.SetCursor(types.Position{Line: 0, Col: 6}) // start of "world"

	if err := ed.DeleteWordBackward(); err != nil {
		t.Fatalf("DeleteWordBackward: %v", err)
	}
	if got := bufferText(ed); got != "world" {
		t.Fatalf("after db = %q, want %q", got, "world")
	}

	undone, err := ed.Undo()
	if err != nil || !undone {
		t.Fatalf("Undo = (%v, %v), want (true, nil)", undone, err)
	}
	if got := bufferText(ed); got != "hello world" {
		t.Fatalf("after undo = %q, want %q", got, "hello world")
	}
}

func TestJoinLinesUndo(t *testing.T) {
	ed := newTestEditor(t, "abc\n  def\nghi")
	ed.SetCursor(types.Position{Line: 0, Col: 1})

	if err := ed.JoinLines(); err != nil {
		t.Fatalf("JoinLines: %v", err)
	}
	if got := bufferText(ed); got != "abc def\nghi" {
		t.Fatalf("after J = %q, want %q", got, "abc def\nghi")
	}

	undone, err := ed.Undo()
	if err != nil || !undone {
		t.Fatalf("Undo = (%v, %v), want (true, nil)", undone, err)
	}
	if got := bufferText(ed); got != "abc\n  def\nghi" {
		t.Fatalf("after undo = %q, want original three lines", got)
	}
}
