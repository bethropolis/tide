package core

import (
	"bytes"
	"fmt"
	"unicode/utf8"

	"github.com/bethropolis/tide/internal/core/history"
	"github.com/bethropolis/tide/internal/event"
	"github.com/bethropolis/tide/internal/logger"
	"github.com/bethropolis/tide/internal/types"
)

// Text operation methods delegated to textOps
func (e *Editor) InsertRune(r rune) error {
	if e.textOps == nil {
		logger.Warnf("Editor.InsertRune: textOps manager is nil")
		return nil
	}
	return e.textOps.InsertRune(r)
}

func (e *Editor) InsertNewLine() error {
	if e.textOps == nil {
		logger.Warnf("Editor.InsertNewLine: textOps manager is nil")
		return nil
	}
	return e.textOps.InsertNewLine()
}

func (e *Editor) InsertTab() error {
	if e.textOps == nil {
		logger.Warnf("Editor.InsertTab: textOps manager is nil")
		return nil
	}
	return e.textOps.InsertTab()
}

func (e *Editor) DeleteBackward() error {
	if e.textOps == nil {
		logger.Warnf("Editor.DeleteBackward: textOps manager is nil")
		return nil
	}
	return e.textOps.DeleteBackward()
}

func (e *Editor) DeleteForward() error {
	if e.textOps == nil {
		logger.Warnf("Editor.DeleteForward: textOps manager is nil")
		return nil
	}
	return e.textOps.DeleteForward()
}

// Clipboard operations delegated to clipboardManager
func (e *Editor) YankSelection() (bool, error) {
	if e.clipboardManager == nil {
		logger.Warnf("Editor.YankSelection: clipboardManager is nil")
		return false, nil
	}
	return e.clipboardManager.YankSelection()
}

func (e *Editor) CutSelection() (bool, error) {
	if e.clipboardManager == nil {
		logger.Warnf("Editor.CutSelection: clipboardManager is nil")
		return false, nil
	}
	return e.clipboardManager.CutSelection()
}

// DeleteBlockSelection deletes the blockwise selection without copying it
// to the clipboard (visual-block change).
func (e *Editor) DeleteBlockSelection() (bool, error) {
	if e.clipboardManager == nil {
		logger.Warnf("Editor.DeleteBlockSelection: clipboardManager is nil")
		return false, nil
	}
	return e.clipboardManager.DeleteBlockSelection()
}

func (e *Editor) Paste(after bool) (bool, error) {
	if e.clipboardManager == nil {
		logger.Warnf("Editor.Paste: clipboardManager is nil")
		return false, nil
	}
	return e.clipboardManager.Paste(after)
}

// Cursor operations delegated to cursorManager
func (e *Editor) MoveCursor(deltaLine, deltaCol int) {
	if e.cursorManager == nil {
		logger.Warnf("Editor.MoveCursor: cursorManager is nil")
		return
	}

	e.cursorManager.Move(deltaLine, deltaCol)

	// Update selection end if we're selecting
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}

	logger.DebugTagf("core", "MoveCursor: Delta(%d,%d) → NewCursor(%d,%d)",
		deltaLine, deltaCol, e.GetCursor().Line, e.GetCursor().Col)
}

func (e *Editor) PageMove(deltaPages int) {
	if e.cursorManager == nil {
		logger.Warnf("Editor.PageMove: cursorManager is nil")
		return
	}

	e.cursorManager.PageMove(deltaPages)

	// Update selection end if we're selecting
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}

	logger.DebugTagf("core", "PageMove: Delta(%d) → NewCursor(%d,%d)",
		deltaPages, e.GetCursor().Line, e.GetCursor().Col)
}

func (e *Editor) Home() {
	if e.cursorManager == nil {
		logger.Warnf("Editor.Home: cursorManager is nil")
		return
	}

	e.cursorManager.MoveToLineStart()

	// Update selection end if we're selecting
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}

	logger.DebugTagf("core", "Home: NewCursor(%d,%d)", e.GetCursor().Line, e.GetCursor().Col)
}

func (e *Editor) End() {
	if e.cursorManager == nil {
		logger.Warnf("Editor.End: cursorManager is nil")
		return
	}

	e.cursorManager.MoveToLineEnd()

	// Update selection end if we're selecting
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}

	logger.DebugTagf("core", "End: NewCursor(%d,%d)", e.GetCursor().Line, e.GetCursor().Col)
}

