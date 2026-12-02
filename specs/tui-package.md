# YCoding TUI package contract

Status: implemented.

## Scope

`apps/tui` owns terminal rendering, input, dialogs, transcript presentation, scrollback, session navigation, terminal notifications, process startup, command parsing and runtime discovery.

`apps/core` owns durable runtime behavior. The runtime, Protocol and Client expose that behavior to the TUI without importing Core implementation modules into the client.

## Dependency boundary

The TUI consumes the native Client contract. Shared wire values belong in Schema and Protocol. Its dependencies are declared in `apps/tui/Cargo.toml`.

## Runtime construction

The terminal executable creates or discovers the local service and connects through the native Client. The TUI does not own durable Session persistence.

## Product identity

User-facing product copy is `YCoding`. Commands and paths use `ycoding`. Terminal titles use `YCoding` or the `YC` prefix. OpenCode Zen and OpenCode Go may appear only as external provider identity.

## Build

The distributable terminal artifact is built from the repository root:

```sh
cargo build --locked -p ycoding-tui
```

Select tests in `apps/tui` for the changed behavior and affected contracts.
