# Coordination push

## Fixed

- A Project change reaches Web, Desktop and the TUI as a push. The relay sends an inventory invalidation for each `coordination.updated` event once the workspace and usage views are current, and the Web Projects overview refreshes on that push instead of polling every five seconds.
- The relay sends a pending inventory invalidation when a session or coordination event arrives or when a view consumer commits progress, and no longer rechecks the views on a timer.
