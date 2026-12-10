# tide-app

Application state, event handling, and coordination of user-facing
workflows. Input interpretation (which key does what) is a pure mapping
from `tide-terminal-api` events to editor actions (`action_for`,
`handle_key`, `handle_mouse`), separate from buffer logic. This version
is conventional and non-modal: typing inserts, arrows move, Ctrl+S
saves, Ctrl+Q quits. While the fuzzy palette is open it is modal:
arrows move its selection by one item, PageUp/PageDown by one visible
page (clamped at both ends), Enter opens the selected file, and a
mouse click on a drawn palette item opens that file (clicks elsewhere
while the palette is open are ignored). In the
explorer sidebar Up/Down move its selection by one entry and
PageUp/PageDown by one visible page (clamped at both ends, consumed
while the sidebar is open); a mouse click selects the clicked row;
clicking the already-selected row again activates it like Enter
(toggles a directory, or opens a file and closes the sidebar).
