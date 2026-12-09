// internal/app/editor_api.go
package app

import (
	"bytes"
	"fmt"
	"path/filepath"
	"strings"
	"unicode/utf8"

	"github.com/bethropolis/tide/internal/commands"
	"github.com/bethropolis/tide/internal/config"
	"github.com/bethropolis/tide/internal/core/history"
	"github.com/bethropolis/tide/internal/event"
	"github.com/bethropolis/tide/internal/logger"
	"github.com/bethropolis/tide/internal/plugin"
	"github.com/bethropolis/tide/internal/theme"
	"github.com/bethropolis/tide/internal/tui"
	"github.com/bethropolis/tide/internal/types"
	"github.com/gdamore/tcell/v2"
)

// Ensure appEditorAPI implements the plugin.EditorAPI interface.
var _ plugin.EditorAPI = (*appEditorAPI)(nil)

// Verify that appEditorAPI implements the theme.ThemeAPI interface
var _ theme.ThemeAPI = (*appEditorAPI)(nil)

// Add verification for commands.ThemeAPI interface
var _ commands.ThemeAPI = (*appEditorAPI)(nil)

// appEditorAPI provides the concrete implementation of the EditorAPI interface.
type appEditorAPI struct {
	app *App // Reference back to the main application
}

// newEditorAPI creates a new API adapter instance.
// Changed from NewEditorAPI to be unexported, as it's internal to app package.
func newEditorAPI(app *App) *appEditorAPI {
	return &appEditorAPI{app: app}
}

// --- Buffer Access ---

func (api *appEditorAPI) GetBufferLines(startLine, endLine int) ([][]byte, error) {
	// TODO: Implement range checking and slicing logic on app.editor.GetBuffer()
	// For now, return all lines as a placeholder
	return api.app.getActiveEditor().GetBuffer().Lines(), nil
}

func (api *appEditorAPI) GetBufferLine(line int) ([]byte, error) {
	return api.app.getActiveEditor().GetBuffer().Line(line)
}

func (api *appEditorAPI) GetBufferLineCount() int {
	return api.app.getActiveEditor().GetBuffer().LineCount()
}

func (api *appEditorAPI) GetBufferFilePath() string {
	return api.app.getActiveEditor().GetBuffer().FilePath()
}

func (api *appEditorAPI) IsBufferModified() bool {
	return api.app.getActiveEditor().GetBuffer().IsModified()
}

func (api *appEditorAPI) GetBufferBytes() []byte {
	return api.app.getActiveEditor().GetBuffer().Bytes() // Delegate to buffer's Bytes()
}

// --- Buffer Modification ---

func (api *appEditorAPI) InsertText(pos types.Position, text []byte) error {
	ed := api.app.getActiveEditor()
	if ed == nil {
		return fmt.Errorf("no active editor")
	}
	cursorBefore := ed.GetCursor()
	editInfo, err := ed.GetBuffer().Insert(pos, text)
	if err != nil {
		return err
	}
	// Record for undo so plugin edits (incl. Lua tide.insert_text) revert cleanly.
	if hm := ed.GetHistoryManager(); hm != nil && len(text) > 0 {
		hm.RecordChange(history.Change{
			Type:          history.InsertAction,
			Text:          append([]byte(nil), text...),
			StartPosition: pos,
			EndPosition:   advancePosition(pos, text),
			CursorBefore:  cursorBefore,
		})
	}
	api.app.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	api.app.requestRedraw()
	return nil
}

func (api *appEditorAPI) DeleteRange(start, end types.Position) error {
	ed := api.app.getActiveEditor()
	if ed == nil {
		return fmt.Errorf("no active editor")
	}
	cursorBefore := ed.GetCursor()
	deleted := []byte(ed.GetBuffer().GetText(start, end))
	editInfo, err := ed.GetBuffer().Delete(start, end)
	if err != nil {
		return err
	}
	if hm := ed.GetHistoryManager(); hm != nil && len(deleted) > 0 {
		hm.RecordChange(history.Change{
			Type:          history.DeleteAction,
			Text:          deleted,
			StartPosition: start,
			EndPosition:   end,
			CursorBefore:  cursorBefore,
		})
	}
	api.app.eventManager.Dispatch(event.TypeBufferModified, event.BufferModifiedData{Edit: editInfo})
	api.app.requestRedraw()
	return nil
}

