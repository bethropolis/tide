# tide-app

Application state, event handling, and coordination of user-facing
workflows. Input interpretation (which key does what) is a pure mapping
from `tide-terminal-api` events to editor actions (`action_for`,
`handle_key`, `handle_mouse`), separate from buffer logic. This version
is conventional and non-modal: typing inserts, arrows move, Ctrl+S
saves, Ctrl+Q quits.
