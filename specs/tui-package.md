# YCoding TUI package contract

Status: implemented.

## Scope

`apps/tui` owns terminal rendering, input, dialogs, transcript presentation, scrollback, session navigation, terminal notifications, process startup, command parsing and runtime discovery.

`apps/core` owns durable runtime behavior. The runtime, Protocol and Client expose that behavior to the TUI without importing Core implementation modules into the client.

## Dependency boundary

The TUI consumes the native Client contract. Shared wire values belong in Schema and Protocol. Its dependencies are declared in `apps/tui/Cargo.toml`.

## Runtime construction

The terminal executable creates or discovers the local service and connects through the native Client. The TUI does not own durable Session persistence.

## Model selection

Choosing a model in an open Session stages it for the next prompt. When a switch is required, prompt admission waits for `session.switchModel`. The call can wait for a Step boundary without blocking a pending decision. An unconfirmed switch is not replayed: the TUI retains the unsent prompt and any later edits, and waits for a snapshot confirming the target or a different selection.

## Product identity

User-facing product copy is `YCoding`. Commands and paths use `ycoding`. Terminal titles use `YCoding` or the `YC` prefix.

## Native terminal shell surfaces

The [terminal design](../apps/tui/DESIGN.md#layout) defines the index, body, header and footer in whole cells. The shell keeps the iocraft frame diff and live Kitty/text fallback (`graphics_mode` synchronized to `Terminal::set_text_fallback`).

- **Navigation:** F1 and contextual `?` open the Keyboard guide. F2 and Ctrl+P (`command_list`) open All screens. The leader followed by `/` (`command_search`) opens Commands. Outside text entry, `/` and `:` also open All screens. F3–F6 open Chat, Board, Timeline and Meetings. Use the configured bindings when remapped. Slash commands remain available in the editor. A Session-specific view without a target offers an explicit choice, never an automatic switch.
- **Editing:** `i` or Enter focuses the Chat editor. Printable input begins a draft. Escape leaves the topmost editor, action or overlay before it can interrupt eligible foreground work. Switching views preserves the draft and reading position. The [rendering contract](./tui-rendering.md#terminal-geometry-and-input) covers pointer identity and clipping.
- **Workspace Scrap (`/scrap`):** Keeps a separate draft for each workspace in TUI settings. Escape returns to the prior view without changing the Session draft.
- **Meetings (`F6` or `/meetings`):** On the meeting home screen, `e` opens [engineering review](../docs/meeting-intelligence.md#engineering-review), `i` opens import and `p` opens [passive recording](../docs/meeting-intelligence.md#passive-capture-inputs). These actions require a matching runtime. A passive start is local only. `P` targets the selected YMinutes capture and its original Session. Use the review cursor for the current selection, keep the Chat draft separate, and check finding identity and final moments before acting. Confirmation, drafting and starting implementation are distinct actions. None is a speech request.
- **Sessionless Voice and Runtime Monitor:** Voice configuration and audition work without an active Session (with live voice-session start guarded on an active Session), and the Runtime monitor refreshes live diagnostics on its cadence while open and cancels pending refreshes on disconnect.
- **Board lane collapse and text-mode tray:** Clicking a Board lane header toggles lane collapse and moves focus to a visible sheet; in text-fallback mode the Board draft image tray reserves a single row.
- **Plugins inventory (`/plugins`, Status dialog `Plugins` row):** Opens a read-only, filterable dialog backed by `plugin.list` that groups active Location plugins (`Built-in`, `Extension`, `Unknown`), shows a config-only detail view with supplied logical tool names, and distinguishes unreported tool metadata (`tools unreported` / `Unreported`) from an explicitly reported empty tool list (`0 tools` / `None`) without live mutations.
- **Session archive and reversible removal (`Switch session`):** Keeps `Archived` (`time.archived` only) and `Removed` (`time.removed`) distinct from permanent deletion (`session.remove`). Confirming `session_archive` offers `Cancel`, `Archive` (default; sends `session.archive` without `payload`), and `Remove from workspace` (sends `session.archive` with wire `payload: { removed: true }`, no `input` alias); confirming `session_archive` on an `Archived` or `Removed` row sends `session.unarchive`.

## Build

The distributable terminal artifact is built from the repository root:

```sh
cargo build --locked -p ycoding-tui
```

Select tests in `apps/tui` for the changed behavior and affected contracts.