// advancePosition returns the position just after text inserted at pos.
func advancePosition(pos types.Position, text []byte) types.Position {
	lines := bytes.Split(text, []byte("\n"))
	if len(lines) == 1 {
		return types.Position{Line: pos.Line, Col: pos.Col + utf8.RuneCount(text)}
	}
	return types.Position{
		Line: pos.Line + len(lines) - 1,
		Col:  utf8.RuneCount(lines[len(lines)-1]),
	}
}

// Replace implements the Replace method for substitution command
func (api *appEditorAPI) Replace(pattern, replacement string, global, caseInsensitive bool) (int, error) {
	return api.app.getActiveEditor().Replace(pattern, replacement, global, caseInsensitive)
}

// ReplaceAll replaces all occurrences of pattern across the entire buffer (:%s).
func (api *appEditorAPI) ReplaceAll(pattern, replacement string, caseInsensitive bool) (int, error) {
	return api.app.getActiveEditor().ReplaceAll(pattern, replacement, caseInsensitive)
}

// ReplaceInRange replaces all occurrences of pattern in [startLine, endLine] (:'<,'>s).
func (api *appEditorAPI) ReplaceInRange(pattern, replacement string, startLine, endLine int, caseInsensitive bool) (int, error) {
	return api.app.getActiveEditor().ReplaceInRange(pattern, replacement, startLine, endLine, caseInsensitive)
}

// --- Cursor & Viewport ---

func (api *appEditorAPI) GetCursor() types.Position {
	return api.app.getActiveEditor().GetCursor()
}

func (api *appEditorAPI) SetCursor(pos types.Position) {
	api.app.getActiveEditor().SetCursor(pos) // Editor's method handles clamping/scrolling/events
	api.app.requestRedraw()                  // Ensure redraw happens after API call sets cursor
}

func (api *appEditorAPI) GetViewport() (int, int) {
	return api.app.getActiveEditor().GetViewport()
}

// --- Event Bus Interaction ---

func (api *appEditorAPI) DispatchEvent(eventType event.Type, data interface{}) {
	api.app.eventManager.Dispatch(eventType, data) // Delegate to app's manager
}

func (api *appEditorAPI) SubscribeEvent(eventType event.Type, handler event.Handler) event.SubscriptionID {
	return api.app.eventManager.Subscribe(eventType, handler)
}

func (api *appEditorAPI) UnsubscribeEvent(eventType event.Type, id event.SubscriptionID) {
	api.app.eventManager.Unsubscribe(eventType, id)
}

// --- Command Registration ---

func (api *appEditorAPI) RegisterCommand(name string, cmdFunc plugin.CommandFunc) error {
	// Get the mode handler via the app reference and delegate
	if api.app == nil || api.app.GetModeHandler() == nil {
		// This would be a programming error during setup
		logger.Debugf("ERROR: appEditorAPI cannot register command '%s', app or modeHandler is nil", name)
		return fmt.Errorf("internal error: API cannot access command registration")
	}
	return api.app.GetModeHandler().RegisterCommand(name, cmdFunc) // <<< DELEGATE
}

// RegisterThemeCommand implements the theme.ThemeAPI interface
func (api *appEditorAPI) RegisterThemeCommand(name string, cmdFunc theme.CommandFunc) error {
	// Since theme.CommandFunc is a type alias for func([]string) error,
	// we can delegate to the ModeHandler's RegisterCommand directly
	if api.app == nil || api.app.GetModeHandler() == nil {
		logger.Debugf("ERROR: appEditorAPI cannot register theme command '%s', app or modeHandler is nil", name)
		return fmt.Errorf("internal error: API cannot access command registration")
	}
	return api.app.GetModeHandler().RegisterCommand(name, cmdFunc)
}

// --- Status Bar ---

func (api *appEditorAPI) SetStatusMessage(format string, args ...interface{}) {
	api.app.statusBar.SetTemporaryMessage(format, args...) // Delegate to status bar
	api.app.requestRedraw()                                // Ensure redraw to show message
}

// ShowPicker launches the generic picker overlay with the provided items and
// callbacks. The picker is shared across the editor — calling this again
// while another picker is open will replace the active one.
func (api *appEditorAPI) ShowPicker(title string, items []tui.PickerItem, onSelect func(val string), onCancel func()) {
	if api.app.picker == nil {
		// Defensive: should be initialized in NewApp, but keep the editor
		// running even if a caller accesses the API before construction.
		api.app.picker = tui.NewPicker(title, items, onSelect)
	} else {
		api.app.picker.Title = title
		api.app.picker.Items = items
		api.app.picker.OnSelect = onSelect
		api.app.picker.OnCancel = onCancel
	}
	api.app.picker.Activate()
	api.app.requestRedraw()
}

