package app

import (
	"context"
	"fmt"
	"os"

	"github.com/bethropolis/tide/internal/buffer"
	"github.com/bethropolis/tide/internal/config"
	"github.com/bethropolis/tide/internal/core"
	"github.com/bethropolis/tide/internal/logger"
)

func (a *App) getActiveEditor() *core.Editor {
	if len(a.editors) == 0 {
		return nil
	}
	return a.editors[a.activeEditorIndex]
}

// createEditor loads filePath into a new Editor. A missing file is not an
// error (it becomes a new buffer bound to that path); any other load
// failure is returned so callers can surface it instead of silently
// starting empty. Highlighting is left to highlightAsync, which runs in
// the background.
func (a *App) createEditor(filePath string) (*core.Editor, error) {
	buf := buffer.NewPieceTable()

	if filePath != "" {
		if err := buf.Load(filePath); err != nil && !os.IsNotExist(err) {
			return nil, fmt.Errorf("failed to open file '%s': %w", filePath, err)
		}
	}

	// Use the event manager so the highlight manager can dispatch TypeHighlightComplete
	// when a background highlighting pass finishes; the app subscribes to that event
	// to call MarkAllDirty() + requestRedraw().
	editor := core.NewEditor(buf, a.highlighterService, a.eventManager)

	w, h := a.tuiManager.Size()
	editor.SetViewSize(w, h-config.StatusBarHeight)
	return editor, nil
}

// highlightAsync runs the initial syntax-highlight pass for an editor in a
// background goroutine, then marks it dirty and requests a redraw.
func (a *App) highlightAsync(ed *core.Editor, filePath string) {
	lang, queryBytes := a.highlighterService.GetLanguage(filePath)
	if lang == nil {
		if hm := ed.GetHighlightManager(); hm != nil {
			hm.ClearHighlights()
		}
		return
	}

	content := ed.GetBuffer().Bytes() // snapshot; avoids racing edits
	go func() {
		highlights, tree, err := a.highlighterService.HighlightBuffer(context.Background(), content, lang, queryBytes, nil)
		if err != nil {
			logger.Warnf("App: Initial async highlighting failed for '%s': %v", filePath, err)
			return
		}
		if hm := ed.GetHighlightManager(); hm != nil {
			hm.UpdateHighlights(highlights, tree)
		}
		ed.MarkAllDirty()
		a.requestRedraw()
	}()
}

// OpenFile opens a file in a new buffer or switches to it if already open
func (a *App) OpenFile(filePath string) {
	// Check if already open
	for i, ed := range a.editors {
		if ed.GetBuffer().FilePath() == filePath {
			a.activeEditorIndex = i
			if a.modeHandler != nil {
				a.modeHandler.SetEditor(a.getActiveEditor())
			}
			a.statusBar.SetTemporaryMessage("Switched to %s", filePath)
			a.requestRedraw()
			return
		}
	}

	// Create new editor
	newEd, err := a.createEditor(filePath)
	if err != nil {
		logger.Errorf("Failed to open file: %v", err)
		a.statusBar.SetTemporaryMessage("Failed to open %s", filePath)
		a.requestRedraw()
		return
	}
	a.highlightAsync(newEd, filePath)
	a.editors = append(a.editors, newEd)
	a.activeEditorIndex = len(a.editors) - 1
	if a.modeHandler != nil {
		a.modeHandler.SetEditor(a.getActiveEditor())
	}
	a.statusBar.SetTemporaryMessage("Opened %s", filePath)
	a.requestRedraw()
}

// NextBuffer switches to the next buffer
func (a *App) NextBuffer() {
	if len(a.editors) <= 1 {
		return
	}
	a.activeEditorIndex = (a.activeEditorIndex + 1) % len(a.editors)
	if a.modeHandler != nil {
		a.modeHandler.SetEditor(a.getActiveEditor())
	}
	a.getActiveEditor().MarkAllDirty() // Force full redraw for the newly active buffer
	a.statusBar.SetTemporaryMessage("Buffer %d/%d", a.activeEditorIndex+1, len(a.editors))
	a.requestRedraw()
}

// PrevBuffer switches to the previous buffer
func (a *App) PrevBuffer() {
	if len(a.editors) <= 1 {
		return
	}
	a.activeEditorIndex = (a.activeEditorIndex - 1 + len(a.editors)) % len(a.editors)
	if a.modeHandler != nil {
		a.modeHandler.SetEditor(a.getActiveEditor())
	}
	a.getActiveEditor().MarkAllDirty() // Force full redraw for the newly active buffer
	a.statusBar.SetTemporaryMessage("Buffer %d/%d", a.activeEditorIndex+1, len(a.editors))
	a.requestRedraw()
}

// CloseBuffer closes the active buffer
func (a *App) CloseBuffer() error {
	active := a.getActiveEditor()
	if active == nil {
		return nil
	}
	if active.GetBuffer().IsModified() {
		return fmt.Errorf("buffer has unsaved changes (use :bd! to force)")
	}

	a.ForceCloseBuffer()
	return nil
}

// ForceCloseBuffer closes the active buffer without checking for modifications
func (a *App) ForceCloseBuffer() {
	if len(a.editors) <= 1 {
		a.quit <- struct{}{}
		return
	}

	// Remove from slice
	a.editors = append(a.editors[:a.activeEditorIndex], a.editors[a.activeEditorIndex+1:]...)
	if a.activeEditorIndex >= len(a.editors) {
		a.activeEditorIndex = len(a.editors) - 1
	}

	if a.modeHandler != nil {
		a.modeHandler.SetEditor(a.getActiveEditor())
	}
	a.getActiveEditor().MarkAllDirty()
	a.statusBar.SetTemporaryMessage("Buffer closed")
	a.requestRedraw()
}