// HardHome moves the cursor to column 0 (Vim '0' behaviour).
func (e *Editor) HardHome() {
	if e.cursorManager == nil {
		return
	}
	e.cursorManager.MoveToHardLineStart()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// WordForward moves the cursor to the start of the next word (Vim 'w').
func (e *Editor) WordForward() {
	if e.cursorManager == nil {
		return
	}
	e.cursorManager.MoveWordForward()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// WordBackward moves the cursor to the start of the current/previous word (Vim 'b').
func (e *Editor) WordBackward() {
	if e.cursorManager == nil {
		return
	}
	e.cursorManager.MoveWordBackward()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// WordEnd moves the cursor to the end of the current/next word (Vim 'e').
func (e *Editor) WordEnd() {
	if e.cursorManager == nil {
		return
	}
	e.cursorManager.MoveWordEnd()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// GoToFileStart moves the cursor to the first line of the buffer (Vim 'gg').
func (e *Editor) GoToFileStart() {
	if e.cursorManager == nil {
		return
	}
	e.cursorManager.SetPosition(types.Position{Line: 0, Col: 0})
	e.cursorManager.ScrollToCursor()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// GoToFileEnd moves the cursor to the last line of the buffer (Vim 'G').
func (e *Editor) GoToFileEnd() {
	if e.cursorManager == nil || e.buffer == nil {
		return
	}
	lastLine := e.buffer.LineCount() - 1
	if lastLine < 0 {
		lastLine = 0
	}
	e.cursorManager.SetPosition(types.Position{Line: lastLine, Col: 0})
	e.cursorManager.ScrollToCursor()
	if e.selectionManager != nil && e.selectionManager.IsSelecting() {
		e.selectionManager.UpdateSelectionEnd()
	}
}

// DeleteWordForward deletes from the cursor to the start of the next word (Vim 'dw').
// The deletion is recorded in history and dispatched with its real EditInfo.
func (e *Editor) DeleteWordForward() error {
	buf := e.GetBuffer()
	if buf == nil {
		return nil
	}
	cursorBefore := e.GetCursor()
	e.WordForward()
	end := e.GetCursor()
	if cursorBefore == end {
		return nil
	}
	deleted := []byte(buf.GetText(cursorBefore, end))
	editInfo, err := buf.Delete(cursorBefore, end)
	if err != nil {
		return err
	}
	e.SetCursor(cursorBefore)
	if e.historyManager != nil && len(deleted) > 0 {
		e.historyManager.RecordChange(history.Change{
			Type:          history.DeleteAction,
			Text:          deleted,
			StartPosition: cursorBefore,
			EndPosition:   end,
			CursorBefore:  cursorBefore,
		})
	}
	if e.eventManager != nil {
		e.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	}
	return nil
}

// DeleteWordBackward deletes from the cursor back to the start of the current/previous word (Vim 'db').
// The deletion is recorded in history and dispatched with its real EditInfo.
func (e *Editor) DeleteWordBackward() error {
	buf := e.GetBuffer()
	if buf == nil {
		return nil
	}
	cursorBefore := e.GetCursor()
	e.WordBackward()
	start := e.GetCursor()
	if cursorBefore == start {
		return nil
	}
	deleted := []byte(buf.GetText(start, cursorBefore))
	editInfo, err := buf.Delete(start, cursorBefore)
	if err != nil {
		return err
	}
	if e.historyManager != nil && len(deleted) > 0 {
		e.historyManager.RecordChange(history.Change{
			Type:          history.DeleteAction,
			Text:          deleted,
			StartPosition: start,
			EndPosition:   cursorBefore,
			CursorBefore:  cursorBefore,
		})
	}
	if e.eventManager != nil {
		e.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	}
	return nil
}

// JoinLines joins the current line with the next line (Vim 'J'): the next
// line's leading whitespace is stripped and replaced with a single space.
// Recorded as a single history transaction so one undo restores both lines.
func (e *Editor) JoinLines() error {
	buf := e.GetBuffer()
	if buf == nil {
		return nil
	}
	pos := e.GetCursor()
	if pos.Line >= buf.LineCount()-1 {
		return nil
	}

	line, err := buf.Line(pos.Line)
	if err != nil {
		return err
	}
	nextLine, err := buf.Line(pos.Line + 1)
	if err != nil {
		return err
	}

	joinPos := types.Position{Line: pos.Line, Col: utf8.RuneCount(line)}
	endOfNext := types.Position{Line: pos.Line + 1, Col: utf8.RuneCount(nextLine)}
	// Range being removed: the newline plus the whole next line.
	deleted := []byte(buf.GetText(joinPos, endOfNext))

	var inserted []byte
	if trimmed := bytes.TrimLeft(nextLine, " \t"); len(trimmed) > 0 {
		inserted = []byte(" " + string(trimmed))
	}

	if e.historyManager != nil {
		e.historyManager.BeginTransaction()
		defer e.historyManager.EndTransaction(pos)
	}

	editInfo, err := buf.Delete(joinPos, endOfNext)
	if err != nil {
		return err
	}
	if e.historyManager != nil && len(deleted) > 0 {
		e.historyManager.RecordChange(history.Change{
			Type:          history.DeleteAction,
			Text:          deleted,
			StartPosition: joinPos,
			EndPosition:   endOfNext,
			CursorBefore:  pos,
		})
	}
	if e.eventManager != nil {
		e.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	}

	if len(inserted) == 0 {
		return nil
	}
	editInfo, err = buf.Insert(joinPos, inserted)
	if err != nil {
		return err
	}
	if e.historyManager != nil {
		e.historyManager.RecordChange(history.Change{
			Type:          history.InsertAction,
			Text:          inserted,
			StartPosition: joinPos,
			EndPosition:   types.Position{Line: joinPos.Line, Col: joinPos.Col + utf8.RuneCount(inserted)},
			CursorBefore:  joinPos,
		})
	}
	if e.eventManager != nil {
		e.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	}
	return nil
}

// Find operations delegated to findManager
func (e *Editor) Find(term string, startPos types.Position, forward bool) (types.Position, bool) {
	if e.findManager == nil {
		logger.Warnf("Editor.Find: findManager is nil")
		return types.Position{}, false
	}
	err := e.findManager.HighlightMatches(term)
	if err != nil {
		return types.Position{}, false
	}
	matchPos, found, _ := e.findManager.FindNext(forward) // Ignore wrapped status
	if found {
		return matchPos, true
	}
	return types.Position{}, false
}

func (e *Editor) HighlightMatches(term string) error {
	if e.findManager == nil {
		logger.Warnf("Editor.HighlightMatches: findManager is nil")
		return fmt.Errorf("find manager not initialized")
	}
	return e.findManager.HighlightMatches(term)
}

// Replace performs a find and replace operation using findManager
func (e *Editor) Replace(pattern, replacement string, global, caseInsensitive bool) (int, error) {
	if e.findManager == nil {
		logger.Warnf("Editor.Replace: findManager is nil")
		return 0, fmt.Errorf("find manager not initialized")
	}
	return e.findManager.Replace(pattern, replacement, global, caseInsensitive)
}

// ReplaceAll replaces all occurrences of pattern across the entire buffer.
// Wraps the operation in a history transaction for atomic undo.
func (e *Editor) ReplaceAll(pattern, replacement string, caseInsensitive bool) (int, error) {
	if e.findManager == nil {
		logger.Warnf("Editor.ReplaceAll: findManager is nil")
		return 0, fmt.Errorf("find manager not initialized")
	}
	cursorBefore := e.GetCursor()
	if e.historyManager != nil {
		e.historyManager.BeginTransaction()
	}
	count, err := e.findManager.ReplaceAll(pattern, replacement, caseInsensitive)
	if e.historyManager != nil {
		e.historyManager.EndTransaction(cursorBefore)
	}
	return count, err
}

// ReplaceInRange replaces all occurrences of pattern in [startLine, endLine].
// Wraps the operation in a history transaction for atomic undo.
func (e *Editor) ReplaceInRange(pattern, replacement string, startLine, endLine int, caseInsensitive bool) (int, error) {
	if e.findManager == nil {
		logger.Warnf("Editor.ReplaceInRange: findManager is nil")
		return 0, fmt.Errorf("find manager not initialized")
	}
	cursorBefore := e.GetCursor()
	if e.historyManager != nil {
		e.historyManager.BeginTransaction()
	}
	count, err := e.findManager.ReplaceInRange(pattern, replacement, startLine, endLine, caseInsensitive)
	if e.historyManager != nil {
		e.historyManager.EndTransaction(cursorBefore)
	}
	return count, err
}

// SaveBuffer handles buffer saving, accepting an optional override path.
func (e *Editor) SaveBuffer(filePath ...string) error { // Use variadic string
	savePath := ""
	if len(filePath) > 0 {
		savePath = filePath[0] // Use first provided path if given
	}
	// Delegate to buffer's save method
	err := e.buffer.Save(savePath)
	if err != nil {
		return err // Propagate error
	}
	// Dispatch save event with the ACTUAL path saved to
	if e.eventManager != nil {
		// Get the potentially updated path from the buffer
		actualPath := ""
		if bufWithFP, ok := e.buffer.(interface{ FilePath() string }); ok {
			actualPath = bufWithFP.FilePath()
		}
		e.eventManager.Dispatch(event.TypeBufferSaved, event.BufferSavedData{FilePath: actualPath})
	}
	return nil
}

// GetVisualSelectionLines returns the start and end line numbers of the current
// visual selection. If no selection is active it returns the cursor line for both.
func (e *Editor) GetVisualSelectionLines() (startLine, endLine int) {
	start, end, ok := e.GetSelection()
	if !ok {
		cur := e.GetCursor()
		return cur.Line, cur.Line
	}
	return start.Line, end.Line
}
func (e *Editor) GetBufferCol(lineIdx int, visualCol int) int {
	if e.cursorManager == nil {
		return visualCol
	}
	if lineIdx < 0 || lineIdx >= e.buffer.LineCount() {
		return visualCol
	}

	lineBytes, err := e.buffer.Line(lineIdx)
	if err != nil {
		return visualCol
	}

	return e.cursorManager.GetBufferCol(string(lineBytes), visualCol)
}
