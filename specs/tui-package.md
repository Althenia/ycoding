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

The TUI renders across three width breakpoints (`<100` compact, `100–139` side sheet, `>=140` docked) with zero-flicker iocraft output and live Kitty/text-fallback image switching (`graphics_mode` synchronized to `Terminal::set_text_fallback`).

- **Keys pane (`F1`, contextual `?`, footer `F1 keys`):** Lists effective keyboard shortcuts and invokes the selected action directly while preserving `?` as printable text whenever a composer or search filter holds keyboard focus.
- **Workspace Scrap (`/scrap`, Keys pane `b`):** Opens a full-screen scratchpad scoped to the active workspace directory, persists drafts in TUI settings without modifying the active Session draft, and returns to the prior view on `Esc`.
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