// --- Theme Access ---
func (api *appEditorAPI) GetThemeStyle(styleName string) tcell.Style {
	return api.app.activeTheme.GetStyle(styleName)
}

// SetTheme sets the active theme by name
func (api *appEditorAPI) SetTheme(name string) error {
	// Pass the theme name directly to SetTheme
	return api.app.SetTheme(name)
}

// GetTheme returns the current active theme
func (api *appEditorAPI) GetTheme() *theme.Theme {
	return api.app.GetTheme()
}

// ListThemes returns a list of all available theme names
func (api *appEditorAPI) ListThemes() []string {
	return api.app.GetThemeManager().ListThemes()
}

// SaveBuffer saves the current buffer to disk, optionally to a new filename
func (api *appEditorAPI) SaveBuffer(filePath ...string) error {
	// Delegate to editor method, passing arguments through
	return api.app.getActiveEditor().SaveBuffer(filePath...)
}

func (api *appEditorAPI) OpenFile(filePath string) {
	api.app.OpenFile(filePath)
}

func (api *appEditorAPI) NextBuffer() {
	api.app.NextBuffer()
}

func (api *appEditorAPI) PrevBuffer() {
	api.app.PrevBuffer()
}

func (api *appEditorAPI) CloseBuffer() error {
	return api.app.CloseBuffer()
}

func (api *appEditorAPI) ForceCloseBuffer() {
	api.app.ForceCloseBuffer()
}

// ListBuffers returns one display entry per open buffer, e.g. "1:main.go*"
// with "*" for modified and ">" marking the active buffer.
func (api *appEditorAPI) ListBuffers() []string {
	out := make([]string, 0, len(api.app.editors))
	for i, ed := range api.app.editors {
		name := ed.GetBuffer().FilePath()
		if name == "" {
			name = "[No Name]"
		} else {
			name = filepath.Base(name)
		}
		label := fmt.Sprintf("%d:%s", i+1, name)
		if ed.GetBuffer().IsModified() {
			label += "*"
		}
		if i == api.app.activeEditorIndex {
			label = ">" + label
		}
		out = append(out, label)
	}
	return out
}

// ClearHighlights clears the active editor's search highlights.
func (api *appEditorAPI) ClearHighlights() {
	if ed := api.app.getActiveEditor(); ed != nil {
		ed.ClearHighlights()
	}
	api.app.requestRedraw()
}

// RequestQuit signals the application to quit
func (api *appEditorAPI) RequestQuit(force bool) {
	if force {
		logger.Debugf("API: Force quit requested.")
		close(api.app.quit) // Close directly if forced
	} else {
		// Check modified status via buffer
		if api.app.getActiveEditor().GetBuffer().IsModified() {
			logger.Debugf("API: Quit requested, but buffer modified. Setting status.")
			api.SetStatusMessage("No write since last change (use :q! or force quit key)")
			// Don't close the channel here. Let the command fail.
		} else {
			logger.Debugf("API: Quit requested (buffer not modified).")
			close(api.app.quit)
		}
	}
}

// GetPluginConfigValue retrieves a configuration value for a specific plugin.
func (api *appEditorAPI) GetPluginConfigValue(pluginName, key string) (interface{}, bool) {
	cfg := config.Get() // Get the loaded configuration

	// Ensure plugin name lookup is case-insensitive
	pluginNameLower := strings.ToLower(pluginName)

	// Check if the [plugins] table exists
	if cfg.Plugins == nil {
		logger.Debugf("API: GetPluginConfigValue: No [plugins] table found in config.")
		return nil, false
	}

	// Check if the specific plugin's config map exists
	pluginConfig, pluginOk := cfg.Plugins[pluginNameLower]
	if !pluginOk {
		logger.Debugf("API: GetPluginConfigValue: No config found for plugin '%s'.", pluginName)
		return nil, false
	}

	// Check if the key exists within the plugin's config map
	value, keyOk := pluginConfig[key]
	if !keyOk {
		logger.Debugf("API: GetPluginConfigValue: Key '%s' not found for plugin '%s'.", key, pluginName)
		return nil, false
	}

	// Return the found value
	logger.Debugf("API: GetPluginConfigValue: Found value for plugin '%s', key '%s'.", pluginName, key)
	return value, true
}
